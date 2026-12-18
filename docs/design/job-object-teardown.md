# Design: Windows Job Object kill-on-close teardown

Status: implemented (issue #78, phase W1). The job is the second layer since
#3947, under a walk of the pane's process tree; see *The tree walk (#3947)*.

## Problem

On Windows, terminating a process does **not** terminate its descendants. A
loomux agent pane is a chain — `OpenConsole → pwsh (wrapper) → claude.exe → …`
(bash/node children while the agent works). When a pane is killed, loomux calls
`TerminateProcess` on the **direct** child only (portable-pty's `ChildKiller`);
descendants are left to the best-effort cascade of ConPTY teardown (closing the
master hangs up the pseudoconsole). That cascade is not reliable.

The #78 investigation found the failure live: **orphaned `pwsh` wrappers still
parenting live `copilot.exe` agents whose parent PID was already dead**, and —
since then — leaked agents plus an orphaned `vite` squatting port 1420 after a
pane kill. Dead panes were leaving live processes: burning model connections,
holding ports, and inflating the process count the issue is about.

The job alone does not hold every descendant, and Unix has a gap of its own;
*The tree walk (#3947)* below covers both.

## Approach

Enroll each pane's spawned child in a **Job Object** created with
`JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`. A job is a kernel-managed set of
processes; with that limit flag, **when the last open handle to the job closes,
the kernel terminates every process still in the job.** Child processes a job
member spawns join the job automatically. So one handle, held for the pane's
lifetime and dropped on teardown, gives deterministic whole-subtree reaping.

This is strictly additive and **fail-soft**: if anything in job setup fails, the
pane spawns exactly as before (pre-#78 behavior) and a breadcrumb records it. A
job is never allowed to fail a spawn.

## Implementation (`src-tauri/src/pty.rs`)

- **`JobHandle`** — a Windows-only newtype owning the job `HANDLE`; its `Drop`
  calls `CloseHandle`, which is what fires kill-on-close. It is `Send + Sync`
  (a plain owned kernel handle, no aliasing) so it can live in the
  `PtyManager` map behind a `Mutex`.
- **`assign_kill_on_close_job(pid) -> Option<JobHandle>`** —
  `CreateJobObjectW` (anonymous, null security) →
  `SetInformationJobObject(JobObjectExtendedLimitInformation)` with the
  `KILL_ON_JOB_CLOSE` limit flag → `OpenProcess(PROCESS_SET_QUOTA |
  PROCESS_TERMINATE)` → `AssignProcessToJobObject`. Any failure closes what was
  opened and returns `None`. Bindings come from the in-tree `windows` crate
  (v0.57, pure `windows-sys` underneath — **no getrandom**, which the Windows 10
  baseline can't load; see `Cargo.toml`). Features added:
  `Win32_System_JobObjects`, `Win32_System_Threading`, `Win32_Security`
  (the last only for `CreateJobObjectW`'s `SECURITY_ATTRIBUTES` arg — we pass
  null).
- **`spawn_pty`** — right after `spawn_command`, calls
  `assign_kill_on_close_job(child.process_id())`; on `None` it breadcrumbs
  `pty-job-fail` and proceeds. The returned handle is stored in a Windows-only
  `PtyHandle._job` field.
- **Teardown is drop-driven.** `PtyManager::{kill, kill_all}` and the waiter
  thread's natural-exit path all `remove` the `PtyHandle` from the map; that
  drops `_job`, closes the job, and reaps the subtree. Since #3947 each path
  first walks the tree and terminates every descendant (below), so the job
  reaps only what the walk could not reach. So pane kill, `end_group`
  (kills each member pty), `kill_all` (app shutdown), and even an agent that
  exits on its own leaving a lingering grandchild (the squatting `vite`) are all
  covered by the same mechanism.

## What is deliberately *not* covered

- **open-in-editor stays unaffected.** The editor is spawned directly via
  `std::process` (not the pty) with `DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP`
  so it outlives the pane and loomux — see [open-in-editor.md](open-in-editor.md).
  It never goes through `spawn_pty`, so it is never in any per-pane job; this
  change does not touch it.
- **Assignment race.** Only children spawned *after* a process joins a job
  inherit the job. We assign synchronously right after spawn, before the child
  has had time to fork, so its subtree is captured — but a grandchild born in
  the microscopic window between spawn and assignment would escape. This is
  best-effort by construction and no worse than today. Phase **W2** (direct-CLI
  spawn, see the "Pane process model" section of
  [orchestration.md](orchestration.md)) removed the intermediate wrapper shell
  for panes that `spawn_agent` opens, so for those the enrolled child is the
  agent itself. It does not apply to every agent pane: see *Which panes still
  use the shell wrapper* below.
- **loomux inside a job (Windows Terminal, CI).** Windows 8+ allows a process to
  belong to multiple (nested) jobs, so creating a per-pane job for a child of a
  loomux that is itself in a job just nests — no breakaway needed. The Win10
  baseline satisfies Win8+.

## The tree walk (#3947)

### Why the job is not enough

Measured on a Windows 10 machine running v1.3.2-beta3, with `IsProcessInJob`
on the live processes: all 27 pane `pwsh.exe` wrappers and all 17 `claude.exe`
were in a job, but none of the 5 `agy.exe`, the 2 `codex.exe`, the 2
`codex-code-mode-host.exe` (children of `codex.exe`), or the 2 `bash.exe`
children of an in-job `claude.exe`. Every agent started about 3.3 s after its
shell, so this is not the assignment race above. The wrappers were the
Microsoft Store (MSIX) PowerShell. Why these processes are outside the job is
not confirmed; child-process breakaway for a packaged app and the CLIs' own
spawn flags are the candidates. The fix does not depend on the cause.

Unix had a gap of the same shape. The kill sent `SIGHUP` to the root only, and
the kernel's hang-up on master close reaches only the foreground process group.
A process that ignores `SIGHUP`, or that moved to a new process group or
session (Node's `detached: true` calls `setsid`), survived.

### What the walk does

Every teardown path calls `treekill::Teardown::begin` with the pane's root,
then kills the root, then drops the handle:

1. **Read the process table.** Windows: a Toolhelp snapshot
   (`CreateToolhelp32Snapshot`), which lists every process with its parent
   PID. Unix: `sysinfo`, which reads `/proc` (Linux) or `proc_pidinfo`
   (macOS); threads are left out.
2. **Find the descendants.** `loomux_engine::proctree::descendants` walks down
   from the root by parent PID, breadth first, so parents come before
   children. It is a pure function and is unit-tested in its own module.
3. **Signal them.** Windows: `TerminateProcess` on each, parents first, whether
   it is in the job or not; then a second pass for anything the tree started
   during the first. Unix: `SIGTERM` to the pane's process group and to each
   descendant, then, after a grace, `SIGKILL` to whatever is still alive and to
   anything the tree started since.

The walk must run while the root is alive. A descendant is found through its
parent, and on Unix a process whose parent dies is moved to `init` at once.
So `begin` runs before `killer.kill()`, and the job and the master side of the
pty are closed after it, as the second layer.

### PID reuse

A PID can be reused as soon as its process dies, and Windows never reparents:
a process keeps naming a parent that died long ago. Two rules stop the walk
from adopting a stranger:

- A process is a child of a tree member only if it was created at or after
  that member. Creation times come from `GetProcessTimes` (Windows) and the
  process start time (Unix, in seconds, so the comparison is inclusive).
- If the parent's PID now names a different, newer process that was created
  at or before the candidate, the candidate is that process's child.

The root's PID cannot be reused under the walk. On Windows the pane holds a
handle to the root. On Unix the root is unreaped until the waiter thread waits
on it; after that, the teardown compares the PID's creation time with the one
recorded at spawn and does nothing if they differ. A tree member is signalled
only if its PID still has the creation time the walk read: on Windows through
the same handle that terminates it.

`PtyHandle.root` holds the root's PID and creation time, read in
`spawn_pty` right after the spawn. If it cannot be read, the pane gets the
pre-#3947 teardown and a `pty-root-id-fail` breadcrumb.

### Where each path runs

- **Pane kill** (`PtyManager::kill`: pane close, tab close, "Back to
  launcher", `kill_agent`, `end_group`). The map removal is synchronous; the
  rest runs on a `pane-teardown` thread (`tear_down_pane`), because reading the
  process table is more than a synchronous command may do on the webview
  thread, and the Unix grace (`PANE_GRACE`, 2 s) must not be waited out there.
  If no thread can be started, the teardown runs inline with no grace. A
  `pty-tree-kill id=N found=M` breadcrumb records how many descendants it
  found.
- **App quit** (`kill_all`). All on the calling thread: the process exits right
  after, so a background thread would not get to send `SIGKILL`. One shared
  `SHUTDOWN_GRACE` (500 ms) covers every pane.
- **Natural exit** (the waiter thread, after `child.wait()`). The root is
  dead, but on Windows its children still name it and its PID is pinned by the
  waiter's handle, so the walk still finds them. On Unix the walk finds
  nothing (the children were moved to `init`), but the process-group signal
  still reaches every member of the root's group. The Unix escalation runs on
  its own thread, so `pty-exit` is not held back.

This changes what survives a pane's own exit. A descendant that was outside
the job used to outlive the pane; now it is terminated with it, the same as a
process inside the job always was.

### Residuals

- **Detach and reparent.** A process outside the job (or, on Unix, outside the
  pane's process group) whose parent has already exited before the walk runs
  has no link to the pane left, and survives. On Unix this includes a
  double-forked daemon in a new session. On Windows the parent PID is kept, so
  only the death of an intermediate process breaks the chain.
- **App crash.** The walk runs only when orrerix runs a teardown path. If the
  app itself crashes, the kernel closes the job handle and kills the job's
  members; descendants outside the job survive. Enrolling escaped descendants
  into the job on a timer would close part of this gap; it is not done.
- **Unix natural exit** reaches only the root's process group, as above.
- **Permissions.** A descendant that runs elevated, or as another user, cannot
  be opened or signalled, and is skipped.

### Which panes still use the shell wrapper

The measured wrappers were `pwsh.exe -NoLogo -Command "claude --resume …"`,
not a direct spawn. Two paths cause this:

- **The launcher sends no `argv`.** An agent pane opened from the welcome form
  (`AgentLaunchSpec` in `src/launcher.ts`) carries only a `command` string,
  so `spawn_pty` always wraps it in the shell. Only `spawn_agent`
  (orchestration) sends an `argv`.
- **A restore prefers `command`.** `agentResumeCommand` and
  `agentFreshCommand` (`src/panerestore.ts`) return only a `command` when one
  was recorded, so an agent pane restored from a saved layout is wrapped even
  if its first spawn was direct.

Making these direct needs an `argv` built from the same parts as the command
string, on every launch and resume path, including the solo MCP flags that are
appended to the string. That is not a small change, and the tree walk does not
need it: it finds the agent under the wrapper the same way. It is left as
follow-up work.

## Unix

portable-pty's Unix child calls `setsid()` in `pre_exec` and claims the pty as
its controlling terminal (`portable-pty` 0.9.0, `src/unix.rs`), so it leads a
new session and a new process group whose ID is its own PID. Dropping the
master hangs up the terminal, and the kernel sends `SIGHUP` to the foreground
process group. Since #3947 the teardown also signals that group directly
(`killpg`) and every descendant the walk finds, with `SIGKILL` after the
grace, so a process that ignores `SIGHUP` or left the group still stops. A
group ID is not reused while the group has a member, so `killpg` on it cannot
reach a stranger's group. The Job Object code is behind
`#[cfg(target_os = "windows")]` and compiles to nothing elsewhere.

## Tests

### The tree walk (`src-tauri/tests/treekill.rs`, #3947)

- **`the_walk_reaps_descendants_outside_the_job_after_the_job_alone_did_not`**
  (Windows) — builds `cmd → cmd → ping`, and only then enrols the root in a
  job, so the descendants are outside it. Control: closing the job kills the
  root and leaves both descendants running. Then `Teardown::begin`, from the
  now-dead root, reaps them, and a bystander `ping` born after the root but
  not under it survives.
- **`pane_kill_reaps_a_tree_that_no_job_holds`** and
  **`pane_kill_reaps_the_whole_tree_of_a_pane_with_its_job`** (Windows) — the
  real `PtyManager::kill` on a real ConPTY
  (`PtyManager::register_command_for_test`). The test holds the master side
  open across the kill, so ConPTY cannot close its console clients: without a
  job, only the walk can explain the grandchild's death.
- **`pane_kill_reaps_children_that_ignore_hangup_and_term`** (Unix) —
  `sh -c "trap '' HUP TERM; sleep 300 & sleep 300"`: only the `SIGKILL`
  escalation stops it.
- **`pane_kill_reaps_a_child_that_left_the_process_group`** (Unix) — a `perl`
  child that calls `setsid()`, as Node does for `detached: true`. A positive
  control checks that it really left the pane's group; only the walk reaches it.
- The walk's rules, the PID-reuse guard among them, are unit tests in
  `crates/loomux-engine/src/proctree.rs`.

### The job (`src-tauri/tests/job_object.rs`, Windows-gated)

- **`kill_on_close_job_reaps_the_whole_descendant_tree`** — opens a real ConPTY
  the way `spawn_pty` does, enrolls the pane's shell via the production
  `assign_kill_on_close_job`, and only *then* types
  `cmd.exe /d /c ping -n 300 127.0.0.1 > nul` into the pane, so the wrapper
  shell and the long-lived process under it are born strictly after enrollment.
  It finds them by walking the OS process table (`sysinfo`) down from the
  shell, asserts what hangs off the shell really is a **tree** — the wrapper at
  depth 1, the grandchild at depth 2 — then drops **only** the job handle while
  keeping the ConPTY master + child alive, so a pass can only be explained by
  kill-on-close and not by ConPTY teardown, and waits on a `SYNCHRONIZE` handle
  per member for the kernel to signal each of them dead.
- **`assign_job_is_fail_soft_on_a_bad_pid`** — enrolling a nonexistent PID
  returns `None` (the fail-soft contract), never panics or leaks.

### The fixture plays the terminal's part (#3897)

The test reads the pane and answers it the way xterm.js does in a real pane,
because the ConPTY host does not run the shell for a silent terminal.
portable-pty creates every pseudo console with `PSEUDOCONSOLE_INHERIT_CURSOR`,
so the host asks the terminal for its cursor position (`ESC[6n`) as it starts.
The inbox Windows conhost waits for the reply before the shell runs. The
sideloaded OpenConsole asks too, but does not wait.

For as long as the build put the sideloaded host next to the test, an
unanswered query cost nothing. Cargo's build-dir layout v2 (seen with Rust
1.100.0) moved `OUT_DIR` one directory deeper. `build.rs` counted a fixed three
ancestors up from it, so the copy landed in `<target>/<profile>/build`. The test
then fell back to the inbox host and waited 60 s on `ESC[6n` with no shell. It
reported the stall as "the typed command never ran", because any output byte —
the host's own query included — counted as "the shell spoke".

So the fixture now does three things:

- It answers `ESC[6n` with `ESC[1;1R`, as a freshly opened terminal does.
- It waits for `cmd`'s banner, not for any byte.
- Its failure messages carry everything the pane printed.

The test therefore tests the job object on either host. Where the host comes
from is pinned on its own: `build.rs` and `tests/buildpaths.rs` share
`profile_dir_from_out_dir` (`src/buildpaths.rs`). That function takes the parent
of the nearest `build` ancestor of `OUT_DIR`, the one component both layouts
share. The installed app does not depend on any of this: `tauri.conf.json`
bundles `resources/conhost/*` next to the executable.

### Why the test starts no PowerShell (#1345)

The first cut of the descendant-tree test drove the pane with PowerShell, had
that shell spawn a *second* PowerShell as the grandchild, and waited up to 15 s
for the grandchild's PID to land in a temp file. Every item that window had to
cover was a process start: a cold `pwsh` booting far enough to execute a
`-Command` script, an 800 ms sleep so the test could win the enrollment race,
and then a second `pwsh` image load. Afterwards the test answered "is this PID
alive?" by starting yet another PowerShell per answer (`Get-Process`) — four of
them on a healthy run, and one more per 100 ms for as long as either teardown
wait went unsatisfied.

On `windows-latest` it failed four times in a single day with "grandchild never
reported its PID", always green on re-run, once on a tree whose exact contents
had already passed the same job on `main`.

The window was the symptom. Every process start inside it was an artifact of
how the test was written rather than anything the guarantee requires, so the fix
removed them instead of widening the window:

- **A native tree.** `cmd.exe` and `ping.exe` are small, always-resident
  System32 binaries; PowerShell is a CLR host that has to boot before it can run
  a script, which is what made the old critical path long enough to lose. The
  guarantee does not care what the descendants run, only that they are
  descendants born after enrollment.
- **Causal ordering instead of a sleep.** The old script slept 800 ms so the
  test could win the race to enroll the shell before it forked — the assignment
  race described under *What is deliberately not covered*, met with a timer.
  Typing the spawn command into the pane *after* `assign_kill_on_close_job`
  returns removes the race rather than out-waiting it: the descendants cannot
  exist before the bytes that create them are sent. It is also what orrerix does
  to a pane in production.
- **Handle waits instead of shell-outs.** A process handle is signaled the
  instant the kernel terminates the process, so the pre-kill liveness check and
  the teardown assertion are both `WaitForSingleObject` calls that return as it
  happens — no polling, no process start per poll, and no PID-reuse hazard,
  since a handle names one process for as long as it is held.

What remains is slack rather than schedule. The test's three budgets — 60 s for
the shell to print its banner, 60 s for the typed tree to appear in the process
table, 30 s for the kernel to tear the job down — are each a wait that ends when
its event happens, on a local read or a kernel handle rather than on a process
start. Measured on the CI leg the old test flaked on, everything before teardown
costs ~3 s and teardown itself ~0 s, so a passing run spends effectively none of
them, and a broken one spends only the time it takes to report.
