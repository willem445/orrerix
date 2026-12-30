// The per-pane restore policy + layout flattening (#194). Pure — panerestore.ts.
// Pins the adopted hybrid: agents auto-resume via a recorded session id, groups
// stay dormant, terminals re-spawn — and the ordered rebuild sequence for a
// nested layout.
import { readFileSync } from "node:fs";
import { test } from "node:test";
import assert from "node:assert/strict";
import {
  planPaneRestore,
  planLayoutRestore,
  agentResumeCommand,
  agentFreshCommand,
  stripSoloMcpFlags,
  appendSoloMcpArgs,
  sessionIdFromCommand,
  adoptableSessionId,
  hasForkSession,
  agentForkCommand,
  canForkCli,
  canForkDelegateCli,
  forkPremintsChild,
  forkPaneName,
  forkIdFlags,
  forkRecordCommand,
  forkTypedCommand,
  FORK_PREMINTS_CHILD_ID,
  shouldRespawnFresh,
  findResumedPaneIndex,
  programFromRestore,
  normalizeAgentProgram,
  sessionCliFromCommand,
  SOLO_MCP_CLIS,
  isSoloMcpCli,
  LEAD_AGENT_DISALLOW_RE,
  LEAD_CLIS,
  isLeadCli,
  shouldWatchCopilotOnRestore,
  AUTO_RESUME_AGENTS,
  type RestoreAction,
  type RestoreOpenStep,
} from "../src/panerestore.ts";
import type { PersistedPane, PersistedLayoutNode } from "../src/tabstore.ts";

const pane = (over: Partial<PersistedPane>): PersistedPane => ({
  paneKind: "terminal",
  name: "p",
  cwd: null,
  command: null,
  argv: null,
  shellKind: null,
  role: null,
  sessionId: null,
  groupId: null,
  file: null,
  sshProfileId: null,
  lead: false,
  forkOf: null,
  watched: false,
  embeds: [],
  ...over,
});

test("a terminal re-spawns a fresh shell in its recorded cwd + shell kind", () => {
  const action = planPaneRestore(pane({ paneKind: "terminal", name: "shell", cwd: "/repo", shellKind: "gitbash" }));
  assert.deepEqual(action, { type: "spawn-terminal", name: "shell", cwd: "/repo", shellKind: "gitbash" });
});

test("an agent WITH a session id auto-resumes (never replays a prompt)", () => {
  const action = planPaneRestore(
    pane({
      paneKind: "agent",
      name: "claude",
      cwd: "/repo",
      command: "claude",
      argv: ["claude"],
      sessionId: "abc-123",
    })
  );
  assert.deepEqual(action, {
    type: "resume-agent",
    name: "claude",
    cwd: "/repo",
    command: "claude",
    argv: ["claude"],
    sessionId: "abc-123",
    // #2519: an ordinary agent pane is not a lead, and the action says so
    // rather than omitting the field — the caller branches on it.
    lead: false,
    forkOf: null,
  });
});

test("an agent WITHOUT a session id falls back to a dormant Start placeholder", () => {
  const action = planPaneRestore(
    pane({ paneKind: "agent", name: "copilot", cwd: "/repo", command: "copilot", argv: null, sessionId: null })
  );
  assert.deepEqual(action, {
    type: "dormant-agent",
    name: "copilot",
    cwd: "/repo",
    command: "copilot",
    argv: null,
    lead: false,
    forkOf: null,
  });
});

// ---------- files (#214) ----------

test("a file explorer pane reopens at its recorded root — no process, no session", () => {
  const action = planPaneRestore(pane({ paneKind: "files", name: "loomux", cwd: "C:/Projects/loomux" }));
  assert.deepEqual(action, { type: "open-files", name: "loomux", root: "C:/Projects/loomux" });
});

test("a files pane is never asked to resume, even if a session id somehow rode along", () => {
  // The rule is keyed on KIND, like the group rule above: a files pane has no
  // process to resume into, so a stray sessionId must not send it down an agent path.
  const action = planPaneRestore(
    pane({ paneKind: "files", name: "docs", cwd: "/docs", sessionId: "abc-123", command: "claude" }),
    () => true
  );
  assert.deepEqual(action, { type: "open-files", name: "docs", root: "/docs" });
});

test("a files pane with NO recorded root surfaces a null root for the caller to fail soft on", () => {
  // Whether the folder still EXISTS is I/O this pure module can't do, so the missing
  // /deleted-root case is expressed as `root: null | <path>` and resolved by main.ts
  // (which probes it and falls back to the welcome form in that slot). Pinning null
  // here keeps that contract: we hand the caller the problem, we don't invent a root.
  const action = planPaneRestore(pane({ paneKind: "files", name: "files", cwd: null }));
  assert.deepEqual(action, { type: "open-files", name: "files", root: null });
});

// ---------- editor + git (#217) ----------

test("an editor pane reopens at its recorded root, showing the file it had open", () => {
  // The FILE rides along (a path, never a buffer): a pane opened on src/pane.ts is
  // TITLED after it, so restoring a bare tree under that title would name a file the
  // pane isn't showing.
  assert.deepEqual(
    planPaneRestore(
      pane({ paneKind: "editor", name: "pane.ts", cwd: "C:/Projects/loomux", file: "src/pane.ts" })
    ),
    { type: "open-editor", name: "pane.ts", root: "C:/Projects/loomux", file: "src/pane.ts" }
  );
  // No file open when it was captured → none reopened. Not an error, just a tree.
  assert.deepEqual(
    planPaneRestore(pane({ paneKind: "editor", name: "loomux", cwd: "C:/Projects/loomux" })),
    { type: "open-editor", name: "loomux", root: "C:/Projects/loomux", file: null }
  );
  assert.deepEqual(
    planPaneRestore(pane({ paneKind: "git", name: "loomux", cwd: "C:/Projects/loomux" })),
    { type: "open-git", name: "loomux", root: "C:/Projects/loomux" }
  );
});

test("neither new kind is ever asked to resume, even with a session id and a command", () => {
  // Keyed on KIND, exactly like the group and files rules above. A content pane has no
  // process to resume into, so a stray sessionId (a record hand-edited, or written by a
  // future version) must not send it down an agent path and spawn a CLI in a pane that
  // is supposed to be a viewer.
  const stray = { cwd: "/repo", sessionId: "abc-123", command: "claude" };
  assert.equal(planPaneRestore(pane({ paneKind: "editor", name: "e", ...stray }), () => true).type, "open-editor");
  assert.equal(planPaneRestore(pane({ paneKind: "git", name: "g", ...stray }), () => true).type, "open-git");
});

test("a rootless editor/git record surfaces null for the caller to fail soft on", () => {
  // Same contract as files: whether the folder still exists — and, for git, whether it is
  // still a work tree — is I/O this pure module can't do. We hand the caller the problem
  // (null, or a path it must probe), we don't invent a root.
  assert.deepEqual(planPaneRestore(pane({ paneKind: "editor", name: "e", cwd: null })), {
    type: "open-editor",
    name: "e",
    root: null,
    file: null,
  });
  assert.deepEqual(planPaneRestore(pane({ paneKind: "git", name: "g", cwd: null })), {
    type: "open-git",
    name: "g",
    root: null,
  });
});

// ---------- workflow (#222) ----------

test("a workflow pane reopens over its repo, on the workflow file it was editing", () => {
  // The file rides the same field the editor's does (a PATH, never a buffer), so a pane
  // opened on a NON-default workflow (from the browser's "Open in workflow pane") comes
  // back on that one rather than silently on `.loomux/workflow.yml`.
  assert.deepEqual(
    planPaneRestore(
      pane({ paneKind: "workflow", name: "workflow.yml", cwd: "C:/Projects/loomux", file: ".loomux/workflow.yml" })
    ),
    {
      type: "open-workflow",
      name: "workflow.yml",
      root: "C:/Projects/loomux",
      file: ".loomux/workflow.yml",
    }
  );
  // No file recorded → null, and the caller opens the repo's default. Not an error.
  assert.deepEqual(planPaneRestore(pane({ paneKind: "workflow", name: "w", cwd: "/repo" })), {
    type: "open-workflow",
    name: "w",
    root: "/repo",
    file: null,
  });
  // A stray session id must not send a viewer down an agent path (same rule as its siblings).
  assert.equal(
    planPaneRestore(
      pane({ paneKind: "workflow", name: "w", cwd: "/repo", sessionId: "abc", command: "claude" }),
      () => true
    ).type,
    "open-workflow"
  );
});

test("an orchestration pane ALWAYS restores dormant — never auto-resumed", () => {
  // The one credit/process-storm-sensitive case (#83/#78): a group is only ever
  // revived by the human via resumeOrchSession, so restore must not spawn it.
  const action = planPaneRestore(pane({ paneKind: "orch", name: "orchestrator", cwd: "/repo", role: "orchestrator" }));
  assert.deepEqual(action, {
    type: "dormant-group",
    name: "orchestrator",
    sessionId: null,
    role: "orchestrator",
    groupId: null,
    embeds: [],
  });
});

test("the placeholder carries WHICH group it belongs to (#485)", () => {
  // A tab can hold panes from two orchestration groups. Without this the
  // resume can only ask the TAB which group a placeholder belongs to, and a
  // tab has one binding — so one group's orchestrator is dropped and its
  // delegates rejoin the other. The action carries the pane's OWN group so
  // the resume can partition on it.
  const orch = planPaneRestore(
    pane({ paneKind: "orch", name: "orch-b", sessionId: "s-orch-b", role: "orchestrator", groupId: "group-b" })
  );
  assert.deepEqual(orch, {
    type: "dormant-group",
    name: "orch-b",
    sessionId: "s-orch-b",
    role: "orchestrator",
    groupId: "group-b",
    embeds: [],
  });
  const worker = planPaneRestore(
    pane({ paneKind: "orch", name: "w-b", sessionId: "s-w-b", role: "worker", groupId: "group-b" })
  );
  assert.equal(
    worker.type === "dormant-group" && worker.groupId,
    "group-b",
    "a delegate names its own group too — that is what makes a wrong-group rejoin refusable"
  );
});

test("even with a session id, a group stays dormant (the rule is keyed on kind, not id)", () => {
  // A worker pane could carry a resumable session id; auto-resuming it would be
  // exactly the process storm we refuse. Kind wins over the presence of an id.
  const action = planPaneRestore(pane({ paneKind: "orch", name: "worker-1", cwd: "/wt", sessionId: "xyz-1", role: "worker" }));
  assert.deepEqual(action, {
    type: "dormant-group",
    name: "worker-1",
    sessionId: "xyz-1",
    role: "worker",
    groupId: null,
    embeds: [],
  });
});

test("captured embed preferences (#361), one per docked side, ride the dormant placeholder", () => {
  // Carried the same way role/sessionId are, so main.ts's resumeDormantGroup can
  // match them back to the resumed pane and reapply them (Pane.restoreEmbeds).
  const embeds = [
    { view: "group" as const, side: "bottom" as const, share: 0.4 },
    { view: "tasks" as const, side: "left" as const, share: 0.3 },
  ];
  const action = planPaneRestore(
    pane({ paneKind: "orch", name: "orchestrator", sessionId: "s1", role: "orchestrator", embeds })
  );
  assert.deepEqual(action, {
    type: "dormant-group",
    name: "orchestrator",
    sessionId: "s1",
    role: "orchestrator",
    groupId: null,
    embeds,
  });
});

test("git and editor dock preferences ride the dormant placeholder too (#361 scope increase)", () => {
  const embeds = [
    { view: "git" as const, side: "left" as const, share: 0.3 },
    { view: "editor" as const, side: "right" as const, share: 0.35 },
  ];
  const action = planPaneRestore(
    pane({ paneKind: "orch", name: "orchestrator", sessionId: "s1", role: "orchestrator", embeds })
  );
  assert.deepEqual(action, {
    type: "dormant-group",
    name: "orchestrator",
    sessionId: "s1",
    role: "orchestrator",
    groupId: null,
    embeds,
  });
});

// ---------- #361 whole-group resume: locating the resumed pane ----------

test("findResumedPaneIndex matches a live pane by session id", () => {
  const candidates = [
    { isDormant: false, sessionId: "other" },
    { isDormant: false, sessionId: "s1" },
  ];
  assert.equal(findResumedPaneIndex(candidates, "s1"), 1);
});

test("a dormant placeholder carrying the SAME session id never shadows the live match", () => {
  // The exact bug this predicate exists to prevent: the tab's own dormant
  // ORCH placeholder for this member is still in the tree when resume looks
  // for it, and it carries the identical captured session id — that's the
  // whole point of a captured record. Listed FIRST here on purpose: a naive
  // `.find(p => p.sessionId === sessionId)` returns index 0 (the stale
  // placeholder); only excluding dormant candidates reaches the live pane.
  const candidates = [
    { isDormant: true, sessionId: "s1" }, // the stale dormant placeholder
    { isDormant: false, sessionId: "s1" }, // the freshly resumed live pane
  ];
  assert.equal(findResumedPaneIndex(candidates, "s1"), 1);
});

test("no live match at all (only a dormant one, or none) yields -1, not a false positive", () => {
  assert.equal(findResumedPaneIndex([{ isDormant: true, sessionId: "s1" }], "s1"), -1);
  assert.equal(findResumedPaneIndex([{ isDormant: false, sessionId: "other" }], "s1"), -1);
  assert.equal(findResumedPaneIndex([], "s1"), -1);
});

test("AUTO_RESUME_AGENTS is the adopted default (the one-line all-dormant flip)", () => {
  // Guards the promise that flipping this single constant makes agents dormant.
  assert.equal(AUTO_RESUME_AGENTS, true);
});

// ---------- session id extraction (orch capture, #194.5) ----------

test("sessionIdFromCommand pulls the id from --session-id or --resume (space + = forms)", () => {
  assert.equal(sessionIdFromCommand("claude --session-id abc --model opus", null), "abc");
  assert.equal(sessionIdFromCommand("claude --resume def", null), "def");
  assert.equal(sessionIdFromCommand("claude --session-id=ghi", null), "ghi");
  assert.equal(sessionIdFromCommand("claude --resume=jkl", null), "jkl");
});

test("sessionIdFromCommand falls back to argv, and is null with no session flag", () => {
  assert.equal(sessionIdFromCommand(null, ["claude", "--session-id", "xyz"]), "xyz");
  assert.equal(sessionIdFromCommand("claude --model opus", null), null);
  assert.equal(sessionIdFromCommand("copilot", null), null); // copilot mints its own id later
  assert.equal(sessionIdFromCommand(null, null), null);
});

test("sessionIdFromCommand reads opencode's --session, and ONLY on an opencode line (#1563 A1)", () => {
  // opencode names a session with `--session <id>` and has no `--session-id` at
  // all (#722), so a RESUMED opencode pane's backend-built line was the one shape
  // orch capture could not read: it yielded null, `capture()` recorded
  // `sessionId: null` in tabs.json, and the dormant-group card then said "no
  // captured orchestrator session" for a session that plainly existed (#1563).
  assert.equal(sessionIdFromCommand("opencode --session ses_x", null), "ses_x");
  assert.equal(sessionIdFromCommand("opencode --session=ses_y", null), "ses_y");
  assert.equal(sessionIdFromCommand(null, ["opencode", "--session", "ses_z"]), "ses_z");
  // A path-qualified / .exe first token is still an opencode line, because the
  // program is derived through normalizeAgentProgram (#457) rather than compared raw.
  assert.equal(sessionIdFromCommand("/usr/local/bin/opencode --session ses_q", null), "ses_q");
  assert.equal(sessionIdFromCommand("C:\\tools\\opencode.exe --session ses_p", null), "ses_p");
  // NEGATIVE CONTROL, and the reason this is gated on the PROGRAM rather than
  // folded into the shared flag set: whether `--session` names a session to claude
  // or copilot is an unverified vendor fact, so their lines must read exactly as
  // they did before (OPENCODE_SESSION_FLAG_NAMES carries the same argument).
  assert.equal(sessionIdFromCommand("claude --session x", null), null);
  assert.equal(sessionIdFromCommand("copilot --session x", null), null);
  assert.equal(sessionIdFromCommand(null, ["claude", "--session", "x"]), null);
  // The widening must not disturb the flags that already worked on that line.
  assert.equal(sessionIdFromCommand("opencode --resume ses_r", null), "ses_r");
  // An empty `=` value is no id  the same answer `--resume=` already gives.
  assert.equal(sessionIdFromCommand("opencode --session=", null), null);
});

// ---------- #440 D1/D1c: adopting an id a custom command line already names ----------

test("adoptableSessionId pulls the id from --session-id or --resume, like sessionIdFromCommand", () => {
  assert.equal(adoptableSessionId("claude --session-id abc --model opus", null), "abc");
  assert.equal(adoptableSessionId("claude --resume def", null), "def");
  assert.equal(adoptableSessionId(null, ["claude", "--resume", "xyz"]), "xyz");
  assert.equal(adoptableSessionId("claude --model opus", null), null);
});

test("adoptableSessionId refuses to adopt when --fork-session is present (a NEW id will be minted)", () => {
  // Per the CLI reference, --fork-session makes --resume create a fresh session
  // id rather than reusing the named one — adopting the named id here would be
  // wrong. sessionIdFromCommand (used unguarded for orch capture) does NOT know
  // this and would still return "def" — that's the behavior this guard adds.
  assert.equal(adoptableSessionId("claude --resume def --fork-session", null), null);
  assert.equal(sessionIdFromCommand("claude --resume def --fork-session", null), "def");
  assert.equal(adoptableSessionId(null, ["claude", "--resume", "def", "--fork-session"]), null);
});

test("hasForkSession scans BOTH command and argv, not just whichever is non-empty (review NB1)", () => {
  // The bug this pins: a caller with a non-empty `command` string that has no
  // flag of its own, but a SEPARATE `argv` that carries --fork-session, used
  // to skip the argv check entirely (mirroring sessionIdFromCommand's own
  // command-then-argv-fallback precedence for the id, but only in the id
  // extraction — the OLD fork check stopped at "command is non-empty",
  // never falling through to check argv too). Both directions must catch it.
  assert.equal(hasForkSession("claude", ["claude", "--resume", "x", "--fork-session"]), true);
  assert.equal(hasForkSession("claude --fork-session", []), true);
  assert.equal(hasForkSession("claude --resume x", ["claude", "--resume", "x"]), false);
  assert.equal(hasForkSession(null, null), false);
});

test("adoptableSessionId refuses via the argv-only fork flag too, even with a flag-free command string", () => {
  // Concrete regression for NB1: command alone names no flags and yields no id
  // of its own, so extraction falls through to argv and would have returned
  // "x" despite the fork flag sitting right there in argv.
  assert.equal(adoptableSessionId("claude", ["claude", "--resume", "x", "--fork-session"]), null);
});

// ---------- BUG-1: resume vs fresh when the conversation is gone ----------

test("an agent whose session HAS a resumable conversation still resumes", () => {
  const action = planPaneRestore(
    pane({ paneKind: "agent", name: "claude", cwd: "/repo", command: "claude --session-id s1", sessionId: "s1" }),
    (id) => id === "s1" // predicate says the transcript exists
  );
  assert.equal(action.type, "resume-agent");
});

test("an agent whose session has NO conversation restores FRESH, keeping its identity", () => {
  // The BUG-1 crash: `claude --resume <id>` exits 1 ("No conversation found") when
  // the session was never prompted. With a predicate that says the id is gone, we
  // plan a fresh start in place — same name/cwd/CLI/id — instead of the doomed resume.
  const action = planPaneRestore(
    pane({ paneKind: "agent", name: "claude", cwd: "/repo", command: "claude --session-id s2", sessionId: "s2" }),
    () => false // no transcript for any id
  );
  assert.deepEqual(action, {
    type: "fresh-agent",
    name: "claude",
    cwd: "/repo",
    command: "claude --session-id s2",
    argv: null,
    sessionId: "s2",
    lead: false,
    forkOf: null,
  });
});

test("with NO predicate, an agent with a session id resumes (unchanged behavior)", () => {
  const action = planPaneRestore(
    pane({ paneKind: "agent", name: "claude", command: "claude", sessionId: "s3" })
  );
  assert.equal(action.type, "resume-agent");
});

test("planLayoutRestore threads the resumable predicate to every leaf", () => {
  const tree: PersistedLayoutNode = {
    kind: "split",
    dir: "row",
    weight: 1,
    children: [
      leaf(1, { paneKind: "agent", name: "live", command: "claude", sessionId: "here" }),
      leaf(1, { paneKind: "agent", name: "gone", command: "claude", sessionId: "missing" }),
    ],
  };
  const steps = planLayoutRestore(tree, (id) => id === "here");
  const types = steps.map((s) => s.action.type).sort();
  assert.deepEqual(types, ["fresh-agent", "resume-agent"], "one resumes, the missing one goes fresh");
});

test("agentFreshCommand pins the recorded id via --session-id (not --resume), stripping stale flags", () => {
  // From a resume line — becomes a fresh-start line with the same id, so the fresh
  // session is itself resumable next boot, and it never carries a prompt.
  assert.deepEqual(agentFreshCommand("claude --resume old --model opus", null, "s1"), {
    command: "claude --model opus --session-id s1",
  });
  // From the original launch line — the stale --session-id is replaced, not doubled.
  assert.deepEqual(agentFreshCommand("claude --session-id old", null, "s2"), {
    command: "claude --session-id s2",
  });
  // argv + bare fallbacks.
  assert.deepEqual(agentFreshCommand(null, ["claude", "--resume", "old"], "s3"), {
    argv: ["claude", "--session-id", "s3"],
  });
  assert.deepEqual(agentFreshCommand(null, null, "s4"), { command: "claude --session-id s4" });
});

test("shouldRespawnFresh: fresh-respawn only on an unexpected non-zero exit", () => {
  assert.equal(shouldRespawnFresh({ exit_code: 1, expected: false }), true, "resume-not-found (exit 1)");
  assert.equal(shouldRespawnFresh({ exit_code: 2, expected: false }), true, "any resume-time failure");
  assert.equal(shouldRespawnFresh({ exit_code: 0, expected: false }), false, "clean exit — the human quit");
  assert.equal(shouldRespawnFresh({ exit_code: 1, expected: true }), false, "loomux killed it (pane close)");
  assert.equal(shouldRespawnFresh({ exit_code: null, expected: false }), false, "no code — signal/kill");
});

// ---------- resume command building ----------

test("resume appends --resume to a plain claude command, keeping other flags", () => {
  assert.deepEqual(agentResumeCommand("claude --dangerously-skip-permissions", null, "s1"), {
    command: "claude --dangerously-skip-permissions --resume s1",
  });
});

test("resume replaces a recorded --session-id (space form) rather than doubling it", () => {
  assert.deepEqual(agentResumeCommand("claude --session-id old-id --model opus", null, "s2"), {
    command: "claude --model opus --resume s2",
  });
});

test("resume replaces a recorded --resume/--session-id in the `=` form too", () => {
  assert.deepEqual(agentResumeCommand("claude --session-id=old --resume=stale", null, "s3"), {
    command: "claude --resume s3",
  });
});

test("resume never carries a prompt — only the launch flags plus --resume", () => {
  // Guards the no-replay rule: whatever was recorded, the output is just the
  // program + surviving flags + the resume id, never a queued prompt.
  const out = agentResumeCommand("claude", null, "abc");
  assert.equal(out.command, "claude --resume abc");
});

test("resume falls back to argv when there is no string command", () => {
  assert.deepEqual(agentResumeCommand(null, ["claude", "--session-id", "old"], "s4"), {
    argv: ["claude", "--resume", "s4"],
  });
});

test("resume with neither command nor argv best-efforts a bare claude --resume", () => {
  assert.deepEqual(agentResumeCommand(null, null, "s5"), { command: "claude --resume s5" });
});

// ---------- #722: which session-store CLI a command names ----------

test("sessionCliFromCommand answers for every CLI whose sessions loomux can scan", () => {
  // The invariant: this set IS `SessionInfo["source"]`. A CLI the backend
  // scanner lists but this answers null for is a pane that can never adopt the
  // session sitting in the sidebar under its own cwd — which is what an
  // opencode pane was before this slice.
  assert.equal(sessionCliFromCommand("claude --model opus"), "claude");
  assert.equal(sessionCliFromCommand("copilot --resume=abc"), "copilot");
  assert.equal(sessionCliFromCommand("opencode --auto"), "opencode");
});

test("sessionCliFromCommand normalizes a path-qualified or .exe-suffixed program", () => {
  // #457's case, which applies to the new CLI too rather than only to the two
  // that had it when the normalizer was written.
  assert.equal(sessionCliFromCommand("C:\\tools\\opencode.exe --auto"), "opencode");
  assert.equal(sessionCliFromCommand("/usr/local/bin/opencode"), "opencode");
});

test("sessionCliFromCommand names codex, whose store #2515 C2 taught loomux to read", () => {
  // The pre-widening specimen this replaces asserted the OPPOSITE — codex was
  // the named example of a CLI with no store — so widening the union without
  // this line would have left the set's newest member pinned by nothing at all.
  assert.equal(sessionCliFromCommand("codex"), "codex");
  // The two shapes a recorded codex line really takes: the Sessions tab's
  // resume, and a solo pane carrying its minted profile.
  assert.equal(sessionCliFromCommand("codex resume 019ff1a2-b3c4-7d5e-8f60-112233445566"), "codex");
  assert.equal(sessionCliFromCommand("codex -C /repo -p orrerix-solo-1"), "codex");
  // Same path/extension normalization #457 gave the others, applied to the new
  // member rather than assumed to carry over — codex ships as a bundled
  // binary under %LOCALAPPDATA% on Windows, so a path-qualified command is the
  // ordinary case for it rather than an exotic one.
  assert.equal(
    sessionCliFromCommand("C:\\Users\\x\\AppData\\Local\\Programs\\OpenAI\\Codex\\bin\\codex.exe"),
    "codex"
  );
});

test("sessionCliFromCommand is null for a CLI with no session store loomux reads", () => {
  // Not "unknown programs are opencode now": gemini and hermes are real agent
  // CLIs loomux can launch, and neither has a scanner — so there is nothing to
  // match a pane of theirs against, and claiming one would be worse than null.
  //
  // `codex` was the second specimen here until #2515 C2 gave it a scanner.
  // Relocated rather than relaxed (#1225): `hermes` is still genuinely outside
  // the set, so the property keeps a witness, and codex's new POSITIVE answer
  // is pinned in the test above rather than quietly dropped from this one.
  assert.equal(sessionCliFromCommand("gemini"), null);
  assert.equal(sessionCliFromCommand("hermes --resume"), null);
  assert.equal(sessionCliFromCommand("pwsh"), null);
  assert.equal(sessionCliFromCommand(""), null);
  assert.equal(sessionCliFromCommand(null), null);
  assert.equal(sessionCliFromCommand(undefined), null);
});

// ---------- #722: opencode names a session with a different flag ----------
//
// opencode has no `--resume` and no `--session-id`: `--session <id>` continues
// an existing session, and nothing pre-assigns one. So the two builders below
// cannot share claude's flag names for an opencode line — and the line is not
// hypothetical, it is what a Sessions-tab restore records for the pane
// (`opencode --session <id>`, straight from the backend's own scanner), which
// is exactly the input the NEXT tab restore feeds back into this function.

test("resume rewrites an opencode line with --session, never claude's --resume", () => {
  assert.deepEqual(agentResumeCommand("opencode --model opencode/gpt-5.1-codex", null, "ses_a"), {
    command: "opencode --model opencode/gpt-5.1-codex --session ses_a",
  });
});

test("resume replaces an opencode line's recorded --session rather than doubling it", () => {
  // The compounding case: a pane restored from the Sessions tab already
  // carries `--session <old>`, so a builder that only knew claude's flag names
  // would append a second one on every restore, forever.
  assert.deepEqual(agentResumeCommand("opencode --session ses_old --auto", null, "ses_new"), {
    command: "opencode --auto --session ses_new",
  });
  assert.deepEqual(agentResumeCommand(null, ["opencode", "--session", "ses_old"], "ses_new"), {
    argv: ["opencode", "--session", "ses_new"],
  });
});

test("a claude/copilot line's --session is NOT a session flag — the widening is opencode-scoped", () => {
  // The excision set stays per-CLI on purpose: `--session` is opencode's flag
  // name, and whether it means something else to claude or copilot is a vendor
  // fact this project has not verified. So an unrecognized `--session` on
  // another CLI's line survives verbatim, like any other flag loomux does not
  // own — it is never guessed away.
  assert.deepEqual(agentResumeCommand("claude --session keep-me --resume old", null, "s1"), {
    command: "claude --session keep-me --resume s1",
  });
  assert.deepEqual(agentFreshCommand("copilot --session keep-me", null, "s2"), {
    command: "copilot --session keep-me --session-id s2",
  });
});

test("fresh drops an opencode line's identity entirely — no flag can pre-assign one", () => {
  // The doomed-resume fallback: this arm is only reached once the caller has
  // established the recorded session is NOT resumable, so re-emitting
  // `--session <id>` would be the very resume it exists to avoid, and
  // `--session-id <id>` is a flag opencode does not have. The pane starts a
  // genuinely new conversation instead, and the reconciler learns its id
  // afterwards exactly as it does for any other bare opencode pane.
  assert.deepEqual(agentFreshCommand("opencode --session ses_dead --auto", null, "ses_x"), {
    command: "opencode --auto",
  });
  assert.deepEqual(agentFreshCommand(null, ["opencode", "--session", "ses_dead"], "ses_x"), {
    argv: ["opencode"],
  });
});

// ---------- #449: property — session-flag excision must never reflow untouched bytes ----------
//
// The bug: the old implementation ran `command.trim().split(/\s+/)` and
// rejoined with a single space, which collapses any whitespace RUN inside a
// quoted arg on EVERY restore, silently and permanently (the corrupted form
// gets persisted into the next layout snapshot). Windows paths with spaces
// are the recurring killer in this codebase — this was #442's own blocking
// bug, in an adjacent function of this same file — so a spaced path is the
// MAIN fixture below, not a one-off edge case appended at the end.
//
// These pin the PROPERTY the fix owes, not a scenario: (1) a command with no
// session flag comes back byte-identical apart from the appended flag, and
// (2) a command that DOES carry one loses only that flag's own bytes — every
// other byte, whitespace runs included, survives character-for-character.
// A test that only ever tries single-spaced input would pass against the OLD
// split/rejoin code too (the exact trap #439's own review called out), so
// every fixture here carries a real internal whitespace run, most of them
// inside a quoted Windows path.

const UNTOUCHED_COMMAND_FIXTURES = [
  // Spaced Windows path in a flag value — the common case, not the edge case.
  'claude --append-system-prompt "C:\\Users\\Will H\\prompts\\system.txt" --model opus',
  'claude --mcp-config "C:\\Users\\Old User\\configs\\solo-6.json" --dangerously-skip-permissions',
  // Multiple internal whitespace runs inside one quoted value.
  'claude --append-system-prompt "two  spaces  and  three   here"',
  // No flags at all.
  "claude",
];

test("agentResumeCommand: a command with NO session flag comes back byte-identical apart from the appended --resume — spaced Windows paths are the pinned case, not an edge case", () => {
  for (const command of UNTOUCHED_COMMAND_FIXTURES) {
    const out = agentResumeCommand(command, null, "new-id");
    assert.equal(out.command, `${command} --resume new-id`, `must not reflow: ${command}`);
  }
});

test("agentFreshCommand: a command with NO session flag comes back byte-identical apart from the appended --session-id — spaced Windows paths are the pinned case, not an edge case", () => {
  for (const command of UNTOUCHED_COMMAND_FIXTURES) {
    const out = agentFreshCommand(command, null, "new-id");
    assert.equal(out.command, `${command} --session-id new-id`, `must not reflow: ${command}`);
  }
});

// Fixtures: [prefix, flag, suffix] — `flag` is the exact recorded session-flag
// substring (space or `=` form) sandwiched between two chunks that each carry
// their OWN meaningful whitespace (a spaced quoted path, a multi-space run).
// The property: excising `flag` and appending the new one must leave `prefix`
// and `suffix` EXACTLY as recorded — never reflowed, never touched.
//
// #471 review round 4 (rev-10): every irregular-whitespace fixture above this
// point kept its multi-space runs INSIDE a quoted argument — which a
// join-of-surviving-TOKENS reconstruction (the exact regression #449 exists
// to prevent, since a quoted run is kept as one token either way) would
// still have passed, undetected. The last fixture below closes that: its
// multi-space runs sit BETWEEN bare, UNQUOTED survivor tokens, nowhere near
// a quote — so this pins inter-token spacing itself, not one string that
// happens to survive for an unrelated reason.
const SESSION_FLAG_FIXTURES: Array<{ prefix: string; flag: string; suffix: string }> = [
  {
    prefix: 'claude --append-system-prompt "two  spaces  here"',
    flag: " --session-id old-id",
    suffix: ' --mcp-config "C:\\Users\\Will H\\solo-6.json" --model opus',
  },
  {
    prefix: 'claude --mcp-config "C:\\Users\\Old  User\\dead\\solo-6.json"',
    flag: " --resume=stale-id",
    suffix: ' --append-system-prompt "trailing   run"',
  },
  { prefix: "claude", flag: " --session-id=old", suffix: "" },
  {
    // No quotes anywhere in prefix/suffix — irregular multi-space runs sit
    // directly between bare tokens (claude/--model, --model/opus, and
    // --dangerously-skip-permissions/--verbose in the suffix).
    prefix: "claude   --model    opus",
    flag: " --session-id old-id",
    suffix: " --dangerously-skip-permissions    --verbose",
  },
];

test("agentResumeCommand: excises ONLY the recorded session flag's own bytes — every other byte, whitespace runs inside quoted args included, survives untouched", () => {
  for (const { prefix, flag, suffix } of SESSION_FLAG_FIXTURES) {
    const recorded = prefix + flag + suffix;
    const out = agentResumeCommand(recorded, null, "new-id");
    assert.equal(out.command, `${prefix}${suffix} --resume new-id`, `flag=${JSON.stringify(flag)}`);
  }
});

test("agentFreshCommand: excises ONLY the recorded session flag's own bytes — every other byte, whitespace runs inside quoted args included, survives untouched", () => {
  for (const { prefix, flag, suffix } of SESSION_FLAG_FIXTURES) {
    const recorded = prefix + flag + suffix;
    const out = agentFreshCommand(recorded, null, "new-id");
    assert.equal(out.command, `${prefix}${suffix} --session-id new-id`, `flag=${JSON.stringify(flag)}`);
  }
});

// argv path: no reflow risk (each element is already discrete), but pinned
// explicitly per #449's own test-strategy note to cover "both the command and
// argv paths" — an internal-whitespace argv element must survive as one
// element, untouched, exactly like the command-string fixtures above.
test("agentResumeCommand: argv form leaves a non-flag element's internal whitespace untouched (each element is already discrete)", () => {
  const argv = ["claude", "--append-system-prompt", "two  spaces  here", "--session-id", "old", "--model", "opus"];
  assert.deepEqual(agentResumeCommand(null, argv, "new-id"), {
    argv: ["claude", "--append-system-prompt", "two  spaces  here", "--model", "opus", "--resume", "new-id"],
  });
});

test("agentFreshCommand: argv form leaves a non-flag element's internal whitespace untouched (each element is already discrete)", () => {
  const argv = ["claude", "--append-system-prompt", "two  spaces  here", "--resume", "old"];
  assert.deepEqual(agentFreshCommand(null, argv, "new-id"), {
    argv: ["claude", "--append-system-prompt", "two  spaces  here", "--session-id", "new-id"],
  });
});

// ---------- #471 review round 2: the excision property, hardened ----------
//
// rev-10 found the round-1 fix missed a BARE valueless flag (`claude
// --resume` with nothing after it): the excision regex required a value, so
// a bare flag survived untouched and got a SECOND `--resume` appended on top
// — and the stale id from that doubled command lands as a bare POSITIONAL
// argument on the *next* restore, which `claude` treats as a prompt. Not
// cosmetic: it compounds every restore cycle and silently spends the user's
// own credits. The orchestrator additionally required: the `=` form pinned
// per flag name explicitly (a sibling PR, #473/#458, is about to start
// recording `--resume=<id>` for copilot panes — this module doesn't care
// which CLI recorded the command, only the flag's literal text, so it must
// already handle that shape), and the flag-NAME set itself pinned (a
// mutation removing `--session-id` from recognition passed all 67 round-1
// tests untouched).
//
// These pin the PROPERTY the fix now owes: for EACH flag name
// (`--session-id`, `--resume`) and EACH form a recorded command can carry it
// in, excising it and appending the new flag changes ONLY that occurrence's
// own bytes — nothing else ever moves, and a flag-looking WORD inside a
// quoted argument is never mistaken for a real flag.

const SESSION_FLAG_NAMES_UNDER_TEST = ["--session-id", "--resume"];

// Forms whose ENTIRE occurrence (flag + any value) is meant to disappear.
// Deliberately excludes "bare, followed by another flag" — that form must
// drop ONLY the flag name and leave what follows untouched, so it gets its
// own explicitly-computed test below rather than forcing an ill-fitting
// shared formula.
const WHOLE_OCCURRENCE_FORMS: Array<{ label: string; build: (flag: string) => string; atEnd?: boolean }> = [
  { label: "space form", build: (f) => `${f} old-id` },
  { label: "space form, quoted value", build: (f) => `${f} "old id"` },
  { label: "= form", build: (f) => `${f}=old-id` },
  { label: "= form, EMPTY value — the #473/#458 shape", build: (f) => `${f}=` },
  { label: "bare, end of command", build: (f) => f, atEnd: true },
];

for (const flag of SESSION_FLAG_NAMES_UNDER_TEST) {
  for (const form of WHOLE_OCCURRENCE_FORMS) {
    const occurrence = form.build(flag);
    const prefix = 'claude --append-system-prompt "two  spaces  here"';
    const suffix = form.atEnd ? "" : ' --mcp-config "C:\\Users\\Will H\\solo-6.json" --model opus';
    const recorded = `${prefix} ${occurrence}${suffix}`;

    test(`agentResumeCommand: ${flag} written as "${form.label}" is excised whole — nothing else moves`, () => {
      const out = agentResumeCommand(recorded, null, "new-id");
      assert.equal(out.command, `${prefix}${suffix} --resume new-id`, recorded);
    });

    test(`agentFreshCommand: ${flag} written as "${form.label}" is excised whole — nothing else moves`, () => {
      const out = agentFreshCommand(recorded, null, "new-id");
      assert.equal(out.command, `${prefix}${suffix} --session-id new-id`, recorded);
    });
  }

  test(`agentResumeCommand: ${flag} written bare and immediately followed by ANOTHER flag is dropped alone — the following flag is never swallowed as its "value" (the round-1 regression)`, () => {
    const recorded = `claude ${flag} --model opus`;
    const out = agentResumeCommand(recorded, null, "new-id");
    assert.equal(out.command, "claude --model opus --resume new-id", recorded);
  });

  test(`agentFreshCommand: ${flag} written bare and immediately followed by ANOTHER flag is dropped alone`, () => {
    const recorded = `claude ${flag} --model opus`;
    const out = agentFreshCommand(recorded, null, "new-id");
    assert.equal(out.command, "claude --model opus --session-id new-id", recorded);
  });

  test(`agentResumeCommand: repeated ${flag} occurrences (space form, then = form) are ALL excised, not just the first`, () => {
    const recorded = `claude ${flag} old1 ${flag}=old2 --model opus`;
    const out = agentResumeCommand(recorded, null, "new-id");
    assert.equal(out.command, "claude --model opus --resume new-id", recorded);
  });

  test(`agentFreshCommand: repeated ${flag} occurrences (space form, then = form) are ALL excised, not just the first`, () => {
    const recorded = `claude ${flag} old1 ${flag}=old2 --model opus`;
    const out = agentFreshCommand(recorded, null, "new-id");
    assert.equal(out.command, "claude --model opus --session-id new-id", recorded);
  });

  test(`agentResumeCommand: argv form — a bare ${flag} is dropped without swallowing a following flag element`, () => {
    assert.deepEqual(agentResumeCommand(null, ["claude", flag, "--model", "opus"], "new-id"), {
      argv: ["claude", "--model", "opus", "--resume", "new-id"],
    });
  });

  test(`agentFreshCommand: argv form — a bare ${flag} is dropped without swallowing a following flag element`, () => {
    assert.deepEqual(agentFreshCommand(null, ["claude", flag, "--model", "opus"], "new-id"), {
      argv: ["claude", "--model", "opus", "--session-id", "new-id"],
    });
  });

  test(`agentResumeCommand: argv form — a bare ${flag} as the LAST element is dropped cleanly (no crash, no doubling)`, () => {
    assert.deepEqual(agentResumeCommand(null, ["claude", flag], "new-id"), {
      argv: ["claude", "--resume", "new-id"],
    });
  });
}

test("agentResumeCommand: a flag-looking WORD inside a quoted argument is never treated as a flag — only the real, unquoted --session-id is excised", () => {
  const recorded =
    'claude --append-system-prompt "please explain what --resume and --session-id do" --session-id real-old-id';
  const out = agentResumeCommand(recorded, null, "new-id");
  assert.equal(
    out.command,
    'claude --append-system-prompt "please explain what --resume and --session-id do" --resume new-id'
  );
});

test("agentFreshCommand: a flag-looking WORD inside a quoted argument is never treated as a flag — only the real, unquoted --resume is excised", () => {
  const recorded =
    'claude --append-system-prompt "please explain what --resume and --session-id do" --resume real-old-id';
  const out = agentFreshCommand(recorded, null, "new-id");
  assert.equal(
    out.command,
    'claude --append-system-prompt "please explain what --resume and --session-id do" --session-id new-id'
  );
});

// ---------- #471 review round 3: CLI-aware emission (rev-11, via #473/#458) ----------
//
// rev-11 traced a cross-PR oscillation: a copilot session resumed from the
// Sessions sidebar records `--resume=<id>` (#440 D1c). #473 (#458) fixes
// `scan_copilot()` to keep recording it in the `=` form, because copilot's
// CLI reference says the space form does not reliably bind. But
// agentResumeCommand was CLI-agnostic — it always appended Claude's
// `--resume <id>` (space form) — so restoring that same pane the very next
// time would silently rewrite the `=` form BACK to the space form, and the
// two PRs' fixes would fight forever instead of converging.
//
// These pin the two additional properties rev-11 asked stated explicitly:
// copilot's `--resume` is emitted in `=` form; copilot's `--session-id`
// (agentFreshCommand) stays SPACE form, deliberately — NOT "made consistent"
// with `--resume`, because the copilot CLI reference documents the two flags
// with different forms. Claude (and any unrecognized/absent CLI) is
// completely unaffected — every pre-existing test above uses a `claude …`
// command and still expects the space form throughout, which is itself part
// of the pin: it proves this change is copilot-scoped, not global.

test("agentResumeCommand: copilot's --resume is emitted in the = form (space form does not reliably bind, per the CLI reference)", () => {
  const out = agentResumeCommand("copilot --model gpt-4", null, "new-id");
  assert.equal(out.command, "copilot --model gpt-4 --resume=new-id");
});

test("agentResumeCommand: round-trip stability — a copilot command already recording --resume=<old> (the #473/#458 shape) comes back with --resume=<new>, never oscillating back to the space form", () => {
  const out = agentResumeCommand("copilot --resume=old-id --model gpt-4", null, "new-id");
  assert.equal(out.command, "copilot --model gpt-4 --resume=new-id");
});

test("agentResumeCommand: copilot's --resume in = form is excised just like every other form, including EMPTY value", () => {
  assert.equal(agentResumeCommand("copilot --resume=", null, "new-id").command, "copilot --resume=new-id");
});

test("agentResumeCommand: copilot detection is case-insensitive and reads the FIRST token only (programFromRestore's own contract)", () => {
  const out = agentResumeCommand("Copilot --model gpt-4", null, "new-id");
  assert.equal(out.command, "Copilot --model gpt-4 --resume=new-id");
});

test("agentResumeCommand: claude is completely unaffected by the copilot special-case — still space form", () => {
  const out = agentResumeCommand("claude --model opus", null, "new-id");
  assert.equal(out.command, "claude --model opus --resume new-id");
});

test("agentResumeCommand: an UNRECOGNIZED/absent CLI (no command match) also defaults to space form, same as claude", () => {
  assert.equal(agentResumeCommand(null, null, "new-id").command, "claude --resume new-id");
});

test("agentResumeCommand: copilot argv form also emits the = form, as ONE element (not two)", () => {
  assert.deepEqual(agentResumeCommand(null, ["copilot", "--model", "gpt-4"], "new-id"), {
    argv: ["copilot", "--model", "gpt-4", "--resume=new-id"],
  });
});

test("agentResumeCommand: claude argv form is unaffected — still two elements, space form", () => {
  assert.deepEqual(agentResumeCommand(null, ["claude", "--model", "opus"], "new-id"), {
    argv: ["claude", "--model", "opus", "--resume", "new-id"],
  });
});

test("agentFreshCommand: copilot's --session-id STAYS space form — deliberately asymmetric with agentResumeCommand's copilot --resume, per the copilot CLI reference", () => {
  const out = agentFreshCommand("copilot --resume=old-id --model gpt-4", null, "new-id");
  assert.equal(out.command, "copilot --model gpt-4 --session-id new-id");
});

test("agentFreshCommand: copilot argv form also stays space form / two elements for --session-id", () => {
  assert.deepEqual(agentFreshCommand(null, ["copilot", "--resume", "old-id"], "new-id"), {
    argv: ["copilot", "--session-id", "new-id"],
  });
});

// ---------- solo channel-identity MCP flags (#439) ----------
// A restored solo agent pane's recorded command can carry the flags
// `soloPrepare` appended at launch — they point at a `configs/solo-N.json`
// deleted at the pane's last exit. Replaying them hard-errors claude and
// authenticates nothing on copilot; stripSoloMcpFlags removes them so the
// caller (main.ts) can re-mint a fresh identity instead.

test("stripSoloMcpFlags removes claude's solo MCP flags and reports the CLI", () => {
  assert.deepEqual(
    stripSoloMcpFlags(
      'claude --model opus --mcp-config "C:/Users/w/AppData/Roaming/loomux/orchestration/__solo__/configs/solo-6.json" --strict-mcp-config --allowedTools mcp__orrerix --resume abc',
      null
    ),
    { cli: "claude", command: "claude --model opus --resume abc" }
  );
});

test("stripSoloMcpFlags removes copilot's solo MCP flags and reports the CLI", () => {
  assert.deepEqual(
    stripSoloMcpFlags(
      'copilot --additional-mcp-config "@C:/Users/w/AppData/Roaming/loomux/orchestration/__solo__/configs/solo-11.json" --allow-tool orrerix',
      null
    ),
    { cli: "copilot", command: "copilot" }
  );
});

// #439 review B1: the minted path is a real Windows profile path, and the
// backend quotes it BECAUSE a username can contain a space ("Will H") — a
// naive `.split(/\s+/)` tokenizer fractures the quoted path across two
// tokens, so the fixed-offset flag match silently never fires and the dead
// path survives restore intact (the exact #439 bug, reintroduced). These pin
// the real shape of the field data, for both CLI forms.
test("stripSoloMcpFlags removes claude's solo MCP flags when the config path contains a space", () => {
  assert.deepEqual(
    stripSoloMcpFlags(
      'claude --model opus --mcp-config "C:/Users/Will H/AppData/Roaming/loomux/orchestration/__solo__/configs/solo-6.json" --strict-mcp-config --allowedTools mcp__orrerix --resume abc',
      null
    ),
    { cli: "claude", command: "claude --model opus --resume abc" }
  );
});

test("stripSoloMcpFlags removes copilot's solo MCP flags when the config path contains a space", () => {
  assert.deepEqual(
    stripSoloMcpFlags(
      'copilot --additional-mcp-config "@C:/Users/Will H/AppData/Roaming/loomux/orchestration/__solo__/configs/solo-11.json" --allow-tool orrerix',
      null
    ),
    { cli: "copilot", command: "copilot" }
  );
});

// #439 review N1 (escalated to blocking): a `cli: null` command must come back
// byte-identical — not merely "the same flags in the same order" but the exact
// same string, including whitespace RUNS inside quoted arguments that have
// nothing to do with a solo identity. A tokenize/`.join(" ")` round trip would
// silently collapse those on every restore of every pane that never had a
// solo identity at all — a regression in the general restore path. The
// reviewer's own single-spaced probe couldn't catch this; this one uses a
// double space inside an unrelated quoted flag specifically to prove it.
test("stripSoloMcpFlags leaves a command with NO solo identity completely untouched — including whitespace runs inside unrelated quoted args", () => {
  const command = 'claude --append-system-prompt "two  spaces  inside" --resume abc';
  assert.deepEqual(stripSoloMcpFlags(command, null), { cli: null, command });
});

test("stripSoloMcpFlags is a no-op (cli: null) on a command with no solo identity", () => {
  // A custom command, or a channel-tools-off launch: nothing to re-mint, and the
  // command must come back byte-identical (no accidental reflow of unrelated flags).
  assert.deepEqual(stripSoloMcpFlags("claude --model opus --resume abc", null), {
    cli: null,
    command: "claude --model opus --resume abc",
  });
});

test("stripSoloMcpFlags handles the argv form the same way", () => {
  assert.deepEqual(
    stripSoloMcpFlags(null, [
      "claude",
      "--mcp-config",
      "C:/configs/solo-6.json",
      "--strict-mcp-config",
      "--allowedTools",
      "mcp__orrerix",
      "--resume",
      "abc",
    ]),
    { cli: "claude", argv: ["claude", "--resume", "abc"] }
  );
  assert.deepEqual(stripSoloMcpFlags(null, ["copilot", "--resume", "abc"]), {
    cli: null,
    argv: ["copilot", "--resume", "abc"],
  });
});

// ---------- the lead marker (#2519 C1) ----------
// A lead pane's claude launch line WILL carry solo's MCP block PLUS loomux's
// `--disallowedTools Agent`: the lead launch path (#2519 slice B, #2677 — not
// yet on main as this strip ships) appends that flag to solo's `mcp_args`, so
// the CLI's OWN Agent tool is disabled and the lead's children are loomux
// workers, never claude sub-agents. On restore the whole minted set is excised
// and a fresh one re-appended — so if the Agent flag is not excised beside the
// block it shipped with, the relaunched lead line carries it twice.

test("stripSoloMcpFlags removes the lead's --disallowedTools Agent beside the solo MCP flags", () => {
  assert.deepEqual(
    stripSoloMcpFlags(
      'claude --model opus --mcp-config "C:/Users/w/AppData/Roaming/loomux/orchestration/lead-groups/configs/orrerix-1.json" --strict-mcp-config --allowedTools mcp__orrerix --disallowedTools Agent --resume abc',
      null,
      // #2519 C2: the record says this pane WAS a lead, which is what licenses
      // excising loomux's own marker (C1 review F2's close).
      true
    ),
    { cli: "claude", command: "claude --model opus --resume abc" }
  );
});

test("a persisted lead line round-trips through strip + re-append without duplicating flags", () => {
  const persisted =
    'claude --mcp-config "C:/Users/w/AppData/Roaming/loomux/orchestration/lead-groups/configs/orrerix-1.json" --strict-mcp-config --allowedTools mcp__orrerix --disallowedTools Agent';
  const { cli, command } = stripSoloMcpFlags(persisted, null, true);
  assert.equal(cli, "claude");
  assert.ok(command, "a stripped line leaves a command to re-append to");
  // The shape the C2 restore path builds: strip → leadPrepare → append fresh
  // mcp_args (the same string the lead launch path — #2519 slice B, #2677 —
  // hands a first launch).
  const relaunch = appendSoloMcpArgs(
    command,
    undefined,
    '--mcp-config "C:/Users/w/AppData/Roaming/loomux/orchestration/lead-groups/configs/orrerix-2.json" --strict-mcp-config --allowedTools mcp__orrerix --disallowedTools Agent'
  ).command!;
  assert.equal(relaunch.split("--disallowedTools Agent").length - 1, 1, "exactly one Agent disallow");
  assert.equal(relaunch.split("--strict-mcp-config").length - 1, 1, "exactly one strict-mcp-config");
  assert.equal(relaunch.split("--allowedTools mcp__orrerix").length - 1, 1, "exactly one allow-list");
});

test("a human's own --disallowedTools Edit survives the lead excision — bare and comma-list", () => {
  const bare =
    'claude --disallowedTools Edit --mcp-config "C:/configs/solo-6.json" --strict-mcp-config --allowedTools mcp__orrerix --resume abc';
  assert.deepEqual(stripSoloMcpFlags(bare, null), {
    cli: "claude",
    command: "claude --disallowedTools Edit --resume abc",
  });
  const list =
    'claude --disallowedTools Edit,Agent --mcp-config "C:/configs/solo-6.json" --strict-mcp-config --allowedTools mcp__orrerix';
  assert.deepEqual(stripSoloMcpFlags(list, null), {
    cli: "claude",
    command: "claude --disallowedTools Edit,Agent",
  });
});

test("a human's own --disallowedTools Agent with NO loomux identity comes back byte-identical", () => {
  // The excision is gated on the MCP block having matched — the marker is only
  // loomux's when it shipped with the minted identity. A plain claude line
  // naming the Agent tool is the human's own permission decision.
  const cmd = "claude --disallowedTools Agent --resume abc";
  assert.deepEqual(stripSoloMcpFlags(cmd, null), { cli: null, command: cmd });
});

test("a human's own --disallowedTools Agent on an identity-bearing SOLO line SURVIVES (C1 residual F2, closed in C2)", () => {
  // C1's owned residual (review F2, #2678), and this test is where it closes.
  // A human who disabled claude's own subagent tool on their SOLO pane wrote
  // the exact byte shape a minted lead line has; C1 could not tell the two
  // apart and stripped the human's flag, so a solo re-prepare re-appended none
  // and silently re-enabled the tool. C1 named what would close it — "the
  // persisted pane record's role" — and C2 threads exactly that in.
  //
  // BOTH POLARITIES on one fixture, which is what makes either mean anything:
  // the byte-identical line strips the marker when the record says lead, and
  // keeps it when it does not.
  const withOwnAgentFlag =
    'claude --disallowedTools Agent --mcp-config "C:/configs/solo-6.json" --strict-mcp-config --allowedTools mcp__orrerix';
  assert.deepEqual(
    stripSoloMcpFlags(withOwnAgentFlag, null, false),
    { cli: "claude", command: "claude --disallowedTools Agent" },
    "a SOLO pane's own permission decision survives the round trip"
  );
  assert.deepEqual(
    stripSoloMcpFlags(withOwnAgentFlag, null, true),
    { cli: "claude", command: "claude" },
    "…while the identical line from a LEAD pane's record has loomux's marker excised"
  );
});

test("the lead flag pair is excised in the argv form too, a human's pair surviving", () => {
  assert.deepEqual(
    stripSoloMcpFlags(null, [
      "claude",
      "--mcp-config",
      "C:/configs/orrerix-1.json",
      "--strict-mcp-config",
      "--allowedTools",
      "mcp__orrerix",
      "--disallowedTools",
      "Agent",
    ], true),
    { cli: "claude", argv: ["claude"] }
  );
  assert.deepEqual(
    stripSoloMcpFlags(null, [
      "claude",
      "--disallowedTools",
      "Edit",
      "--mcp-config",
      "C:/configs/orrerix-1.json",
      "--strict-mcp-config",
      "--allowedTools",
      "mcp__orrerix",
      "--resume",
      "abc",
    ]),
    { cli: "claude", argv: ["claude", "--disallowedTools", "Edit", "--resume", "abc"] }
  );
});

// #1153 phase 3. A tab saved before the rename records the OLD MCP identity,
// and the config path it names is just as dead as a new one's. If these flags
// are not recognised, the excision silently does nothing and the pane is
// relaunched pointing at a file agent exit deleted — the exact failure the
// whole function exists to prevent, reintroduced for every pane a user had
// open across the upgrade. Both forms are covered because the string branch
// and the argv branch are separate code paths reading the same two arrays.
test("stripSoloMcpFlags still recognises a solo command recorded before the rename", () => {
  assert.deepEqual(
    stripSoloMcpFlags(
      'claude --model opus --mcp-config "C:/Users/w/AppData/Roaming/loomux/orchestration/__solo__/configs/solo-6.json" --strict-mcp-config --allowedTools mcp__loomux --resume abc',
      null
    ),
    { cli: "claude", command: "claude --model opus --resume abc" },
    "a pre-rename claude command must still be stripped, or its dead config path is replayed"
  );
  assert.deepEqual(
    stripSoloMcpFlags(
      'copilot --additional-mcp-config "@C:/configs/solo-11.json" --allow-tool loomux',
      null
    ),
    { cli: "copilot", command: "copilot" }
  );
  assert.deepEqual(
    stripSoloMcpFlags(null, [
      "claude",
      "--mcp-config",
      "C:/configs/solo-6.json",
      "--strict-mcp-config",
      "--allowedTools",
      "mcp__loomux",
      "--resume",
      "abc",
    ]),
    { cli: "claude", argv: ["claude", "--resume", "abc"] },
    "…and so must the argv form, which is a separate scan"
  );
  assert.deepEqual(
    stripSoloMcpFlags(null, ["copilot", "--additional-mcp-config", "@/c/solo-1.json", "--allow-tool", "loomux"]),
    { cli: "copilot", argv: ["copilot"] }
  );
});

// The negative control for the test above: dual-accept must widen the accepted
// SET, not the accepted SHAPE. A server name that is neither spelling is not a
// solo identity, and treating it as one would strip flags this app never
// minted out of a user's own command line.
test("stripSoloMcpFlags does not strip a third party's MCP flags", () => {
  const cmd = 'claude --mcp-config "C:/x.json" --strict-mcp-config --allowedTools mcp__someoneelse --resume abc';
  assert.deepEqual(stripSoloMcpFlags(cmd, null), { cli: null, command: cmd });
  assert.deepEqual(
    stripSoloMcpFlags(null, ["copilot", "--additional-mcp-config", "@/c/x.json", "--allow-tool", "someoneelse"]),
    { cli: null, argv: ["copilot", "--additional-mcp-config", "@/c/x.json", "--allow-tool", "someoneelse"] }
  );
});

// #3968: a solo claude line no longer carries `--strict-mcp-config` (it hid the human's
// own MCP servers), so the strip must take the line WITHOUT it — and still take the
// older line WITH it, which every command recorded before that change holds.
test("stripSoloMcpFlags strips a solo claude line with or without --strict-mcp-config", () => {
  const bare = (strict: boolean) =>
    `claude --model opus --mcp-config "C:/g/configs/solo-6.json" ${strict ? "--strict-mcp-config " : ""}--allowedTools mcp__orrerix --resume abc`;
  for (const strict of [false, true]) {
    assert.deepEqual(stripSoloMcpFlags(bare(strict), null), { cli: "claude", command: "claude --model opus --resume abc" }, `string, strict=${strict}`);
    const argv = ["claude", "--mcp-config", "C:/g/configs/solo-6.json", ...(strict ? ["--strict-mcp-config"] : []), "--allowedTools", "mcp__orrerix", "--resume", "abc"];
    assert.deepEqual(stripSoloMcpFlags(null, argv), { cli: "claude", argv: ["claude", "--resume", "abc"] }, `argv, strict=${strict}`);
  }
  // The control: the same shape naming a server this app never minted is the human's own.
  const theirs = "claude --mcp-config \"C:/x.json\" --allowedTools mcp__someoneelse --resume abc";
  assert.deepEqual(stripSoloMcpFlags(theirs, null), { cli: null, command: theirs });
});

test("stripSoloMcpFlags on neither command nor argv reports no CLI and nothing to append to", () => {
  assert.deepEqual(stripSoloMcpFlags(null, null), { cli: null });
  assert.deepEqual(stripSoloMcpFlags("", []), { cli: null });
});

test("appendSoloMcpArgs appends a freshly-minted identity's flags to a cleaned command", () => {
  assert.deepEqual(
    appendSoloMcpArgs("claude --model opus --resume abc", undefined, '--mcp-config "C:/new/solo-9.json" --strict-mcp-config --allowedTools mcp__orrerix'),
    { command: 'claude --model opus --resume abc --mcp-config "C:/new/solo-9.json" --strict-mcp-config --allowedTools mcp__orrerix' }
  );
});

test("appendSoloMcpArgs appends a freshly-minted SPACED path just as well — it's still a plain string append", () => {
  assert.deepEqual(
    appendSoloMcpArgs(
      "claude --model opus --resume abc",
      undefined,
      '--mcp-config "C:/Users/Will H/solo-9.json" --strict-mcp-config --allowedTools mcp__orrerix'
    ),
    { command: 'claude --model opus --resume abc --mcp-config "C:/Users/Will H/solo-9.json" --strict-mcp-config --allowedTools mcp__orrerix' }
  );
});

test("appendSoloMcpArgs works on the argv form, tokenizing mcpArgs", () => {
  assert.deepEqual(appendSoloMcpArgs(undefined, ["claude", "--resume", "abc"], "--additional-mcp-config @/new/solo-9.json --allow-tool orrerix"), {
    argv: ["claude", "--resume", "abc", "--additional-mcp-config", "@/new/solo-9.json", "--allow-tool", "orrerix"],
  });
});

// #439 review N2: the argv form must not embed literal quote characters, and
// a spaced path must land as ONE argv element — not two, and not with a
// stray `"` glued to either half. Latent today (solo panes are never
// argv-spawned), but latent-and-wrong is not an acceptable resting state.
test("appendSoloMcpArgs on the argv form strips quotes and keeps a SPACED path as one element", () => {
  assert.deepEqual(
    appendSoloMcpArgs(
      undefined,
      ["claude", "--resume", "abc"],
      '--mcp-config "C:/Users/Will H/solo-9.json" --strict-mcp-config --allowedTools mcp__orrerix'
    ),
    {
      argv: [
        "claude",
        "--resume",
        "abc",
        "--mcp-config",
        "C:/Users/Will H/solo-9.json",
        "--strict-mcp-config",
        "--allowedTools",
        "mcp__orrerix",
      ],
    }
  );
});

test("strip + append round-trips: a resumed claude command replaces the dead SPACED path with a fresh SPACED path, never the recorded one", () => {
  // This is the actual bug (#439): agentResumeCommand alone keeps EVERY flag
  // except the session ones, so the dead --mcp-config path survives it intact.
  // Both the dead and the fresh path carry a space (the real shape of a
  // Windows profile path), pinning B1's fix end to end, not just in isolation.
  const recorded =
    'claude --mcp-config "C:/Users/Old User/dead/configs/solo-6.json" --strict-mcp-config --allowedTools mcp__orrerix --session-id old';
  const resumed = agentResumeCommand(recorded, null, "new-session");
  assert.match(resumed.command!, /Old User\/dead\/configs\/solo-6\.json/, "sanity: the dead path is still there pre-strip");
  // The fix: strip the dead flags, then append a freshly-minted config's flags.
  const stripped = stripSoloMcpFlags(resumed.command, resumed.argv);
  assert.equal(stripped.cli, "claude");
  const final = appendSoloMcpArgs(
    stripped.command,
    stripped.argv,
    '--mcp-config "C:/Users/New User/fresh/configs/solo-42.json" --strict-mcp-config --allowedTools mcp__orrerix'
  );
  assert.doesNotMatch(final.command!, /Old User\/dead\/configs\/solo-6\.json/, "the dead path must never survive restore");
  assert.match(final.command!, /New User\/fresh\/configs\/solo-42\.json/, "a freshly-minted path replaces it");
  assert.match(final.command!, /--resume new-session/, "still a real resume, never a replayed prompt");
});

// ---------- layout plan: reconstructible round-trip ----------
//
// The plan must be replayable into the EXACT tree — structure and weights.
// `rebuild` below is a pure model of grid.ts's `insertBeside` + the weight rule
// panerestore documents, so a serialize → plan → replay round-trip can be
// asserted here without a DOM. If P4's real grid wiring matches this model,
// restore is faithful; the model IS the contract.

type SimNode =
  | { kind: "leaf"; weight: number; pending: number[]; action: RestoreAction; parent: SimSplit | null }
  | SimSplit;
interface SimSplit {
  kind: "split";
  dir: "row" | "column";
  weight: number;
  children: SimNode[];
  parent: SimSplit | null;
}

/** Replay an open-plan through a model of grid.insertBeside, returning the rebuilt
 *  tree. Mirrors: same-direction parent → add a sibling; else wrap the anchor in a
 *  new 2-way split that inherits the anchor's slot weight. Applies the weight
 *  chain the same way the real restore must (outer slot weight to the new split,
 *  next weight to the anchor inside it). */
function rebuild(steps: RestoreOpenStep[]): SimNode {
  const leaves: SimNode[] = [];
  let root: SimNode = {
    kind: "leaf",
    weight: steps[0].weights[0],
    pending: steps[0].weights.slice(1),
    action: steps[0].action,
    parent: null,
  };
  leaves.push(root);
  for (let i = 1; i < steps.length; i++) {
    const s = steps[i];
    const anchor = leaves[s.relativeTo!];
    const leaf: SimNode = {
      kind: "leaf",
      weight: s.weights[0],
      pending: s.weights.slice(1),
      action: s.action,
      parent: null,
    };
    leaves.push(leaf);
    const parent = anchor.parent;
    if (parent && parent.dir === s.dir) {
      // Mirror grid.insertBeside: a same-direction sibling splices in AFTER the
      // anchor (idx+1), NOT appended at the end — this is what makes a
      // wrong-anchor plan reorder middle siblings and get caught here.
      leaf.parent = parent;
      parent.children.splice(parent.children.indexOf(anchor) + 1, 0, leaf);
    } else {
      const split: SimSplit = {
        kind: "split",
        dir: s.dir,
        weight: anchor.weight, // new split takes the anchor's outer slot
        children: [anchor, leaf],
        parent,
      };
      anchor.weight = anchor.pending.shift()!; // anchor's weight one level in
      anchor.parent = split;
      leaf.parent = split;
      if (parent) parent.children[parent.children.indexOf(anchor)] = split;
      else root = split;
    }
  }
  return root;
}

/** Strip a persisted tree to the comparable shape `rebuild` produces (panes →
 *  their restore actions, no parent pointers). */
function actionTree(node: PersistedLayoutNode): unknown {
  return node.kind === "leaf"
    ? { kind: "leaf", weight: node.weight, action: planPaneRestore(node.pane) }
    : { kind: "split", dir: node.dir, weight: node.weight, children: node.children.map(actionTree) };
}

/** Strip a rebuilt SimNode to the same comparable shape. */
function simShape(node: SimNode): unknown {
  return node.kind === "leaf"
    ? { kind: "leaf", weight: node.weight, action: node.action }
    : { kind: "split", dir: node.dir, weight: node.weight, children: node.children.map(simShape) };
}

const leaf = (weight: number, over: Partial<PersistedPane>): PersistedLayoutNode => ({
  kind: "leaf",
  weight,
  pane: pane(over),
});

// A 2×2 grid: row of two column-splits. Distinct weights everywhere so a weight
// drop or a mis-nesting is caught.
const GRID_2x2: PersistedLayoutNode = {
  kind: "split",
  dir: "row",
  weight: 1,
  children: [
    { kind: "split", dir: "column", weight: 3, children: [leaf(1, { name: "A" }), leaf(2, { name: "B" })] },
    { kind: "split", dir: "column", weight: 6, children: [leaf(4, { name: "C" }), leaf(5, { name: "D" })] },
  ],
};

// Four stacked panes: a single column split of four leaves.
const STACK_4: PersistedLayoutNode = {
  kind: "split",
  dir: "column",
  weight: 1,
  children: [leaf(1, { name: "A" }), leaf(2, { name: "B" }), leaf(3, { name: "C" }), leaf(4, { name: "D" })],
};

// Asymmetric nesting with a weighted subtree (the divided divider case).
const ASYMMETRIC: PersistedLayoutNode = {
  kind: "split",
  dir: "row",
  weight: 1,
  children: [
    leaf(1, { paneKind: "terminal", name: "left", cwd: "/a", shellKind: "cmd" }),
    {
      kind: "split",
      dir: "column",
      weight: 3, // outer divider dragged to 25/75 — must survive
      children: [
        leaf(1, { paneKind: "agent", name: "top", command: "claude", sessionId: "s1" }),
        leaf(2, { paneKind: "orch", name: "bottom" }),
      ],
    },
  ],
};

for (const [label, tree] of [
  ["2×2 grid", GRID_2x2],
  ["4-pane stack", STACK_4],
  ["asymmetric weighted nesting", ASYMMETRIC],
] as const) {
  test(`round-trip is structure- AND weight-identical: ${label}`, () => {
    const rebuilt = rebuild(planLayoutRestore(tree));
    assert.deepEqual(simShape(rebuilt), actionTree(tree));
  });
}

/** In-order leaf names of a rebuilt tree — to pin sibling ORDER, not just shape. */
function leafOrder(node: SimNode): string[] {
  if (node.kind === "leaf") {
    const a = node.action;
    return [a.name];
  }
  return node.children.flatMap(leafOrder);
}

test("≥3 siblings replay in insertion order (grid splices after the anchor, so anchoring must walk forward)", () => {
  // The exact regression: col[A,B,C,D] must NOT come back as col[A,D,C,B].
  assert.deepEqual(leafOrder(rebuild(planLayoutRestore(STACK_4))), ["A", "B", "C", "D"]);
  // And a 3-wide row, for good measure.
  const ROW_3: PersistedLayoutNode = {
    kind: "split",
    dir: "row",
    weight: 1,
    children: [leaf(1, { name: "X" }), leaf(1, { name: "Y" }), leaf(1, { name: "Z" })],
  };
  assert.deepEqual(leafOrder(rebuild(planLayoutRestore(ROW_3))), ["X", "Y", "Z"]);
});

test("a 2×2 grid and 4 stacked panes produce DIFFERENT plans (the ambiguity the flat list lost)", () => {
  // The whole point: distinct nestings must not flatten to the same sequence, or
  // no P4 wiring could tell them apart.
  assert.notDeepEqual(planLayoutRestore(GRID_2x2), planLayoutRestore(STACK_4));
  // And each rebuilds only to itself.
  assert.deepEqual(simShape(rebuild(planLayoutRestore(GRID_2x2))), actionTree(GRID_2x2));
  assert.deepEqual(simShape(rebuild(planLayoutRestore(STACK_4))), actionTree(STACK_4));
  assert.notDeepEqual(simShape(rebuild(planLayoutRestore(GRID_2x2))), actionTree(STACK_4));
});

test("the second+ child of a split carries the dir; the first child never re-opens", () => {
  // left is the row's anchor (relativeTo null, the grid-filling root); the column
  // subtree's ENTRY (top) opens with the ROW dir relative to left, and only its
  // sibling (bottom) opens with the column dir — the reviewer's "dir belongs to
  // the second leaf" rule.
  const steps = planLayoutRestore(ASYMMETRIC);
  assert.deepEqual(
    steps.map((s) => ({ type: s.action.type, rel: s.relativeTo, dir: s.dir })),
    [
      { type: "spawn-terminal", rel: null, dir: "row" }, // left (root fill)
      { type: "resume-agent", rel: 0, dir: "row" }, // column subtree entry, opened in ROW beside left
      { type: "dormant-group", rel: 1, dir: "column" }, // bottom, opened in COLUMN beside top
    ]
  );
  // The weighted subtree's weight (3) is carried, not dropped.
  assert.deepEqual(steps[1].weights, [3, 1], "column-subtree slot weight 3, then top's own weight 1");
});

test("planLayoutRestore on a single leaf yields one root-fill step", () => {
  const steps = planLayoutRestore(leaf(1, { paneKind: "terminal", name: "solo" }));
  assert.equal(steps.length, 1);
  assert.equal(steps[0].relativeTo, null);
  assert.equal(steps[0].action.type, "spawn-terminal");
  assert.deepEqual(simShape(rebuild(steps)), actionTree(leaf(1, { paneKind: "terminal", name: "solo" })));
});

// #456: programFromRestore — which CLI a restored command/argv would invoke,
// used to gate the copilot autopilot-dialog watcher onto restore actions the
// same way a fresh launch gets it.
test("programFromRestore reads the first token of a string command, lowercased", () => {
  assert.equal(programFromRestore("copilot --resume abc-123 --autopilot", null), "copilot");
  assert.equal(programFromRestore("Claude --resume abc-123", null), "claude");
});

test("programFromRestore falls back to argv when there's no string command", () => {
  assert.equal(programFromRestore(null, ["copilot", "--resume", "abc-123"]), "copilot");
  assert.equal(programFromRestore("", ["copilot", "--resume", "abc-123"]), "copilot");
});

test("programFromRestore is null with neither a command nor argv", () => {
  assert.equal(programFromRestore(null, null), null);
  assert.equal(programFromRestore("", []), null);
  assert.equal(programFromRestore("   ", null), null);
});

// #457 (finding 3 from the design intake): the concrete named bug —
// programFromRestore (and its two now-converged siblings, Pane.agentCli and
// main.ts's D2 dormant-card sniff) used to compare the raw first token
// directly against "claude"/"copilot", so a path-qualified or
// `.exe`/`.cmd`-suffixed recorded command silently matched neither and every
// per-CLI restore behavior (autopilot watcher, resume-candidate card,
// Pane.agentCli) just didn't apply — no error, just silently wrong.
test("programFromRestore recognizes an .exe-suffixed command", () => {
  assert.equal(programFromRestore("copilot.exe --resume abc-123", null), "copilot");
  assert.equal(programFromRestore("Claude.EXE --resume abc-123", null), "claude", "case-insensitive suffix too");
});

test("programFromRestore recognizes a path-qualified command", () => {
  assert.equal(programFromRestore("C:\\tools\\copilot.exe --resume abc", null), "copilot");
  assert.equal(programFromRestore("/usr/local/bin/claude --resume abc", null), "claude");
  assert.equal(programFromRestore(null, ["C:\\tools\\copilot.exe", "--resume", "abc"]), "copilot");
});

test("normalizeAgentProgram: bare name, path-qualified, and .exe/.cmd/.bat suffixed all converge to the same lowercase program", () => {
  for (const raw of [
    "claude",
    "Claude",
    "claude.exe",
    "CLAUDE.EXE",
    "claude.cmd",
    "claude.bat",
    "C:\\Users\\me\\AppData\\Roaming\\npm\\claude.cmd",
    "/usr/local/bin/claude",
  ]) {
    assert.equal(normalizeAgentProgram(raw), "claude", `expected "claude" from ${JSON.stringify(raw)}`);
  }
});

test("normalizeAgentProgram: an unrelated program is left alone (lowercased, extension stripped) — never coerced to claude/copilot", () => {
  assert.equal(normalizeAgentProgram("bash"), "bash");
  assert.equal(normalizeAgentProgram("PowerShell.exe"), "powershell");
});

// #456 review NB1: shouldWatchCopilotOnRestore replaces three copy-pasted
// inline checks in main.ts. THE property it must hold: the watcher fires
// exactly when a restored pane is (a) copilot AND (b) actually carries
// --autopilot on whichever representation the caller has — string command
// or structured argv — never only one of the two representations.
test("shouldWatchCopilotOnRestore is true only for a copilot command that carries --autopilot", () => {
  assert.equal(shouldWatchCopilotOnRestore("copilot --resume abc --autopilot --allow-all-tools", null), true);
  assert.equal(shouldWatchCopilotOnRestore("copilot --resume abc", null), false, "copilot, but no --autopilot");
  assert.equal(shouldWatchCopilotOnRestore("claude --resume abc --autopilot", null), false, "not copilot");
  assert.equal(shouldWatchCopilotOnRestore(null, null), false);
});

test("shouldWatchCopilotOnRestore scans argv for --autopilot too — not just the string command (the NB1 asymmetry)", () => {
  // The pre-fix bug: programFromRestore falls back to argv, but the
  // --autopilot check read only the string command — an argv-only copilot
  // autopilot pane would silently skip the watcher. Assert the PROPERTY
  // (checked across whichever representation is present), not just one
  // example of it.
  assert.equal(
    shouldWatchCopilotOnRestore(null, ["copilot", "--resume", "abc", "--autopilot"]),
    true,
    "an argv-only representation must be scanned for --autopilot, same as the string form"
  );
  assert.equal(
    shouldWatchCopilotOnRestore(null, ["copilot", "--resume", "abc"]),
    false,
    "argv present but no --autopilot token — must not fire"
  );
  // A non-empty but flag-free command string must not mask an argv-only flag
  // (the same "scan both, not just whichever is non-empty" shape hasForkSession
  // guards against for --fork-session).
  assert.equal(
    shouldWatchCopilotOnRestore("", ["copilot", "--resume", "abc", "--autopilot"]),
    true
  );
});

// ---------- #887 S4: SSH panes restore dormant, never auto-reconnected ----------

test("an ssh pane restores DORMANT with its connection + recorded session — never a spawn", () => {
  // The policy, pinned: no arm of this function may auto-reconnect an ssh pane.
  // Auto-reconnecting would spend credits on a REMOTE agent CLI with no human
  // present, and would put a dead host / sleeping VPN on the boot path.
  const action = planPaneRestore(
    pane({ paneKind: "ssh", name: "build box", sshProfileId: "prof-7", sessionId: "remote-1" })
  );
  assert.deepEqual(action, {
    type: "dormant-ssh",
    name: "build box",
    profileId: "prof-7",
    sessionId: "remote-1",
    remote: null,
  });
});

test("a Run on record restores dormant carrying what it ran, and no host field (#3951)", () => {
  const remote = { cli: "pi", flags: ["--x"], cwd: "/srv/app" };
  const action = planPaneRestore(pane({ paneKind: "ssh", name: "gpu", sshProfileId: "m1", sshRemote: remote }));
  assert.deepEqual(action, { type: "dormant-ssh", name: "gpu", profileId: "m1", sessionId: null, remote });
});

test("an ssh pane with no recorded session still restores dormant (a login shell / non-claude CLI)", () => {
  // Only claude's identity travels on the command line, so every other remote CLI
  // — and a plain login shell — restores with no session to resume. That is a
  // reconnect with a fresh conversation, not a pane that fails to come back.
  const action = planPaneRestore(pane({ paneKind: "ssh", name: "box", sshProfileId: "p1" }));
  assert.deepEqual(action, { type: "dormant-ssh", name: "box", profileId: "p1", sessionId: null, remote: null });
});

test("an ssh pane whose profile was never recorded restores dormant with a null connection", () => {
  // Nothing to reconnect WITH — but the pane still comes back and says so, rather
  // than vanishing out of the restored layout.
  const action = planPaneRestore(pane({ paneKind: "ssh", name: "box" }));
  assert.equal(action.type, "dormant-ssh");
  assert.equal(action.type === "dormant-ssh" ? action.profileId : "unreachable", null);
});

test("GUARDRAIL: a persisted ssh leaf can NEVER restore into an orchestration identity (#887/#888)", () => {
  // tabs.json is a plain file a human can hand-edit, and restore is the one path
  // that turns a file on disk into a spawn — so this is where an ssh pane could
  // otherwise acquire a group. The record below carries every orchestration field
  // the schema has room for; the restore action must carry none of them onward.
  //
  // If a future edit copies the dormant-GROUP arm's shape into the ssh arm (the
  // plausible mistake — they are adjacent and look alike), this goes red.
  const action = planPaneRestore(
    pane({
      paneKind: "ssh",
      name: "remote box",
      sshProfileId: "prof-1",
      lead: false,
      forkOf: null,
      watched: false,
      sessionId: "s-1",
      role: "worker",
      groupId: "loomux-deadbeef",
    })
  );
  assert.equal(action.type, "dormant-ssh");
  const serialized = JSON.stringify(action);
  assert.ok(!serialized.includes("worker"), `no orchestration ROLE may survive restore: ${serialized}`);
  assert.ok(
    !serialized.includes("loomux-deadbeef"),
    `no orchestration GROUP may survive restore: ${serialized}`
  );
  // Belt: the shape itself has no room for one, so a later reader can see the
  // boundary is structural rather than a filter that has to be remembered.
  assert.ok(!("role" in action) && !("groupId" in action) && !("embeds" in action));
});

test("a recorded ssh command line is NOT carried into the restore action", () => {
  // The reconnect re-derives its argv from the saved PROFILE (sshprofile.ts's id
  // contract), so an argv that somehow reached the record — a hand-edit, or an
  // older shape — must not become the thing that gets spawned: a claude remote
  // command carries `--session-id <id>`, which CREATES that session, and replaying
  // it against a session the earlier run already made is an error, not a
  // reconnect.
  const action = planPaneRestore(
    pane({
      paneKind: "ssh",
      name: "box",
      sshProfileId: "p1",
      lead: false,
      forkOf: null,
      watched: false,
      command: "ssh host",
      argv: ["ssh", "-t", "host", "--", "claude --session-id s-1"],
    })
  );
  const serialized = JSON.stringify(action);
  assert.ok(!serialized.includes("--session-id"), `no captured command line may ride along: ${serialized}`);
  assert.ok(!serialized.includes("ssh host"), `…nor the captured command string: ${serialized}`);
  assert.ok(!serialized.includes("\"-t\""), `…nor a captured argv token: ${serialized}`);
});
// ---------- #2126 P2: pi names a session with a flag that opens OR creates ----------
//
// pi has BOTH spellings and they are not synonyms:
//   `--session-id <id>`  opens the named session, CREATING it with that id if it
//                        does not exist (`SOURCE` main.ts's `createSessionManager`:
//                        `findLocalSessionByExactId(id, …)` … else
//                        `SessionManager.create(cwd, dir, { id })`);
//   `--session <path|id>` continues an EXISTING one, and fails if there is none.
// pi refuses the two together (`validateSessionIdFlags`).
//
// That one fact decides every assertion below, and it is the reason pi's resume
// and fresh commands are IDENTICAL where claude's and copilot's differ.

test("a pi line is recognised, and its id is read from either spelling (#2126)", () => {
  assert.equal(sessionCliFromCommand("pi --session-id abc"), "pi");
  assert.equal(sessionCliFromCommand("pi"), "pi");
  // Path-qualified and `.exe`-suffixed forms normalize, like every other CLI.
  assert.equal(sessionCliFromCommand("C:\\tools\\pi.exe --session-id abc"), "pi");
  assert.equal(sessionCliFromCommand("/usr/local/bin/pi"), "pi");

  // `--session-id` is the flag loomux emits, on a fresh launch and a resume.
  assert.equal(sessionIdFromCommand("pi --session-id abc", null), "abc");
  assert.equal(sessionIdFromCommand("pi --session-id=abc", null), "abc");
  assert.equal(sessionIdFromCommand(null, ["pi", "--session-id", "abc"]), "abc");
  // `--session` is the flag the SESSIONS TAB's own `resume_command` emits
  // (`pi --session <id>`, straight from the backend's scanner), so a pane opened
  // from that tab must still yield its id here — without this the pane's next
  // restore would record `sessionId: null` and its Resume card would have
  // nothing to resume, the exact #1563 A1 failure opencode had.
  assert.equal(sessionIdFromCommand("pi --session abc", null), "abc");
  assert.equal(sessionIdFromCommand("pi --session=abc", null), "abc");

  // …and ONLY on a pi line. `--session` on a claude or copilot line is a flag
  // this project has never established the meaning of, so it is not read as
  // identity there — the same per-CLI restriction `OPENCODE_SESSION_FLAG_NAMES`
  // carries. (Positive control for that negative: the same line with
  // `--session-id` DOES yield an id, so the null below is the flag-name rule and
  // not a broken fixture.)
  assert.equal(sessionIdFromCommand("claude --session abc", null), null);
  assert.equal(sessionIdFromCommand("claude --session-id abc", null), "abc");
});

test("pi resumes and starts fresh with the SAME flag, because that flag does both (#2126)", () => {
  // Resume: `--session-id`, not claude's `--resume` (pi has no such flag) and
  // not `--session` (which requires the file to exist — and a pi session file is
  // not created until the first assistant response, so a pane killed before it
  // was ever prompted has a real pre-minted id and no file at all).
  assert.deepEqual(agentResumeCommand("pi", null, "s1"), { command: "pi --session-id s1" });
  assert.deepEqual(agentFreshCommand("pi", null, "s1"), { command: "pi --session-id s1" });

  // Every other flag on the line survives — the resumed pane matches how it was
  // launched (#442's guarantee).
  assert.deepEqual(agentResumeCommand("pi --model anthropic/claude-sonnet-5 --thinking high", null, "s2"), {
    command: "pi --model anthropic/claude-sonnet-5 --thinking high --session-id s2",
  });

  // A stale id is DROPPED rather than doubled, in every spelling and both
  // representations — including a `--session` recorded by the Sessions tab,
  // which pi would refuse alongside `--session-id`.
  assert.deepEqual(agentResumeCommand("pi --session-id old", null, "new"), { command: "pi --session-id new" });
  assert.deepEqual(agentResumeCommand("pi --session old", null, "new"), { command: "pi --session-id new" });
  assert.deepEqual(agentResumeCommand("pi --session=old --model m", null, "new"), {
    command: "pi --model m --session-id new",
  });
  assert.deepEqual(agentResumeCommand(null, ["pi", "--session", "old"], "new"), {
    argv: ["pi", "--session-id", "new"],
  });
  assert.deepEqual(agentFreshCommand(null, ["pi", "--session-id", "old"], "new"), {
    argv: ["pi", "--session-id", "new"],
  });
  // The FRESH path has to excise `--session` too, not just `--session-id`: a
  // pane opened from the Sessions tab is recorded with `pi --session <id>`, and
  // pi refuses that flag alongside the `--session-id` this appends.
  assert.deepEqual(agentFreshCommand("pi --session old --model m", null, "new"), {
    command: "pi --model m --session-id new",
  });
  assert.deepEqual(agentFreshCommand(null, ["pi", "--session", "old"], "new"), {
    argv: ["pi", "--session-id", "new"],
  });

  // THE POINT OF THE PAIR BEING EQUAL, pinned so it reads as a decision rather
  // than a copy-paste: opencode's fresh command DROPS its identity because no
  // opencode flag can pre-assign one, and pi's keeps it because `--session-id`
  // is exactly such a flag. Same rule, opposite answers, one vendor fact apart.
  assert.deepEqual(agentFreshCommand("opencode --session old", null, "new"), { command: "opencode" });
  assert.notDeepEqual(agentFreshCommand("pi --session old", null, "new"), { command: "pi" });
});

test("a solo pi pane's stale MCP flag is excised — and only on a pi line (#2126)", () => {
  // pi's solo identity is ONE flag and its value: `--mcp-config <path>`, with no
  // allow-list token after it (pi has no permission surface to name one to, and
  // exclusivity rides on PI_MCP_CONFIG_MODE in the pane env). The path is
  // deleted at agent exit like claude's, so replaying it boots a pane with no
  // orrerix tools at all.
  const cfg = 'C:\\Users\\Will H\\AppData\\Roaming\\loomux\\orchestration\\__solo__\\configs\\solo-3.json';
  assert.deepEqual(stripSoloMcpFlags(`pi --session-id s1 --mcp-config "${cfg}"`, null), {
    cli: "pi",
    command: "pi --session-id s1",
  });
  assert.deepEqual(stripSoloMcpFlags(null, ["pi", "--session-id", "s1", "--mcp-config", cfg]), {
    cli: "pi",
    argv: ["pi", "--session-id", "s1"],
  });

  // THE REASON THAT BRANCH IS PROGRAM-GATED. `--mcp-config <path>` is also the
  // leading half of claude's group and a flag a human may reasonably have typed;
  // an ungated match would classify this line as pi's and delete the human's own
  // flag on every restore. It must come back untouched, byte for byte.
  const handTyped = "claude --mcp-config ./my-servers.json";
  assert.deepEqual(stripSoloMcpFlags(handTyped, null), { cli: null, command: handTyped });
  assert.deepEqual(stripSoloMcpFlags(null, ["claude", "--mcp-config", "./my-servers.json"]), {
    cli: null,
    argv: ["claude", "--mcp-config", "./my-servers.json"],
  });

  // And claude's own FULL group is still claude's — the anchored patterns get
  // first refusal, so widening this function did not steal a claude line.
  assert.equal(
    stripSoloMcpFlags(`claude --mcp-config "${cfg}" --strict-mcp-config --allowedTools mcp__orrerix`, null).cli,
    "claude"
  );
});

test("the argv-seam CLI set is one list, not three hand-typed copies (#2126)", () => {
  // `applyChannelTools` (the toggle's visibility), the launcher's mint gate and
  // `stripSoloMcpFlags`'s excision all have to agree about which CLIs can be
  // handed a channel identity on a command line. They used to carry two copies
  // of the pair and a third implicit answer; missing one is silent — a CLI
  // offered the toggle but never minted for, or minted for with the toggle
  // hidden.
  assert.deepEqual([...SOLO_MCP_CLIS].sort(), ["claude", "codex", "copilot", "pi"]);
  assert.ok(isSoloMcpCli("pi"));
  assert.ok(isSoloMcpCli("claude"));
  assert.ok(isSoloMcpCli("copilot"));
  // #2515 C2. codex's seam is one indirection out from the other three — the
  // flag names a PROFILE FILE that carries the MCP servers, rather than the
  // MCP config itself — but it is still a flag on the command line, which is
  // what this set is about.
  assert.ok(isSoloMcpCli("codex"));
  // Everything else stays lazy — adopted delivery-only on the human's first
  // Connect gesture, never eagerly minted. `codex` was in this list until
  // #2515 C2 and is deliberately not merely deleted from it: it moved to the
  // positive assertion above, so the widening is pinned in both directions.
  for (const other of ["opencode", "gemini", "custom", "", null, undefined]) {
    assert.ok(!isSoloMcpCli(other), `${other} must not be offered an eager solo identity`);
  }

  // Every member is a CLI `stripSoloMcpFlags` can actually recognise — the list
  // and the excision cannot drift apart into a CLI that is minted for and never
  // cleaned up.
  const minted: Record<string, string> = {
    claude: 'claude --mcp-config "c.json" --strict-mcp-config --allowedTools mcp__orrerix',
    copilot: 'copilot --additional-mcp-config "@c.json" --allow-tool orrerix',
    pi: 'pi --mcp-config "c.json"',
    codex: "codex -p orrerix-solo-1",
  };
  for (const cli of SOLO_MCP_CLIS) {
    assert.equal(stripSoloMcpFlags(minted[cli], null).cli, cli, `${cli}'s minted flags are not excised`);
  }
});

// ---------- #2515 C2: codex names a session with a SUBCOMMAND ----------
//
// Every other CLI this module rewrites names its session with a FLAG, so the
// excision can match on a flag name. codex does not: `codex resume <id>` is a
// subcommand, and `resume --last` is a second form of it whose argument looks
// exactly like the next flag. Both facts are read off `codex resume --help` at
// 0.153.4 (`Usage: codex resume [OPTIONS] [SESSION_ID] [PROMPT]`, and `--last`
// "Continue the most recent session without showing the picker"), quoted beside
// `CODEX_RESUME_SUBCOMMAND`.
//
// The line is not hypothetical: it is what a Sessions-tab restore records for
// the pane (`codex resume <id>`, straight from the backend's `build_resume_
// command`), which is exactly the input the NEXT tab restore feeds back in.

test("resume rewrites a codex line with the resume subcommand, never a flag", () => {
  assert.deepEqual(agentResumeCommand("codex -C /repo", null, "cx-a"), {
    command: "codex -C /repo resume cx-a",
  });
  // Every other recorded flag survives, and `-C` above all: it is what stops
  // codex prompting about which directory to resume into.
  assert.deepEqual(agentResumeCommand('codex -C "C:\\my repo" -m gpt-5.1 -p work', null, "cx-b"), {
    command: 'codex -C "C:\\my repo" -m gpt-5.1 -p work resume cx-b',
  });
  // argv form, same grammar.
  assert.deepEqual(agentResumeCommand(null, ["codex", "-C", "/repo"], "cx-c"), {
    argv: ["codex", "-C", "/repo", "resume", "cx-c"],
  });
});

test("a codex line already carrying a resume is rewritten, never doubled", () => {
  // THE COMPOUNDING FAILURE THIS EXISTS TO STOP, and the reason the excision
  // could not be skipped for a subcommand: `codex resume A resume B` is not a
  // command codex can parse, and every restore would add another pair.
  assert.deepEqual(agentResumeCommand("codex -C /repo resume old-id", null, "new-id"), {
    command: "codex -C /repo resume new-id",
  });
  assert.deepEqual(agentResumeCommand(null, ["codex", "resume", "old-id"], "new-id"), {
    argv: ["codex", "resume", "new-id"],
  });
  // Idempotent under repetition: two restores of the same pane converge rather
  // than accumulating, which is the property a naive append loses.
  const once = agentResumeCommand("codex -C /repo", null, "x").command!;
  const twice = agentResumeCommand(once, null, "x").command!;
  assert.equal(twice, once);
});

test("`resume --last` is excised as one unit, not left behind as a stray flag", () => {
  // `--last` is the one argument to `resume` that STARTS WITH `--`, so the
  // general "consume the following value unless it looks like a flag" rule the
  // flag excision uses would drop `resume` and strand `--last`. The pane would
  // then boot `codex --last`, an unknown root flag — a hard error rather than a
  // wrong resume, but a broken pane either way.
  assert.deepEqual(agentResumeCommand("codex -C /repo resume --last", null, "cx-a"), {
    command: "codex -C /repo resume cx-a",
  });
  assert.deepEqual(agentResumeCommand(null, ["codex", "resume", "--last"], "cx-a"), {
    argv: ["codex", "resume", "cx-a"],
  });
  // A BARE trailing `resume` (codex's interactive picker) has no argument at
  // all, and must not swallow whatever follows it — here, nothing.
  assert.deepEqual(agentResumeCommand("codex resume", null, "cx-a"), {
    command: "codex resume cx-a",
  });
  // ...nor a flag that follows it. `--search` is a ROOT option — it is in
  // `codex --help`, not in `codex resume --help` — and codex's root options are
  // inherited BY the subcommand, so moving it ahead of `resume` is a valid
  // rewrite of a valid line, which is why this expectation is what it is.
  //
  // The comment here used to say `--search` "belongs to the subcommand", which
  // is backwards, and a wrong rationale on a correct assertion is how a later
  // round "fixes" the assertion instead (review round 1, W3 — and the round
  // that proposed exactly that fix, R1).
  //
  // The case the old comment was reaching for is `--all`, which really IS
  // resume-only. This rule relocates it to root too, where clap rejects it —
  // a loud failure on a hand-typed line, never a wrong-session resume, and the
  // residual `isCodexResumeArgument` documents rather than a case to assert as
  // desired output.
  assert.deepEqual(agentResumeCommand("codex resume --search", null, "cx-a"), {
    command: "codex --search resume cx-a",
  });
});

test("the codex excision is program-gated: another CLI's line keeps its own words", () => {
  // THE NEGATIVE CONTROL, and it is sharper for codex than for any other arm
  // here, because `resume` is a bare WORD rather than a `--`-prefixed token.
  // A claude line is rewritten by the flag path exactly as before, and its
  // `-p` — which for codex is the solo-profile flag — is untouched.
  assert.deepEqual(agentResumeCommand("claude -p x", null, "s1"), {
    command: "claude -p x --resume s1",
  });
  // A copilot line keeps the `=` form (property 2) — the codex arm must not
  // have intercepted it.
  assert.deepEqual(agentResumeCommand("copilot --model gpt-5", null, "s1"), {
    command: "copilot --model gpt-5 --resume=s1",
  });
  // And a quoted `resume` on a codex line is content, not the subcommand — the
  // same quote-immunity that protects a quoted `--resume`.
  assert.deepEqual(agentResumeCommand('codex -C /repo --prompt "please resume this"', null, "cx"), {
    command: 'codex -C /repo --prompt "please resume this" resume cx',
  });
});

test("a fresh codex respawn keeps NO session id, because no codex flag can assign one", () => {
  // opencode's reason, not pi's: codex's TUI `Cli` does carry a
  // `resume_session_id`, but it is `#[clap(skip)]` — "Internal … Set by the
  // top-level `codex resume {SESSION_ID}` wrapper; not exposed as a public
  // flag" — so there is nothing to append. Appending `--session-id` (what the
  // shared arm would do) hands codex a flag it does not know.
  assert.deepEqual(agentFreshCommand("codex -C /repo resume old-id", null, "new-id"), {
    command: "codex -C /repo",
  });
  assert.deepEqual(agentFreshCommand(null, ["codex", "resume", "old-id"], "new-id"), {
    argv: ["codex"],
  });
  // NEGATIVE CONTROL for the arm, not just for the CLI: pi DOES keep its
  // identity across the same fallback, so this asserts a real difference in
  // behaviour rather than a function that drops ids for everyone.
  assert.deepEqual(agentFreshCommand("pi --session old-id", null, "new-id"), {
    command: "pi --session-id new-id",
  });
});

test("a solo codex pane's minted profile is excised, and a human's own -p is not", () => {
  // loomux namespaces every profile it mints `<brand>-…`, and the excision
  // requires that prefix. Without it, `-p` — an ordinary codex flag — would be
  // deleted from a human's line on every restore.
  assert.deepEqual(stripSoloMcpFlags("codex -C /repo -p orrerix-solo-1", null), {
    cli: "codex",
    command: "codex -C /repo",
  });
  // The legacy brand too: this module reads command lines saved by a PAST
  // session, and one recorded before the rename still names the old server.
  assert.equal(stripSoloMcpFlags("codex -p loomux-solo-2", null).cli, "codex");
  // Long form, and the argv shape.
  assert.equal(stripSoloMcpFlags("codex --profile orrerix-solo-1", null).cli, "codex");
  assert.deepEqual(stripSoloMcpFlags(null, ["codex", "-p", "orrerix-solo-1", "-C", "/repo"]), {
    cli: "codex",
    argv: ["codex", "-C", "/repo"],
  });

  // THE HUMAN'S OWN PROFILE — the assertion this arm is built around, and the
  // reason it is stronger than pi's neighbouring residual, where a human's own
  // `--mcp-config` IS stripped and re-minted. `cli: null` also means the
  // command comes back byte-identical, which is asserted rather than assumed.
  const own = "codex -C /repo -p work";
  assert.deepEqual(stripSoloMcpFlags(own, null), { cli: null, command: own });
  assert.deepEqual(stripSoloMcpFlags(null, ["codex", "-p", "work"]), {
    cli: null,
    argv: ["codex", "-p", "work"],
  });
  // A profile merely CONTAINING the brand, rather than prefixed by it, is the
  // human's too — the prefix is the namespace, not a substring test.
  assert.equal(stripSoloMcpFlags("codex -p my-orrerix-thing", null).cli, null);

  // PROGRAM-GATED: `-p` means something else on other CLIs (claude's `--print`
  // short form among them), so a brand-prefixed value on a non-codex line is
  // not proof of whose flag it is.
  assert.equal(stripSoloMcpFlags("claude -p orrerix-solo-1", null).cli, null);
});


test("a short root flag after `resume` is a flag, not a session id (#2515 C2 review W2)", () => {
  // THE DEFECT THIS PINS. `isCodexResumeArgument` tested `--`, and codex has
  // SEVEN short root options — `codex --help` at 0.153.4: `-c/--config`,
  // `-i/--image`, `-m/--model`, `-p/--profile`, `-s/--sandbox`, `-C/--cd`,
  // `-a/--ask-for-approval`. Each was consumed as a session id.
  //
  // The reported instance, exactly: `-c` was eaten, so the rebuilt line put
  // `model=o3` where codex reads the root `[PROMPT]` positional.
  assert.deepEqual(agentResumeCommand("codex -C /repo resume -c model=o3", null, "new-id"), {
    command: "codex -C /repo -c model=o3 resume new-id",
  });

  // Every one of the seven, so the fix is pinned against the FLAG SET rather
  // than against the one example a review happened to name. A loop, because
  // seven hand-written assertions is seven chances to leave one out — and each
  // asserts the flag AND its value both survive.
  for (const flag of ["-c", "-i", "-m", "-p", "-s", "-C", "-a"]) {
    assert.deepEqual(
      agentResumeCommand(`codex resume ${flag} value`, null, "cx"),
      { command: `codex ${flag} value resume cx` },
      `${flag} must not be consumed as a session id`
    );
  }

  // NEGATIVE CONTROL, and it is what stops the fix from being "never consume
  // anything": a real id still IS consumed, so the excision has not simply
  // stopped working. Without this the loop above passes against a predicate
  // that returns false unconditionally.
  assert.deepEqual(agentResumeCommand("codex resume old-id", null, "new-id"), {
    command: "codex resume new-id",
  });
  // …and `--last`, the one `-`-prefixed token that IS resume's own argument,
  // is still consumed — the case a blanket "anything with a dash is a flag"
  // would have broken.
  assert.deepEqual(agentResumeCommand("codex resume --last", null, "new-id"), {
    command: "codex resume new-id",
  });

  // The argv form takes the same rule, since it shares the predicate.
  assert.deepEqual(agentResumeCommand(null, ["codex", "resume", "-m", "gpt-5"], "cx"), {
    argv: ["codex", "-m", "gpt-5", "resume", "cx"],
  });
});

// ---------- #2519 C2: the strip grammar, pinned against the EMITTER ----------

test("the lead marker this module strips is the one the backend actually emits (#2519)", () => {
  // C1 shipped `LEAD_AGENT_DISALLOW_RE` against a HAND-WRITTEN marker string,
  // and said so in its own premortem: if slice B's emitter spelled the flag any
  // other way, the round-trip would silently duplicate flags and nothing on this
  // side could catch it. B has landed, so the string is checkable — read it out
  // of the Rust that produces it rather than restating it here, which is the
  // same edit-one-place discipline every other cross-language pin in this repo
  // keeps.
  //
  // The subject is `lead_mcp_args`'s claude arm, the ONE function that builds a
  // lead's command-line flags. A positive control comes first: if the extraction
  // finds nothing (the function renamed, the file moved), the test must FAIL
  // rather than pass over an empty string.
  const rust = readFileSync(new URL("../src-tauri/src/orchestration/solopane.rs", import.meta.url), "utf8");
  const fn = rust.slice(rust.indexOf("fn lead_mcp_args("));
  assert.ok(fn.startsWith("fn lead_mcp_args("), "lead_mcp_args must still exist — this pin has no subject otherwise");
  const claudeArm = fn.slice(fn.indexOf('"claude" =>'), fn.indexOf('"copilot" =>'));
  assert.ok(claudeArm.includes("--mcp-config"), "the claude arm was found, not an empty slice (positive control)");

  // The emitted marker, as the emitter spells it.
  // `([A-Za-z]+)` rather than a non-space run: the flag sits inside a Rust
  // format! string, so a greedy one swallows the literal's own closing bytes.
  // The alphabet is what the token may CONTAIN, never what may follow it (#1297).
  const emitted = /--disallowedTools\s+([A-Za-z]+)/.exec(claudeArm);
  assert.ok(emitted, "the claude arm must still emit --disallowedTools — if it stopped, this strip is dead code");
  assert.equal(emitted[1], "Agent", "the VALUE grammar the strip's regex is built for: a bare token, not a list");

  // …and the regex really does match a line carrying it. Not a re-derivation of
  // the string above: the point is that the two agree.
  const line = `claude --mcp-config "C:/x/configs/lead-1.json" --strict-mcp-config --allowedTools mcp__orrerix --disallowedTools ${emitted[1]}`;
  assert.match(line, LEAD_AGENT_DISALLOW_RE, "the emitted flag matches the pattern this module strips");
});

test("a lead's own launch line round-trips through strip + re-append (#2519 C2)", () => {
  // The acceptance shape for a RESTORE: `remintLeadIdentity` strips the recorded
  // line, mints a fresh group, and appends the new `mcp_args`. What must not
  // happen is a second copy of any flag — the restored pane would then carry two
  // MCP configs, one of them pointing at a config its own exit deleted.
  const recorded =
    'claude --session-id s-1 --mcp-config "C:/g/configs/lead-1.json" --strict-mcp-config ' +
    "--allowedTools mcp__orrerix --disallowedTools Agent";
  const stripped = stripSoloMcpFlags(recorded, undefined, true);
  assert.equal(stripped.cli, "claude", "a lead line carries loomux's own MCP identity, so the strip claims it");
  assert.equal(stripped.command, "claude --session-id s-1", "every minted flag is gone, the human's own line is not");
  const fresh =
    'claude --session-id s-1 --mcp-config "C:/g/configs/lead-2.json" --strict-mcp-config ' +
    "--allowedTools mcp__orrerix --disallowedTools Agent";
  assert.equal(
    appendSoloMcpArgs(
      stripped.command,
      stripped.argv,
      '--mcp-config "C:/g/configs/lead-2.json" --strict-mcp-config --allowedTools mcp__orrerix --disallowedTools Agent'
    ).command,
    fresh,
    "re-appending yields exactly one of each flag"
  );
});

test("a persisted lead plans an agent restore that says it is one (#2519 C2)", () => {
  // `lead` rides the AGENT actions, and all three of them: which one a lead
  // lands on is decided by its session id exactly as for any other agent pane,
  // and the re-mint has to happen on whichever it is.
  const rec = (over: Partial<PersistedPane>) =>
    pane({ paneKind: "agent", name: "lead", cwd: "/repo", command: "claude", lead: true, ...over });
  assert.equal(planPaneRestore(rec({ sessionId: "s-1" })).lead, true, "resume-agent");
  assert.equal(planPaneRestore(rec({ sessionId: "s-1" }), () => false).lead, true, "fresh-agent");
  assert.equal(planPaneRestore(rec({ sessionId: null })).lead, true, "dormant-agent");
  // …and the negative control, which is what makes the three above mean
  // anything: the same records without the flag plan the same actions, NOT as
  // leads. Without this, an action type that hard-coded `lead: true` would pass.
  assert.equal(planPaneRestore(rec({ sessionId: "s-1", lead: false })).lead, false, "an ordinary resume");
  assert.equal(planPaneRestore(rec({ sessionId: null, lead: false })).lead, false, "an ordinary dormant Start");
});

test("LEAD_CLIS is exactly the set `lead_mcp_args` has an arm for (#2519 C2)", () => {
  // The frontend gate and the backend's flag builder are two spellings of one
  // fact, and the failure of a hand-typed copy is silent in BOTH directions: a
  // CLI offered the toggle with no arm gets an internal-error toast ("loomux
  // has no lead command-line flags for <cli>"), and a CLI that gained an arm
  // with no entry here stays hidden for no reason anyone would find.
  //
  // So the set is READ out of the Rust rather than restated. The extraction is
  // itself an instrument, so it carries its own controls: the function must
  // exist, and the arms it yields must be non-empty and must not include the
  // wildcard.
  const rust = readFileSync(new URL("../src-tauri/src/orchestration/solopane.rs", import.meta.url), "utf8");
  const start = rust.indexOf("fn lead_mcp_args(");
  assert.notEqual(start, -1, "lead_mcp_args must still exist — this pin has no subject otherwise");
  const body = rust.slice(start, rust.indexOf("\n}", start));
  const arms = [...body.matchAll(/^\s*"([a-z]+)" => /gm)].map((m) => m[1]);
  assert.ok(arms.length > 0, "the arm scan found something (positive control)");
  assert.ok(!arms.includes("_"), "the wildcard fallthrough is not an arm — it is the refusal");
  assert.deepEqual([...arms].sort(), [...LEAD_CLIS].sort(), "the launcher offers exactly the CLIs the backend can serve");

  // …and the gap this list exists for is real: codex CAN take an argv MCP seam
  // (it is in SOLO_MCP_CLIS) and still has no lead arm. If that ever changes,
  // the assertion above fails first and this line is the explanation.
  assert.ok(SOLO_MCP_CLIS.includes("codex" as never), "codex has an argv MCP seam");
  assert.equal(isLeadCli("codex"), false, "…and is still not lead-capable");

  // TWO BACKEND STATEMENTS, and this list must agree with BOTH. The arm set
  // above is one; #2819 added the other, a refusal of codex BY NAME inside
  // `lead_prepare` (`registry/solo.rs`, naming #2833 as the follow-up that lifts it). They can drift
  // from each other — a codex arm added without deleting the refusal would be a
  // lead that is refused despite having flags — so the frontend gate is checked
  // against each, and the two are checked against one another here.
  const solo = readFileSync(new URL("../src-tauri/src/orchestration/registry/solo.rs", import.meta.url), "utf8");
  const refusesCodexByName = /if cli == "codex"/.test(solo) && /codex cannot host a lead pane yet/.test(solo);
  assert.equal(
    refusesCodexByName,
    !arms.includes("codex"),
    "the named refusal and the arm set say the same thing about codex"
  );
  assert.equal(refusesCodexByName, !isLeadCli("codex"), "…and the launcher gate says it too");
});

// ---------- #3319 AC3 on the LAYOUT path (rev-final B1) ----------

test("#3319 AC3: planLayoutRestore carries each leaf's OWN watch to its own step", () => {
  // THE HOLE THIS CLOSES. `RestoreOpenStep.watched` is how a watch survives an
  // app restart for every pane that is not docked — main.ts's layout replay
  // reads it and calls `setWatched(true)`. Both expressions that fill it
  // (`entryLeafPane(layout).watched` and `entryLeafPane(node.children[i])
  // .watched`) were pinned by nothing: replacing BOTH with a literal
  // `watched: false` left the whole suite green and `tsc` clean, which is
  // AC3 silently gone for every non-docked pane.
  //
  // The fixture DIVERGES on purpose — watched and unwatched leaves
  // interleaved, in both the entry position and the sibling positions. An
  // all-false tree would pass against `watched: false`, and an all-true one
  // against `watched: true`; only a mixture can tell the expressions from a
  // constant.
  const tree: PersistedLayoutNode = {
    kind: "split",
    dir: "row",
    weight: 1,
    children: [
      // The ENTRY leaf of the whole tree — the first expression's subject.
      leaf(1, { paneKind: "terminal", name: "entry-watched", watched: true }),
      leaf(1, { paneKind: "terminal", name: "sibling-plain", watched: false }),
      // A nested split, so the second expression has to reach the entry leaf of
      // a SUBTREE rather than a direct child.
      {
        kind: "split",
        dir: "column",
        weight: 1,
        children: [
          leaf(1, { paneKind: "terminal", name: "nested-entry-watched", watched: true }),
          leaf(1, { paneKind: "terminal", name: "nested-plain", watched: false }),
        ],
      },
    ],
  };

  const steps = planLayoutRestore(tree);
  // Keyed by the pane each step actually opens, so the assertion does not
  // depend on the order `expand` happens to emit steps in — that order is
  // pinned by its own tests above.
  const byName = new Map(steps.map((s) => [s.action.name, s.watched]));
  assert.deepEqual(
    [...byName.entries()].sort(),
    [
      ["entry-watched", true],
      ["nested-entry-watched", true],
      ["nested-plain", false],
      ["sibling-plain", false],
    ],
    "a step's `watched` must be its own leaf's, not a constant and not a neighbour's",
  );
  // The discriminators, stated separately so a failure says which half broke:
  // a constant `false` fails the first, a constant `true` the second.
  assert.equal(byName.get("entry-watched"), true, "the tree's entry leaf lost its watch");
  assert.equal(byName.get("sibling-plain"), false, "an unwatched sibling gained one");
  assert.equal(byName.get("nested-entry-watched"), true, "a nested subtree's entry leaf lost its watch");
  // Population control (#1209): four steps, one per leaf. A plan that had
  // stopped emitting steps would satisfy the map comparison with an empty map.
  assert.equal(steps.length, 4, `planLayoutRestore emitted ${steps.length} steps, not 4`);
});

test("#3319 AC3: a tree nobody watched carries no watch anywhere", () => {
  // The negative control on the test above: with the same shape and every
  // watch cleared, every step must read false. Without this, an implementation
  // that returned `true` unconditionally would pass every assertion there
  // except the two `false` ones — and those two are exactly what a careless
  // fixture edit would drop.
  const tree: PersistedLayoutNode = {
    kind: "split",
    dir: "row",
    weight: 1,
    children: [
      leaf(1, { paneKind: "terminal", name: "a" }),
      leaf(1, { paneKind: "terminal", name: "b" }),
    ],
  };
  const steps = planLayoutRestore(tree);
  assert.equal(steps.length, 2);
  assert.deepEqual(steps.map((s) => s.watched), [false, false]);
});
// ---------------------------------------------------------------------------
// #3318 F1 — forking a session from a pane.
//
// Two halves, and the second is the one B3 is about: `agentForkCommand` BUILDS
// the fork line, and `forkRecordCommand` DISCHARGES it out of the record so a
// restart never re-forks.
// ---------------------------------------------------------------------------

const PARENT = "11111111-2222-3333-4444-555555555555";
const CHILD = "99999999-8888-7777-6666-555555555555";

test("#3318 F1: a claude fork line is the recorded line plus the fork token, with the child pre-minted", () => {
  const recorded = `claude --session-id ${PARENT} --model opus --permission-mode acceptEdits`;
  const forked = agentForkCommand(recorded, null, PARENT, CHILD);
  assert.ok(forked?.command);
  // The parent is named with --resume (a fork branches OFF it), the child is
  // pre-minted, and the fork token is present exactly once.
  assert.match(forked.command, new RegExp(`--session-id ${CHILD} --resume ${PARENT} --fork-session$`));
  assert.equal(forked.command.match(/--fork-session/g)?.length, 1);
  // Every OTHER flag the human launched with survives — a fork must not be able
  // to change the model or the permission posture. Asserted as survival of the
  // recorded flags, not against a whole literal, so a future flag added to a
  // launch line does not have to be re-typed here to keep this honest.
  assert.match(forked.command, /--model opus/);
  assert.match(forked.command, /--permission-mode acceptEdits/);
  // ...and the recorded session flag is gone rather than doubled: the line must
  // never carry two --session-ids.
  assert.equal(forked.command.match(/--session-id/g)?.length, 1);
});

test("#3318 F1: the argv form forks the same way, and a bare line falls back to claude", () => {
  const forked = agentForkCommand(null, ["claude", "--session-id", PARENT, "--model", "opus"], PARENT, CHILD);
  assert.deepEqual(forked?.argv, [
    "claude",
    "--model",
    "opus",
    "--session-id",
    CHILD,
    "--resume",
    PARENT,
    "--fork-session",
  ]);
  // No recorded line at all — the same claude fallback `agentResumeCommand`'s
  // final arm takes, and for the same reason (every session loomux mints an id
  // for today is claude's).
  const bare = agentForkCommand(null, null, PARENT, CHILD);
  assert.equal(bare?.command, `claude --session-id ${CHILD} --resume ${PARENT} --fork-session`);
});

test("#3318 F1: forking a pane that is ITSELF a fork emits one fork token, not two", () => {
  const alreadyForked = `claude --session-id ${CHILD} --resume ${PARENT} --fork-session`;
  const again = agentForkCommand(alreadyForked, null, CHILD, "aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee");
  assert.ok(again?.command);
  assert.equal(again.command.match(/--fork-session/g)?.length, 1, again.command);
  // ...and it forks the pane it was asked to, not that pane's own parent.
  assert.match(again.command, new RegExp(`--resume ${CHILD} `));
  assert.doesNotMatch(again.command, new RegExp(PARENT));
});

test("#3318 F2: a CLI with no fork is refused, and every CLI with a seam is the control", () => {
  // gemini has no fork at all (copilot's typed /fork joined the controls in #3898).
  for (const line of ["gemini"]) {
    assert.equal(agentForkCommand(line, null, PARENT, CHILD), null, line);
  }
  // The controls: the same call on each forkable CLI is NOT null, so the loop
  // above is measuring the CLI gate rather than a function that refuses all.
  for (const line of [
    `claude --resume ${PARENT}`,
    `opencode --session ${PARENT}`,
    `codex resume ${PARENT}`,
    `pi --session-id ${PARENT}`,
    `copilot --resume=${PARENT}`,
  ]) {
    assert.ok(agentForkCommand(line, null, PARENT, CHILD), line);
  }
});

test("#3318 F2: an opencode fork is its resume line plus exactly --fork after the session", () => {
  const recorded = `opencode --session ${PARENT} --model anthropic/sonnet`;
  const forked = agentForkCommand(recorded, null, PARENT, CHILD);
  assert.equal(forked?.command, `opencode --model anthropic/sonnet --session ${PARENT} --fork`);
  assert.doesNotMatch(forked?.command ?? "", new RegExp(CHILD), "opencode cannot name its child");
  // argv, and a fork of a fork carries ONE --fork, naming the pane forked.
  const again = agentForkCommand(null, ["opencode", "--session", PARENT, "--fork"], CHILD, "x");
  assert.deepEqual(again?.argv, ["opencode", "--session", CHILD, "--fork"]);
});

test("#3318 F2: a codex fork takes the subcommand slot — fork <parent> in place of resume <id>", () => {
  const recorded = `codex -C "/repo" -p orrerix-solo-3 resume ${PARENT}`;
  const forked = agentForkCommand(recorded, null, PARENT, CHILD);
  assert.equal(forked?.command, `codex -C "/repo" -p orrerix-solo-3 fork ${PARENT}`);
  assert.doesNotMatch(forked?.command ?? "", / resume /, "a fork resumes nothing");
  const again = agentForkCommand(null, ["codex", "-C", "/repo", "fork", PARENT], CHILD, "x");
  assert.deepEqual(again?.argv, ["codex", "-C", "/repo", "fork", CHILD]);
});

test("#3318 F2: a pi fork names the child with --session-id and the parent with --fork", () => {
  const recorded = `pi --session-id ${PARENT} --session-dir "/g/pi" --model m`;
  const forked = agentForkCommand(recorded, null, PARENT, CHILD);
  assert.equal(forked?.command, `pi --session-dir "/g/pi" --model m --session-id ${CHILD} --fork ${PARENT}`);
  assert.equal(forked?.command?.match(/--session-id/g)?.length, 1, "one id flag, naming the child");
  // A fork of a fork: the old --fork and its VALUE go, not just the flag.
  const again = agentForkCommand(`pi --session-id ${CHILD} --fork ${PARENT}`, null, CHILD, "aaaa");
  assert.equal(again?.command, `pi --session-id aaaa --fork ${CHILD}`);
});

test("#3318 F2: which forks name their child — pi always, claude per L1, codex and opencode never", () => {
  assert.equal(forkPremintsChild("pi"), true);
  assert.equal(forkPremintsChild("claude"), FORK_PREMINTS_CHILD_ID);
  assert.equal(forkPremintsChild(null), FORK_PREMINTS_CHILD_ID, "no program falls back to claude");
  assert.equal(forkPremintsChild("codex"), false);
  assert.equal(forkPremintsChild("opencode"), false);
  assert.equal(forkPremintsChild("copilot"), false, "copilot names its own child (#3898)");
});

test("#3318 F2: the one-shot discharge speaks each CLI's own resume grammar", () => {
  // The record after the child's id is known is that CLI's plain resume of the
  // CHILD, and the fork token (with its value, on pi) is gone.
  const cases: Array<[string, string, RegExp]> = [
    [`opencode --session ${PARENT} --fork`, `opencode --session ${CHILD}`, /--fork/],
    [`codex -C "/r" fork ${PARENT}`, `codex -C "/r" resume ${CHILD}`, / fork /],
    [`pi --session-id ${CHILD} --fork ${PARENT}`, `pi --session-id ${CHILD}`, /--fork/],
  ];
  for (const [live, want, gone] of cases) {
    const rec = forkRecordCommand(live, null, CHILD, PARENT);
    assert.equal(rec.command, want, live);
    assert.doesNotMatch(rec.command ?? "", gone, live);
    assert.equal(hasForkSession(rec.command, rec.argv), false, `${live}: discharged`);
    assert.deepEqual(forkRecordCommand(rec.command, rec.argv, CHILD, PARENT), rec, `${live}: idempotent`);
  }
  // With NO learned id (codex/opencode before the reconciler finds it): a
  // fresh line — never the parent's session, which two panes would share.
  const fresh = forkRecordCommand(`codex -C "/r" fork ${PARENT}`, null, null, PARENT);
  assert.equal(fresh.command, `codex -C "/r"`);
});

test("#3318 F2: hasForkSession reads every CLI's fork token, gated on the program", () => {
  assert.equal(hasForkSession(`opencode --session ${PARENT} --fork`, null), true);
  assert.equal(hasForkSession(`codex fork ${PARENT}`, null), true);
  assert.equal(hasForkSession(`pi --fork ${PARENT}`, null), true);
  assert.equal(hasForkSession(null, ["pi", `--fork=${PARENT}`]), true, "the = form of a valued flag");
  // Gated: `--fork` and a bare `fork` are not a fork on a line this module has
  // not identified as that CLI's.
  assert.equal(hasForkSession(`claude --fork`, null), false);
  assert.equal(hasForkSession(`somecli fork now`, null), false);
  // …and the controls: the same lines without the token are not forks.
  assert.equal(hasForkSession(`opencode --session ${PARENT}`, null), false);
  assert.equal(hasForkSession(`codex resume ${PARENT}`, null), false);
});

test("agy: sessionIdFromCommand reads --conversation on an agy line, and on no other CLI's (#3919 S1)", () => {
  assert.equal(sessionIdFromCommand("agy --conversation conv-1", null), "conv-1");
  assert.equal(sessionIdFromCommand(null, ["agy", "--conversation", "conv-1"]), "conv-1");
  // Control: --conversation is not a session flag on a claude line.
  assert.equal(sessionIdFromCommand("claude --conversation conv-1", null), null);
});

test("agy: resume rewrites an agy line with --conversation, never claude's --resume (#3919 S1)", () => {
  assert.deepEqual(agentResumeCommand("agy", null, "conv-2"), { command: "agy --conversation conv-2" });
  // A recorded --conversation is replaced, not doubled.
  assert.deepEqual(agentResumeCommand("agy --conversation old", null, "conv-2"), {
    command: "agy --conversation conv-2",
  });
  assert.deepEqual(agentResumeCommand(null, ["agy", "--conversation", "old"], "conv-2"), {
    argv: ["agy", "--conversation", "conv-2"],
  });
});

test("agy: fresh drops the recorded --conversation and appends no id flag (#3919 S1)", () => {
  // agy cannot pre-assign a conversation id, so a fresh line carries none.
  assert.deepEqual(agentFreshCommand("agy --conversation old", null, "conv-3"), { command: "agy" });
  assert.deepEqual(agentFreshCommand("agy", null, "conv-3"), { command: "agy" });
  assert.deepEqual(agentFreshCommand(null, ["agy", "--conversation", "old"], "conv-3"), { argv: ["agy"] });
});

test("agy: the restore grammar names agy as its own program (#3919 S1)", () => {
  assert.equal(sessionCliFromCommand("agy --conversation conv-1"), "agy");
});

test("agy: a typed /fork is Solo only, and its bare command is /fork (#3919 S3)", () => {
  assert.equal(canForkCli("agy"), true);
  assert.equal(forkTypedCommand("agy"), "/fork");
  assert.equal(canForkDelegateCli("agy"), false);
});

test("#3318 F2: the frontend's fork table agrees with the engine's CliCaps rows, row by row", () => {
  // The Solo gesture builds its line HERE, so its spellings are a mirror of
  // `CliCaps.fork`. Read off the Rust source rather than restated, so a row
  // moving on one side alone reddens rather than shipping a flag the other
  // side never blessed.
  const rust = readFileSync(new URL("../crates/loomux-engine/src/model.rs", import.meta.url), "utf8");
  const rows = [
    ...rust.matchAll(
      /cli: "([a-z]+)",[\s\S]*?fork: ForkSeam::(Flag \{\s*flag: "([^"]+)"|Subcommand\("([^"]+)"\)|ParentFlag\("([^"]+)"\)|Slash(?:Bare)?\("([^"]+)"\)|None\()/g
    ),
  ];
  const seen = new Map<string, string | null>();
  const typed = new Map<string, string>();
  for (const r of rows) {
    seen.set(r[1], r[3] ?? r[4] ?? r[5] ?? r[6] ?? null);
    if (r[6]) typed.set(r[1], r[6]);
  }
  // Population control: every CLI the engine has a row for was parsed.
  assert.deepEqual([...seen.keys()].sort(), ["agy", "claude", "codex", "copilot", "gemini", "opencode", "pi"]);
  for (const [cli, token] of seen) {
    assert.equal(canForkCli(cli), token !== null, `${cli}: forkable on both sides or neither`);
    // #3898: a typed fork's token is TYPED, never on the line — so the
    // frontend must name the same command, and keep it off the line.
    assert.equal(forkTypedCommand(cli), typed.get(cli) ?? null, `${cli}: typed on both sides or neither`);
    if (typed.has(cli)) {
      const line = agentForkCommand(`${cli} x`, null, PARENT, CHILD)?.command ?? "";
      assert.ok(!line.includes(typed.get(cli)!), `${cli}: the typed command is not on the line: ${line}`);
      continue;
    }
    if (token === null) continue;
    const line = agentForkCommand(`${cli} x`, null, PARENT, CHILD)?.command ?? "";
    assert.ok(line.split(/\s+/).includes(token), `${cli}: the frontend emits the engine's token ${token}: ${line}`);
  }
});

test("#3318 F1: a_fork_line_never_persists_its_fork_flag — the record is a plain --resume into the CHILD", () => {
  // The ONE-SHOT rule, and the argued carve-out of session-id-learning.md B3.
  // The pane is running the fork line; what gets WRITTEN is the child's own
  // resume line, so the next restart resumes the child rather than re-forking
  // the parent into a third session.
  const live = `claude --session-id ${CHILD} --resume ${PARENT} --model opus --fork-session`;
  const rec = forkRecordCommand(live, null, CHILD, PARENT);
  assert.ok(rec.command);
  assert.equal(hasForkSession(rec.command, rec.argv), false, rec.command);
  assert.match(rec.command, new RegExp(`--resume ${CHILD}$`));
  assert.doesNotMatch(rec.command, new RegExp(PARENT), "the parent is not resumed from the child's pane");
  assert.match(rec.command, /--model opus/, "the rest of the line survives");
  // Idempotent: capturing the already-discharged record again changes nothing,
  // which is what makes this safe to run on EVERY capture.
  assert.deepEqual(forkRecordCommand(rec.command, rec.argv, CHILD, PARENT), rec);
});

test("#3318 F1: B3 still governs a HUMAN's own --fork-session line — it comes back byte-identical", () => {
  // The carve-out is narrowed to a line loomux BUILT, and `forkOf` is the whole
  // gate. A human who typed `--fork-session` themselves still owns their line:
  // B3 chose exclusion over rewriting precisely so loomux never overrides that
  // intent, and this is the assertion that keeps the new rule from reopening it.
  const human = `claude --resume ${PARENT} --fork-session`;
  const rec = forkRecordCommand(human, ["claude", "--resume", PARENT, "--fork-session"], null, null);
  assert.equal(rec.command, human);
  assert.deepEqual(rec.argv, ["claude", "--resume", PARENT, "--fork-session"]);
  assert.equal(hasForkSession(rec.command, rec.argv), true, "the human's flag is untouched");
});

test("#3318 F1: a fork with no learned child id records neither the fork flag nor the parent's resume", () => {
  // The LEARNED arm (FORK_PREMINTS_CHILD_ID === false), where nothing has
  // learned the child's id yet. Keeping `--resume <parent>` would be worse than
  // dropping it: two panes resumed into one session is the interleaved
  // transcript claude's own docs describe, not a degraded restore.
  const live = `claude --resume ${PARENT} --model opus --fork-session`;
  const rec = forkRecordCommand(live, null, null, PARENT);
  assert.equal(hasForkSession(rec.command, rec.argv), false, String(rec.command));
  assert.doesNotMatch(String(rec.command), new RegExp(PARENT));
  assert.match(String(rec.command), /--model opus/);
});

test("#3318 F1: a pane that is not a fork is captured byte-identically, both representations", () => {
  // The back-compat half, and the reason this runs on every capture safely: a
  // `forkOf` of null returns its inputs unchanged — including a line that
  // happens to carry the flag, which is the previous test's case.
  const cmd = `claude --session-id ${PARENT} --model opus`;
  const argv = ["claude", "--session-id", PARENT];
  assert.deepEqual(forkRecordCommand(cmd, argv, PARENT, null), { command: cmd, argv });
  // ...and a fork-marked pane whose line carries no fork flag is also untouched
  // (a fork already discharged on an earlier capture, restored and re-captured).
  assert.deepEqual(forkRecordCommand(cmd, argv, PARENT, "some-parent"), { command: cmd, argv });
});

test("#3318 F1: the pre-mint answer is the SAME bit on both sides of the transport seam", () => {
  // Live check L1 is one fact about claude, and it is written down twice: the
  // engine's `CLAUDE_FORK_PREMINTS_CHILD_ID` (the authority, with the argument)
  // and this module's mirror, because the F1 gesture builds its line in the
  // frontend and never goes through `build_agent_command_ex`. When the human
  // runs L1 and flips one, this reddens rather than letting the two disagree.
  const rust = readFileSync(new URL("../crates/loomux-engine/src/model.rs", import.meta.url), "utf8");
  const m = /pub const CLAUDE_FORK_PREMINTS_CHILD_ID: bool = (true|false);/.exec(rust);
  assert.ok(m, "the engine constant must exist under exactly this name");
  assert.equal(FORK_PREMINTS_CHILD_ID, m[1] === "true");
});

test("#3318 F1: a fork pane is named after its source, and a chain does not nest the suffix", () => {
  assert.equal(forkPaneName("claude"), "claude (fork)");
  assert.equal(forkPaneName("  claude  "), "claude (fork)");
  assert.equal(forkPaneName("claude (fork)"), "claude (fork 2)");
  assert.equal(forkPaneName("claude (fork 2)"), "claude (fork 3)");
  // A name that merely CONTAINS the word is not a suffix.
  assert.equal(forkPaneName("fork tooling"), "fork tooling (fork)");
});

test("#3318 F1: BOTH id arms are executable, so the flip L1 may force is not untested code", () => {
  // `FORK_PREMINTS_CHILD_ID` is a module constant and cannot be flipped at
  // runtime, so the arm it does not select had no coverage at all (review
  // round 1, rev-final N2) — which is exactly the line the human would be
  // running for the first time if L1 came back false. `forkIdFlags` takes the
  // bit as a parameter so both arms are reachable here.
  const premint = forkIdFlags(PARENT, CHILD, true);
  assert.equal(premint.command, `--session-id ${CHILD} --resume ${PARENT}`);
  assert.deepEqual(premint.argv, ["--session-id", CHILD, "--resume", PARENT]);

  const learned = forkIdFlags(PARENT, CHILD, false);
  assert.equal(learned.command, `--resume ${PARENT}`);
  assert.deepEqual(learned.argv, ["--resume", PARENT]);
  // The learned arm names the parent and pre-mints NOTHING — the child's id
  // is claude's to choose.
  assert.doesNotMatch(learned.command, /--session-id/);
  assert.ok(!learned.argv.includes(CHILD));

  // Both arms agree on the half the constant does not get to change: the
  // PARENT is what --resume names.
  for (const arm of [premint, learned]) {
    assert.match(arm.command, new RegExp(`--resume ${PARENT}`));
  }

  // ...and the default really is the shipped constant, so production takes
  // whichever arm the constant names rather than a hardcoded one.
  assert.deepEqual(forkIdFlags(PARENT, CHILD), forkIdFlags(PARENT, CHILD, FORK_PREMINTS_CHILD_ID));
});
