//! Bounded subprocess waits: the `gh` capture ceiling on abandoned reader threads.
//!
//! One module of the `orchestration` integration-test target (`main.rs`),
//! split out of the former single-file `tests/orchestration.rs` by #3498 P1
//! as a pure move. Layout rules: docs/design/module-layout.md.

use super::*;

// ---------- bounding a subprocess wait (#656): the `gh` capture's reader backlog ----------
//
// No `gh` and no agent CLI anywhere in this file. The subprocess tests drive
// the engine's bounded capture with a deliberately slow / chatty / failing
// shell command instead.

/// A `Command` running `script` through the host shell: the portable way to
/// spawn a child that behaves a specific way (stalls, floods its pipe, exits
/// non-zero) without shelling out to `gh`, which no test here may do.
fn shell_command(script: &str) -> std::process::Command {
    let mut cmd = if cfg!(windows) {
        let mut c = std::process::Command::new("cmd");
        c.arg("/C");
        c
    } else {
        let mut c = std::process::Command::new("sh");
        c.arg("-c");
        c
    };
    cmd.arg(script);
    cmd
}

/// A shell script that does nothing for `secs` seconds. `ping` is the
/// dependency-free Windows sleep: `-n N` sends N pings a second apart, so
/// N = secs + 1 loopback pings take about `secs`.
fn sleep_script(secs: u32) -> String {
    if cfg!(windows) { format!("ping -n {} 127.0.0.1 >NUL", secs + 1) } else { format!("sleep {secs}") }
}

/// A `Command` that streams `path` to stdout. Deliberately NOT built through
/// [`shell_command`]: a path baked into a `cmd /C <script>` string has to be
/// quoted, and `Command` then escapes those quotes the MSVC way (`\"`), which
/// `cmd.exe` does not understand — the child fails with "The filename,
/// directory name, or volume label syntax is incorrect" instead of reading
/// the file. Passing the path as its own argv element lets `Command` quote it
/// the one way `cmd` parses.
fn cat_command(path: &Path) -> std::process::Command {
    if cfg!(windows) {
        let mut c = std::process::Command::new("cmd");
        c.args(["/C", "type"]).arg(path);
        c
    } else {
        let mut c = std::process::Command::new("cat");
        c.arg(path);
        c
    }
}

/// A shell script whose child leaves a GRANDCHILD holding the inherited
/// pipes after the direct child is killed — the one case that justifies not
/// joining the readers, and therefore the one that can actually grow the
/// backlog. On Windows `cmd` spawns `ping` as a separate process (no `>NUL`
/// here, deliberately: both pipes stay inherited); on Unix the backgrounded
/// `sleep` survives the shell that started it.
fn hold_pipes_script() -> String {
    if cfg!(windows) { "ping -n 31 127.0.0.1".to_string() } else { "sleep 30 & sleep 30".to_string() }
}

/// A child still running at the deadline must be REPORTED, not waited out —
/// this is the primitive every wait on a child now goes through, so a
/// regression here is a regression in both the main wait and the post-kill
/// reap at once.
#[test]
fn wait_bounded_reports_none_for_a_child_still_running_at_the_deadline() {
    let mut child = shell_command(&sleep_script(20))
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .expect("spawn the test child");
    let started = std::time::Instant::now();
    let verdict = wait_bounded(&mut child, Duration::from_millis(500)).expect("polling a live child is not an error");
    let waited = started.elapsed();
    let _ = child.kill();
    assert!(verdict.is_none(), "a child alive at the deadline must report None rather than block until it exits");
    assert!(waited < Duration::from_secs(5), "…and must report it AT the deadline (waited {waited:?} on a 20s child)");
}

/// …while a child that finishes inside the bound is reported with its real
/// status, so the bound never costs a result that was there to be had.
#[test]
fn wait_bounded_reports_the_status_of_a_child_that_exits_first() {
    let mut child = shell_command("exit 7")
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .expect("spawn the test child");
    let status = wait_bounded(&mut child, Duration::from_secs(10))
        .expect("polling is not an error")
        .expect("a child that exits inside the bound must be reported, not timed out");
    assert_eq!(status.code(), Some(7), "the child's own status must survive the bounded wait");
}

/// A stalled `gh` — the whole reason this bound exists — must not hold the
/// caller for the child's lifetime. Since #406 there is ONE loop making `gh`
/// calls, so an unbounded wait here stops every `notify_when` notice in the
/// process, and the fleet's "register the watch, end the turn" discipline
/// rests on those notices arriving.
///
/// The child outlives its bound by 20x, so returning early cannot be luck,
/// and the assertion is on ELAPSED time rather than on the message alone: an
/// implementation that reported "timed out" only after `output()` finally
/// returned would satisfy the string and none of the point.
#[test]
fn capture_with_timeout_stops_waiting_on_a_stalled_child() {
    let _serial = capture_lock();
    let started = std::time::Instant::now();
    let err = OrchRegistry::capture_with_timeout(shell_command(&sleep_script(20)), Duration::from_secs(1))
        .expect_err("a child that outlives the bound must fail the capture, not be waited out");
    let waited = started.elapsed();
    assert!(err.contains("timed out"), "the error must name the bound as the cause, not look like a gh failure: {err}");
    assert!(
        waited < Duration::from_secs(10),
        "the wait must be bounded by the timeout, not by the child (slept {waited:?} against a 20s child)"
    );
}

/// The bound is a ceiling, not a schedule: a child that finishes returns its
/// own stdout, immediately, exactly as `Command::output()` did.
#[test]
fn capture_with_timeout_returns_a_finished_childs_stdout() {
    let _serial = capture_lock();
    let out = OrchRegistry::capture_with_timeout(shell_command("echo loomux-656"), Duration::from_secs(10))
        .expect("a fast child must succeed");
    assert!(out.contains("loomux-656"), "stdout must be captured verbatim, not summarized: {out:?}");
}

/// The failure mode the reader threads exist to prevent, and the one a
/// "simplify it to try_wait + wait_with_output" edit would reintroduce: a
/// child whose output exceeds the OS pipe buffer blocks writing until someone
/// drains it. Nobody draining means the child never exits, so a HEALTHY `gh
/// issue list` on a busy repo would time out every single tick — the bound
/// turned into a new outage instead of a backstop.
///
/// 512 KiB is comfortably past both platforms' default buffer (64 KiB
/// Windows, 64 KiB Linux, 16 KiB macOS) on stdout alone.
#[test]
fn capture_with_timeout_drains_output_larger_than_a_pipe_buffer() {
    let _serial = capture_lock();
    let dir = tempfile::tempdir().unwrap();
    let big = dir.path().join("big.txt");
    let payload = "loomux-656 ".repeat(48 * 1024); // ~512 KiB
    fs::write(&big, &payload).unwrap();
    let started = std::time::Instant::now();
    let out = OrchRegistry::capture_with_timeout(cat_command(&big), Duration::from_secs(10))
        .expect("a chatty but healthy child must complete, not trip the bound");
    assert!(
        out.len() >= payload.len(),
        "the whole stream must be captured, not one buffer's worth: got {} of {} bytes",
        out.len(),
        payload.len()
    );
    assert!(started.elapsed() < Duration::from_secs(5), "…and must not have needed the bound to get there");
}

/// A child that fails on its own is still a child failure: the timeout must
/// not swallow, relabel, or delay it. `poll_watches` turns this `Err` into a
/// fail-streak increment and `poll_intake` into a skipped half-diff, and both
/// classifications predate the bound.
#[test]
fn capture_with_timeout_reports_a_nonzero_exit_as_the_childs_own_failure() {
    let _serial = capture_lock();
    let started = std::time::Instant::now();
    let err = OrchRegistry::capture_with_timeout(shell_command("exit 3"), Duration::from_secs(10))
        .expect_err("a non-zero exit is an Err, exactly as `output()` made it");
    assert!(!err.contains("timed out"), "a child that exited must never be reported as a timeout: {err}");
    assert!(err.contains('3'), "the exit status must survive into the message the caller surfaces: {err}");
    assert!(started.elapsed() < Duration::from_secs(5), "an immediate failure must return immediately");
}

/// **The raw variant hands back what the child did, not a verdict on it**
/// (#698) — which is the entire reason `capture_with_timeout` was split.
///
/// The merge queue's `git ls-remote --exit-code` answers "does this ref exist"
/// as `0` vs `2`, so collapsing a non-zero exit into `Err` (right for a `gh`
/// read, and what the test above pins) would make "no such ref" and "the
/// network is down" the same value — the one confusion the queue's collision
/// check must not have, since one means *push* and the other means *refuse*.
/// Both go through the same bounded machinery, so there is one implementation
/// of the delicate part and two readings of its result.
#[test]
fn capture_raw_with_timeout_reports_a_nonzero_exit_as_data_not_as_an_error() {
    let _serial = capture_lock();
    // `;` is a command separator in `sh` and an ordinary character to
    // `cmd.exe`, which would echo the whole string and exit 0 — a green
    // assertion for the wrong reason. `&` is the separator `cmd` parses.
    let script =
        if cfg!(windows) { "echo keep-me& exit 3" } else { "echo keep-me; exit 3" };
    let (status, stdout, _stderr) = loomux_lib::orchestration::capture_raw_with_timeout(
        shell_command(script),
        Duration::from_secs(10),
    )
    .expect("a child that ran and failed is not an Err here — that is the point");
    assert_eq!(status.code(), Some(3), "the exit CODE is the answer, not a collapsed Err");
    assert!(
        stdout.contains("keep-me"),
        "and its stdout survives a non-zero exit: {stdout:?}"
    );

    // The bound still applies to it — it is the same machinery underneath.
    let started = std::time::Instant::now();
    let err = loomux_lib::orchestration::capture_raw_with_timeout(
        shell_command(&sleep_script(20)),
        Duration::from_secs(1),
    )
    .expect_err("a stalled child must not be waited on forever");
    assert!(err.contains("timed out"), "{err}");
    assert!(started.elapsed() < Duration::from_secs(10), "the bound is what returned, not the child");
}

/// The ceiling policy itself, pure: a capture is admitted while abandoned
/// readers are below the ceiling and refused at it. Stated here so the
/// boundary is pinned without arranging a real leak.
#[test]
fn gh_capture_admission_stops_exactly_at_the_reader_ceiling() {
    assert!(gh_capture_admitted(0), "an empty backlog must never refuse a poll");
    assert!(
        gh_capture_admitted(GH_CAPTURE_MAX_LEAKED_READERS - 1),
        "one slot short of the ceiling is still a poll worth making"
    );
    assert!(!gh_capture_admitted(GH_CAPTURE_MAX_LEAKED_READERS), "the ceiling is a ceiling, not a target");
    assert!(!gh_capture_admitted(GH_CAPTURE_MAX_LEAKED_READERS + 9), "and nothing above it is admitted either");
}

/// The leak really is bounded per PROCESS, not merely per tick: once the
/// backlog is at the ceiling a capture is refused outright — with an error
/// naming the reason, since both callers surface an `Err` — and once those
/// readers end, captures resume on their own.
///
/// Uses the seam rather than a grandchild that holds a pipe: seeded readers
/// block until this test releases them, so both the refusal and the drain are
/// deterministic on every platform instead of depending on how one OS
/// inherits handles.
#[test]
fn a_full_reader_backlog_refuses_captures_until_it_drains() {
    let _serial = capture_lock();

    // Baseline: whatever earlier capture tests left behind (normally zero —
    // killing a child closes its pipes and its readers end at once).
    let holds = seed_leaked_readers_for_test(GH_CAPTURE_MAX_LEAKED_READERS);
    assert!(
        gh_capture_live_readers() >= GH_CAPTURE_MAX_LEAKED_READERS,
        "the seam must fill the backlog the way an abandoned reader does"
    );

    let err = OrchRegistry::capture_with_timeout(shell_command("echo unreachable"), Duration::from_secs(10))
        .expect_err("a full backlog must refuse the capture rather than spawn another child");
    assert!(err.contains("backlog"), "the refusal must name itself, not look like a gh failure: {err}");

    // Releasing them is the whole point of the bound: this is a ceiling, not
    // a latch, so polling must resume without a restart.
    drop(holds);
    let settle = std::time::Instant::now();
    while gh_capture_live_readers() >= GH_CAPTURE_MAX_LEAKED_READERS && settle.elapsed() < Duration::from_secs(10) {
        std::thread::sleep(Duration::from_millis(20));
    }
    let out = OrchRegistry::capture_with_timeout(shell_command("echo loomux-656-drained"), Duration::from_secs(10))
        .expect("once the backlog drains, captures must resume on their own");
    assert!(out.contains("loomux-656-drained"), "…and resume as real captures, not as a stub: {out:?}");
}

/// The registration itself: a timed-out capture whose child left a grandchild
/// holding the pipes must PARK its readers where the ceiling can see them.
/// Without this, deleting the two lines that push into the backlog would
/// leave every other test in this section passing — the ceiling would simply
/// never be reached by anything real.
#[test]
fn a_timeout_that_cannot_close_its_pipes_parks_its_readers_in_the_backlog() {
    let _serial = capture_lock();
    let before = gh_capture_live_readers();

    let err = OrchRegistry::capture_with_timeout(shell_command(&hold_pipes_script()), Duration::from_secs(1))
        .expect_err("the child outlives the bound, so this is a timeout");
    assert!(err.contains("timed out"), "precondition: this must be the timeout arm, not another failure: {err}");

    assert!(
        gh_capture_live_readers() > before,
        "a reader still blocked on a grandchild's pipe must be counted, not forgotten — \
         that is the difference between a leak bounded per tick and one bounded per process"
    );
}

/// …and the SAME accounting on the arm that isn't a timeout (#699): when the
/// wait itself errors, the capture used to return through a bare `?`, which
/// dropped both readers on the floor. Uncounted is worse than parked, not
/// better — the ceiling's admission predicate is "how many readers are still
/// blocked", so readers the sweep can never see are exactly the ones that make
/// the bound lie about the process it is supposed to bound.
///
/// Driven through the injected-wait seam because reaching this arm for real
/// needs `Child::try_wait` to error, which no supported platform does on
/// demand; every other step (spawn, readers, kill, reap, accounting) is the
/// same code the production entry point runs.
///
/// Counted on the backlog list **unswept**, and from a drained baseline —
/// unlike the timeout test above, which can afford a swept before/after delta
/// because its grandchild holds the pipes open across the whole call. Neither
/// shortcut survives here, and both were tried:
/// - a *swept* count reads the same whether the handles were parked or
///   dropped, because the forced error arrives at once and the kill closes
///   both pipes within milliseconds. That race was green on macos and red on
///   ubuntu/windows.
/// - a *delta* against whatever earlier capture tests left parked is measured
///   against a baseline the call itself moves: its opening sweep drops the
///   handles that have since ended (CI: before 4, after 4, with both readers
///   correctly parked).
///
/// So: start from zero and assert the exact number. What is being pinned is
/// the accounting, not how long the readers happened to survive it.
#[test]
fn a_wait_error_parks_both_its_readers_where_the_ceiling_can_see_them() {
    let _serial = capture_lock();
    let _drained = drain_parked_readers_for_test();
    assert_eq!(gh_capture_parked_readers(), 0, "precondition: the baseline this test measures against is empty");

    let err = loomux_lib::orchestration::capture_raw_with_failing_wait_for_test(
        shell_command(&sleep_script(20)),
        Duration::from_secs(1),
    )
    .expect_err("a wait that fails is a failed capture");
    assert!(err.contains("forced wait failure"), "precondition: this must be the wait-error arm, not the timeout: {err}");

    assert_eq!(
        gh_capture_parked_readers(),
        2,
        "BOTH readers a failed wait abandons must be handed to the ceiling, not dropped where the \
         sweep can never see them — one or none is how a bound comes to understate its own backlog"
    );
}

/// The other half of "exactly once" (rev-lead N1): the success arm **joins**
/// both readers, so it must park neither. The two tests above pin "at least
/// once" on the abandonment arm and say nothing about this one — an edit that
/// parked the handles on the way out as well as joining them would pass every
/// other test in this section while growing the backlog on the *healthy* path,
/// until the ceiling refused captures because captures had been succeeding.
///
/// Same instruments as the parking test, for the same reasons: drained
/// baseline, unswept count.
#[test]
fn a_successful_capture_parks_neither_of_its_readers() {
    let _serial = capture_lock();
    let _drained = drain_parked_readers_for_test();
    assert_eq!(gh_capture_parked_readers(), 0, "precondition: the baseline this test measures against is empty");

    let out = OrchRegistry::capture_with_timeout(shell_command("echo loomux-699"), Duration::from_secs(10))
        .expect("a fast child must succeed");
    assert!(out.contains("loomux-699"), "precondition: this must be the success arm, not a refusal: {out:?}");

    assert_eq!(
        gh_capture_parked_readers(),
        0,
        "the success arm joins both readers, so it must park neither — a handle both joined and \
         parked is counted twice, and the ceiling then shrinks on captures that WORKED"
    );
}

/// The other half of "abandon" on that arm: the child is KILLED, not simply
/// forgotten (#699). Dropping a `std::process::Child` does not kill the
/// process, so the bare-`?` return left a live child behind holding both pipes
/// — which is also why its readers would never have ended on their own.
///
/// Observed through the child's own side effect rather than a PID: the script
/// writes a sentinel a beat after it starts, so a child that survived the
/// early return leaves proof, and one that was killed cannot. `current_dir` +
/// a relative name keeps the redirect target out of the script string, which
/// `cmd.exe` and `Command`'s MSVC quoting disagree about (see `cat_command`).
#[test]
fn a_wait_error_kills_the_child_it_abandons() {
    let _serial = capture_lock();
    let dir = tempfile::tempdir().unwrap();
    let sentinel = dir.path().join("survived.txt");
    let script = if cfg!(windows) {
        "ping -n 3 127.0.0.1 >NUL & echo x > survived.txt"
    } else {
        "sleep 2; echo x > survived.txt"
    };
    let mut cmd = shell_command(script);
    cmd.current_dir(dir.path());

    let err = loomux_lib::orchestration::capture_raw_with_failing_wait_for_test(cmd, Duration::from_secs(1))
        .expect_err("a wait that fails is a failed capture");
    assert!(err.contains("forced wait failure"), "precondition: this must be the wait-error arm: {err}");

    // Well past the child's own delay: if it is still alive it has had every
    // chance to write, so this cannot pass by being fast.
    std::thread::sleep(Duration::from_secs(5));
    assert!(
        !sentinel.exists(),
        "the abandoned child must be killed on this arm too — it wrote {} after the capture returned, \
         so the capture left a live child (and two readers that could never end) behind",
        sentinel.display()
    );
}

// ---------- group_watches: the group view's "⏳ waiting on …" indicator (#248) ----------

// ---------- watchdog × live watches: suppress a stall while a watch is live (#852, was #248's annotation) ----------

