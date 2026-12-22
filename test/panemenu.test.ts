// Pure pane-connect-menu model (#271, plus the W3 addendum's standalone-pane +
// directional model) — panemenu.ts. Pins the menu SHAPE across every pane/pending-arm
// state: free, connected, planner, solo, delivery-only, non-capable, the armed source
// itself, a fresh two-party directional completion, and a join onto an already-driven
// channel.
//
// The fork item, the watch item, the terminal-mode reset and "Back to launcher"
// are independent gestures on the same menu, which is why their tests assert on
// each item alone rather than on `kinds()` of the whole menu.
import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { SOLO_MCP_CLIS } from "../src/panerestore.ts";
import { isPaneOnlyCli } from "../src/agents.ts";
import {
  buildPaneMenu,
  forkClickRefusal,
  RESET_TERMINAL_MODES_LABEL,
  BACK_TO_LAUNCHER_LABEL,
  backToLauncherItem,
  type PaneConnectState,
  type PaneMenuItem,
  type PendingConnect,
} from "../src/panemenu.ts";

const free = (overrides: Partial<PaneConnectState> = {}): PaneConnectState => ({
  group: "g1",
  agentId: "w-1",
  name: "w-1",
  channelId: null,
  canSend: true,
  senderId: null,
  senderName: null,
  // The fork fixtures below read these.
  agentCli: "claude",
  sessionId: "11111111-2222-3333-4444-555555555555",
  workdir: "/repo/poc",
  // #3319: unwatched by default, which is the state every pane is born into.
  // Spelled out rather than left to fall through as `undefined`: this file is
  // not in tsconfig's `include`, so nothing would have told us it was missing.
  watched: false,
  // #3894: a terminal pane, which is what every pane here is unless a test
  // says it is a content pane.
  terminal: true,
  // #3318 F1: the recorded launch line the FORK item rewrites. A real line,
  // not a stub: the fork fixtures below assert the child keeps the flags on it.
  command: "claude --session-id 11111111-2222-3333-4444-555555555555 --model opus",
  argv: null,
  ...overrides,
});

const pendingFrom = (overrides: Partial<PendingConnect> = {}): PendingConnect => ({
  group: "g0",
  agentId: "orch-1",
  name: "orch-1",
  canSend: true,
  senderId: null,
  senderName: null,
  channelId: null,
  ...overrides,
});

/** The CONNECT items alone — the gesture this file's first block is about.
 *
 *  `toggle-watch` (#3319) is dropped here because it is an independent gesture on
 *  the same menu, offered on every pane unconditionally, so folding it into
 *  every connect expectation would say "and a watch item" eleven times and
 *  pin it nowhere. It has its own block at the bottom of this file, where it
 *  can be asserted as the thing it is.
 *
 *  The `fork` row is dropped for the same reason: it is offered on every
 *  agent pane with a session — which is what most of this file's fixtures are —
 *  so it would otherwise say "and a fork row" in every connect expectation.
 *  Its own block pins it.
 *
 *  #3894's `reset-terminal-modes` is dropped for the watch's reason: it is
 *  on every terminal pane, and its own block at the bottom pins it. So is
 *  "Back to launcher", matched by LABEL. */
const kinds = (items: ReturnType<typeof buildPaneMenu>) =>
  items
    .filter((i) => !i.separator && i.action?.kind !== "toggle-watch" && i.action?.kind !== "fork" && i.action?.kind !== "reset-terminal-modes" && i.label !== BACK_TO_LAUNCHER_LABEL)
    .map((i) => i.action?.kind);

/** Everything the menu offers, watch item included — for the assertions that
 *  are about the menu as a whole rather than about connecting. */
const allKinds = (items: ReturnType<typeof buildPaneMenu>) =>
  items.filter((i) => !i.separator).map((i) => i.action?.kind);

/** The connect-gesture items, for the "offers a single disabled item" shape
 *  assertions — which are about what CONNECTING offers on an ineligible pane,
 *  not about the menu's length. */
const connectItemsOf = (items: ReturnType<typeof buildPaneMenu>): PaneMenuItem[] =>
  items.filter(
    (i) => !i.separator && i.action?.kind !== "toggle-watch" && i.action?.kind !== "fork" && i.action?.kind !== "reset-terminal-modes" && i.label !== BACK_TO_LAUNCHER_LABEL
  );

test("a free, MCP-capable pane with no pending arm offers only Connect (arm)", () => {
  const items = buildPaneMenu(free(), null);
  assert.deepEqual(kinds(items), ["connect-arm"]);
});

test("a pane with no agent (shell/content) offers a single disabled item, never a live action", () => {
  // `agentCli: null` is what makes this a SHELL pane rather than an agent pane
  // whose adopt-on-connect failed (which keeps its fork item).
  // Asserted on the CONNECT items, not on `items.length` (#3319): the menu now
  // also carries an unconditional watch item, and the property this test is
  // about — an ineligible pane is offered no LIVE connect action, only a
  // disabled one saying why — is unchanged by that. Relocating it onto a
  // witness that still distinguishes, rather than relaxing it to fit.
  const items = buildPaneMenu(free({ group: null, agentId: null, agentCli: null }), null);
  const connect = connectItemsOf(items);
  assert.equal(connect.length, 1);
  assert.equal(connect[0].disabled, true);
  assert.ok(connect[0].reason && connect[0].reason.length > 0);
  assert.equal(connect[0].action, undefined);
});

test("a standalone solo pane with a channel identity is capable — it offers Connect like any other agent pane", () => {
  const solo = free({ group: "__solo__", agentId: "solo-3", canSend: true });
  const items = buildPaneMenu(solo, null);
  // Connect, and #3318 F1's fork — a solo claude pane with a known session is
  // the shape both gestures apply to, so this is the one place they appear
  // together. (#3319's watch is on every pane, so `kinds` filters it out rather
  // than repeating it in every assertion in this file.)
  assert.deepEqual(kinds(items), ["connect-arm"]);
  assert.ok(forkOf(items), "the fork item is offered beside Connect");
});

test("right-clicking the ARMED pane again offers Cancel, not a second arm (self-click cancels)", () => {
  const pane = free();
  const pending: PendingConnect = pendingFrom({ group: pane.group!, agentId: pane.agentId!, name: pane.name });
  const items = buildPaneMenu(pane, pending);
  assert.deepEqual(kinds(items), ["connect-cancel"]);
});

test("a fresh two-party connect (neither side has a channel yet) offers BOTH directional items", () => {
  const pending = pendingFrom();
  const items = buildPaneMenu(free(), pending);
  assert.deepEqual(kinds(items), ["connect-complete", "connect-complete"]);
  const [a, b] = items.map((i) => i.action);
  if (a?.kind === "connect-complete" && b?.kind === "connect-complete") {
    // One item names the ARMED pane as sender, the other names THIS pane —
    // both directions offered, the human picks which arrow is correct.
    assert.deepEqual([a.senderAgent, b.senderAgent].sort(), ["orch-1", "w-1"]);
    assert.deepEqual(a.from, pending);
    assert.deepEqual(a.to, { group: "g1", agentId: "w-1", name: "w-1", canSend: true, senderId: null, senderName: null, channelId: null });
  }
  assert.ok(connectItemsOf(items).every((i) => !i.disabled), "both sides can send — neither item should be disabled");
});

test("a delivery-only side of a fresh connect is disabled as sender, with a reason, but still offered as the OTHER direction", () => {
  const pending = pendingFrom({ canSend: false }); // the armed pane has no token
  const items = buildPaneMenu(free(), pending);
  // Two CONNECT items (#3319: the menu also carries the unconditional watch
  // item and its separator, which this test is not about).
  assert.equal(connectItemsOf(items).length, 2);
  const asPendingSender = items.find((i) => i.action?.kind === "connect-complete" && i.action.senderAgent === "orch-1");
  const asThisSender = items.find((i) => i.action?.kind === "connect-complete" && i.action.senderAgent === "w-1");
  assert.equal(asPendingSender?.disabled, true, "the delivery-only pane can't be designated sender");
  assert.ok(asPendingSender?.reason && /receive-only|token/i.test(asPendingSender.reason));
  assert.equal(asThisSender?.disabled, undefined, "the OTHER pane (has a token) is still offered as sender");
});

test("completing onto a RECEIVER of an already-driven channel offers ONLY ONE completion item — join-as-receiver, driven by the channel's actual sender (PR #289 review round 2, B1)", () => {
  // The completion TARGET here is itself a plain RECEIVER of its own channel
  // (senderId "w-9" !== its own agentId "w-1") — the exact shape the review
  // reproduced as broken: completing the gesture on a receiver, not the
  // sender. `senderAgent` in the resulting action is "w-9" (the channel's
  // real sender, a THIRD party neither pending's "orch-1" nor target's own
  // "w-1") — this is not a leftover implementation detail, it's the fix:
  // `connect_agents` now treats a join's `sender_agent` as a CONFIRMATION of
  // the existing sender, never a requirement that it be one of the two
  // panes this call names. Verified end-to-end against the real backend by
  // `join_completing_on_a_receiver_pane_succeeds_and_keeps_the_existing_sender`
  // (tests/orchestration/) — before the fix that integration test failed
  // with exactly the error this menu action used to trigger
  // ("sender_agent must be one of the two connected panes").
  //
  // The target also legitimately offers Disconnect + "Make this pane the
  // sender" — independent of the join/complete state above. The join rule
  // only constrains the COMPLETION item: exactly one, not two directional
  // choices, since the channel's sender is already fixed.
  const pending = pendingFrom(); // a free armed pane
  const target = free({ channelId: "chan-1", senderId: "w-9", senderName: "w-9" });
  const items = buildPaneMenu(target, pending);
  const completions = items.filter((i) => i.action?.kind === "connect-complete");
  assert.equal(completions.length, 1, "a join onto an already-driven channel offers only one completion item");
  assert.match(completions[0].label, /driven by w-9/);
  if (completions[0].action?.kind === "connect-complete") assert.equal(completions[0].action.senderAgent, "w-9");
});

test("completing directly onto the SENDER of an already-driven channel also offers exactly one join item, naming that same sender", () => {
  // The symmetric, already-working case: here the completion target IS the
  // channel's sender (senderId === its own agentId), so senderAgent in the
  // resulting action equals target's own id — a degenerate case of the same
  // rule the test above pins for a receiver target.
  const pending = pendingFrom();
  const target = free({ channelId: "chan-1", senderId: "w-1", senderName: "w-1" }); // target IS the sender
  const items = buildPaneMenu(target, pending);
  const completions = items.filter((i) => i.action?.kind === "connect-complete");
  assert.equal(completions.length, 1);
  assert.match(completions[0].label, /driven by w-1/);
  if (completions[0].action?.kind === "connect-complete") assert.equal(completions[0].action.senderAgent, "w-1");
});

test("an ALREADY-CONNECTED pane (with a resolved sender) is still a valid completion target — how a third pane joins (multi-party)", () => {
  const pending = pendingFrom({ group: "g0", agentId: "w-9", name: "w-9" });
  const items = buildPaneMenu(free({ channelId: "chan-1", senderId: "w-1", senderName: "w-1" }), pending);
  assert.deepEqual(kinds(items), ["connect-complete", "disconnect"]);
});

test("a connected pane with no pending arm and no resolved sender offers only Disconnect — arming never starts from a connected pane", () => {
  const items = buildPaneMenu(free({ channelId: "chan-1" }), null);
  assert.deepEqual(kinds(items), ["disconnect"]);
});

test("disconnect carries the pane's own identity, not the peer's", () => {
  const pane = free({ channelId: "chan-1", agentId: "rev-2", name: "rev-2", senderId: "w-1", senderName: "w-1" });
  const items = buildPaneMenu(pane, null);
  const action = items[0].action;
  assert.equal(action?.kind, "disconnect");
  if (action?.kind === "disconnect") {
    assert.equal(action.pane.group, "g1");
    assert.equal(action.pane.agentId, "rev-2");
    assert.equal(action.pane.name, "rev-2");
  }
});

test("a token-holding RECEIVER of a live channel also gets 'Make this pane the sender'", () => {
  const pane = free({ channelId: "chan-1", agentId: "rev-2", name: "rev-2", canSend: true, senderId: "w-1", senderName: "w-1" });
  const items = buildPaneMenu(pane, null);
  assert.deepEqual(kinds(items), ["disconnect", "set-sender"]);
});

test("the current SENDER never gets 'Make this pane the sender' offered on itself", () => {
  const pane = free({ channelId: "chan-1", agentId: "w-1", name: "w-1", canSend: true, senderId: "w-1", senderName: "w-1" });
  const items = buildPaneMenu(pane, null);
  assert.deepEqual(kinds(items), ["disconnect"]);
});

test("a delivery-only RECEIVER never gets 'Make this pane the sender' — it has no token", () => {
  const pane = free({ channelId: "chan-1", agentId: "rev-2", name: "rev-2", canSend: false, senderId: "w-1", senderName: "w-1" });
  const items = buildPaneMenu(pane, null);
  assert.deepEqual(kinds(items), ["disconnect"]);
});

// ---------- the standalone pane fixture ----------

/** A standalone claude agent pane that has been adopted as a solo agent — the
 *  common shape at menu-build time, since `adoptIfEligible` runs before every
 *  right-click. */
const soloPane = (overrides: Partial<PaneConnectState> = {}): PaneConnectState =>
  free({ group: "__solo__", agentId: "solo-3", name: "poc", ...overrides });

/** #3318 F1's item, found the same way — by LABEL, so a DISABLED row (which
 *  carries no action to match on) is found too. That is the whole reason both
 *  helpers key on the label: the disabled rows are half of what these fixtures
 *  are about. */
const forkOf = (items: PaneMenuItem[]): PaneMenuItem | undefined =>
  items.find((i) => /^Fork session/.test(i.label));


// ---------- #3319: the watch item, a third independent gesture ----------

test("#3319: every pane offers the watch item, including the ones connect refuses", () => {
  // THE POINT OF COMPOSING IT IN `buildPaneMenu` RATHER THAN IN
  // `connectItems`. Those branches short-circuit on a pane with no channel
  // identity and on a planner, returning a single disabled row — and a human
  // who right-clicks a plain shell to mark it would otherwise find a menu with
  // nothing in it they can use. The three panes below are exactly the ones
  // that short-circuit, plus one that does not.
  const cases: [string, PaneConnectState][] = [
    ["a worker", free()],
    ["a shell", free({ group: null, agentId: null, agentCli: null })],
    ["a connected pane", free({ channelId: "c1", senderId: "orch-1", senderName: "orch-1" })],
  ];
  for (const [what, pane] of cases) {
    const items = buildPaneMenu(pane, null);
    const watch = items.find((i) => i.action?.kind === "toggle-watch");
    assert.ok(watch, `${what} offers no watch item`);
    assert.equal(watch.disabled, undefined, `${what}'s watch item is disabled — no pane is unwatchable`);
  }
});

test("#3319: the watch item's verb follows the pane's current state", () => {
  const off = buildPaneMenu(free({ watched: false }), null).find((i) => i.action?.kind === "toggle-watch");
  const on = buildPaneMenu(free({ watched: true }), null).find((i) => i.action?.kind === "toggle-watch");
  assert.match(off?.label ?? "", /^Watch/);
  assert.match(on?.label ?? "", /^Stop watching/);
  // The discriminator: a label built from the state rather than from the
  // action would read the same on both, and both menus would still "have a
  // watch item".
  assert.notEqual(off?.label, on?.label);
});

test("#3319: the watch item is last, behind its own separator", () => {
  // Position is the claim `buildPaneMenu`'s comment makes — the item that
  // changes nothing outside this window sits below the two that do — and a
  // separator is what keeps it from reading as a third connect option.
  const items = buildPaneMenu(soloPane(), null);
  assert.equal(items[items.length - 1].action?.kind, "toggle-watch");
  assert.equal(items[items.length - 2].separator, true);
  // And it does not displace what was there: fork is still offered on the
  // same menu.
  assert.ok(forkOf(items));
});

test("#3319: a watch toggle names no pane — it is always the menu's own", () => {
  // The action carries no pane reference, unlike every connect action here.
  // Pinned because the alternative (a `pane` field the dispatcher could
  // disagree with) is the shape a reader would expect from its siblings.
  const watch = buildPaneMenu(free(), null).find((i) => i.action?.kind === "toggle-watch");
  assert.deepEqual(watch?.action, { kind: "toggle-watch" });
});

// ---------------------------------------------------------------------------
// #3318 F1 — the Fork item: an independent gesture on this menu, with
// a null-vs-disabled rule and its own eligibility matrix.
// ---------------------------------------------------------------------------

const forkLine = "claude --session-id 11111111-2222-3333-4444-555555555555 --model opus";

test("#3318 F1: a solo claude pane with a session, a workdir and a line offers Fork, carrying all of them", () => {
  const fork = forkOf(buildPaneMenu(soloPane(), null));
  assert.ok(fork, "a solo claude pane is exactly what the gesture is for");
  assert.equal(fork.disabled, undefined);
  assert.deepEqual(fork.action, {
    kind: "fork",
    sessionId: "11111111-2222-3333-4444-555555555555",
    cli: "claude",
    workdir: "/repo/poc",
    command: forkLine,
    argv: null,
    sourceName: soloPane().name,
  });
});

test("#3318 F2: a solo codex, pi, opencode or copilot pane offers Fork too — the menu is widened to every CLI with a seam", () => {
  for (const [cli, command] of [
    ["codex", "codex -C /repo/poc resume 11111111-2222-3333-4444-555555555555"],
    ["pi", "pi --session-id 11111111-2222-3333-4444-555555555555"],
    ["opencode", "opencode --session 11111111-2222-3333-4444-555555555555"],
    // #3898: a typed /fork, Solo only.
    ["copilot", "copilot --resume=11111111-2222-3333-4444-555555555555"],
  ] as const) {
    const fork = forkOf(buildPaneMenu(soloPane({ agentCli: cli, command }), null));
    assert.ok(fork, `${cli}: offered`);
    assert.equal(fork.disabled, undefined, `${cli}: enabled`);
    assert.equal(fork.action?.kind, "fork", cli);
  }
  // The negative control: gemini has no fork at all, and says so.
  for (const cli of ["gemini"]) {
    const fork = forkOf(buildPaneMenu(soloPane({ agentCli: cli }), null));
    assert.equal(fork?.disabled, true, cli);
  }
});

test("#3318 F1: each ineligibility is a DISABLED row naming its own reason, never a silent omission", () => {
  // The human is looking for the item on an agent pane, so silence would read
  // as a missing feature. Each reason is distinct, and asserted as distinct:
  // a single shared string would pass a per-case test while telling the human
  // the wrong thing three times out of four.
  const cases: Array<[string, Partial<PaneConnectState>, RegExp]> = [
    ["a CLI with no fork", { agentCli: "gemini" }, /no fork orrerix can run/i],
    ["no session yet", { sessionId: null }, /prompt/i],
    ["no working directory", { workdir: null }, /working directory/i],
    ["no recorded launch line", { command: null, argv: null }, /launch line/i],
  ];
  const reasons = new Set<string>();
  for (const [what, over, re] of cases) {
    const fork = forkOf(buildPaneMenu(soloPane(over), null));
    assert.ok(fork, `${what}: the row is still offered`);
    assert.equal(fork.disabled, true, what);
    assert.equal(fork.action, undefined, `${what}: a disabled row fires nothing`);
    assert.match(fork.reason ?? "", re, what);
    reasons.add(fork.reason ?? "");
  }
  assert.equal(reasons.size, cases.length, "each refusal says its own thing");
});

test("#3331: the click re-reads the pane — a session or CLI that moved since the menu opened refuses the fork", () => {
  const action = { sessionId: "11111111-2222-3333-4444-555555555555", cli: "claude" };
  // The control first: nothing moved, nothing refused.
  assert.equal(forkClickRefusal(action, { sessionId: action.sessionId, agentCli: "claude" }), null);
  // Restarted into another session between the right-click and the click.
  assert.match(
    forkClickRefusal(action, { sessionId: "99999999-8888-7777-6666-555555555555", agentCli: "claude" }) ?? "",
    /session changed/
  );
  // …or into no known session yet.
  assert.match(forkClickRefusal(action, { sessionId: null, agentCli: "claude" }) ?? "", /session changed/);
  // A different CLI is a different fork grammar altogether.
  assert.match(forkClickRefusal(action, { sessionId: action.sessionId, agentCli: "codex" }) ?? "", /different CLI/);
});

test("#3318 F1: the fork item survives every connect short-circuit the menu has", () => {
  // Ordering the fork
  // decision after a connect branch is exactly how the row goes missing on the
  // panes it exists for. A solo pane whose adopt-on-connect FAILED has no
  // group and no agent id, so its connect half is the NOT_CAPABLE row — and it
  // is still a perfectly forkable session.
  const unadopted = soloPane({ group: null, agentId: null });
  assert.ok(forkOf(buildPaneMenu(unadopted, null)), "un-adopted, still forkable");
  // ...and mid-connect-gesture, where the menu is showing completion items.
  const pending = pendingFrom();
  assert.ok(forkOf(buildPaneMenu(soloPane(), pending)), "armed elsewhere, still forkable");
});

// ---------------------------------------------------------------------------
// #3894 — "Reset terminal modes": turns off the mouse reporting a program left
// on. Offered on every TERMINAL pane, composed outside the connect branches.

const resetOf = (items: PaneMenuItem[]) => items.find((i) => i.action?.kind === "reset-terminal-modes");

test("#3894: every terminal pane offers Reset terminal modes, including the ones connect refuses", () => {
  // A plain shell is THE pane the issue is about (ssh from PowerShell), and it
  // is exactly the pane every connect branch short-circuits on — so this is
  // the case a reset composed inside `connectItems` would lose.
  const cases: [string, PaneConnectState][] = [
    ["a shell", free({ group: null, agentId: null, agentCli: null })],
    ["a worker", free()],
    ["a solo pane", soloPane()],
    ["a connected pane", free({ channelId: "c1", senderId: "orch-1", senderName: "orch-1" })],
  ];
  for (const [what, pane] of cases) {
    const reset = resetOf(buildPaneMenu(pane, null));
    assert.ok(reset, `${what} offers no Reset terminal modes item`);
    assert.equal(reset.label, RESET_TERMINAL_MODES_LABEL);
    assert.equal(reset.disabled, undefined, `${what}'s reset is disabled`);
    assert.deepEqual(reset.action, { kind: "reset-terminal-modes" });
  }
});

test("#3894: a content pane (no terminal on screen) is not offered the reset", () => {
  const items = buildPaneMenu(free({ group: null, agentId: null, agentCli: null, terminal: false }), null);
  assert.equal(resetOf(items), undefined);
  // Control: the same pane as a terminal IS offered it, so the absence above is
  // the `terminal` flag's doing and not a menu that never offers the item.
  assert.ok(resetOf(buildPaneMenu(free({ group: null, agentId: null, agentCli: null }), null)));
  // And the content pane's menu is otherwise intact — still the watch item last.
  assert.equal(items[items.length - 1].action?.kind, "toggle-watch");
});

test("#3894: the reset sits in its own section directly above the watch item", () => {
  const items = buildPaneMenu(soloPane(), null);
  const i = items.findIndex((x) => x.action?.kind === "reset-terminal-modes");
  assert.ok(i > 0);
  assert.equal(items[i - 1].separator, true, "no separator above the reset — it would read as a connect option");
  assert.equal(items[i + 1].separator, true);
  assert.equal(items[i + 2].action?.kind, "toggle-watch");
  assert.equal(i + 2, items.length - 1);
});

// ---------- #3939: agy is an agent pane only ----------
//
// An agy pane cannot join a channel, as sender or receiver, and it is never
// connected. Its Solo fork and its watch item stay. The row-by-row pin reads the
// engine's capability table, so a CLI the frontend does not mirror fails here.

/** The Connect rows alone: the menu also carries the fork row, which are not this gesture. */
const connectOnly = (items: PaneMenuItem[]): PaneMenuItem[] => items.filter((i) => /^Connect/.test(i.label));

const agySolo = (overrides: Partial<PaneConnectState> = {}): PaneConnectState =>
  soloPane({ agentCli: "agy", command: "agy", ...overrides });

/** The engine's capability rows, read from `CLI_CAPS` in model.rs: the CLI and
 *  whether its row sets `pane_only`. Same extraction as the quick-run pin. */
function engineRows(): Array<readonly [string, boolean]> {
  const rust = readFileSync(new URL("../crates/loomux-engine/src/model.rs", import.meta.url), "utf8");
  const table = rust.slice(rust.indexOf("pub const CLI_CAPS: &[CliCaps] = &["));
  return [...table.slice(0, table.indexOf("\n];")).matchAll(/cli: "([a-z]+)",[\s\S]*?pane_only: (true|false),/g)].map(
    (m) => [m[1], m[2] === "true"] as const
  );
}

test("#3939: agy is pane-only, and every other program is not", () => {
  assert.equal(isPaneOnlyCli("agy"), true);
  assert.equal(isPaneOnlyCli("agy.exe"), true, "the program name is normalized, as every other lookup here does");
  assert.equal(isPaneOnlyCli("AGY"), true);
  for (const cli of ["claude", "copilot", "codex", "pi", "opencode", "gemini", "custom-tool", "", null, undefined]) {
    assert.equal(isPaneOnlyCli(cli), false, `${String(cli)} is not pane-only`);
  }
});

test("#3939: an agy pane offers Connect DISABLED, naming why, as a source", () => {
  const connect = connectOnly(buildPaneMenu(agySolo(), null));
  assert.equal(connect.length, 1, "one Connect row, and no arm");
  assert.equal(connect[0].label, "Connect");
  assert.equal(connect[0].disabled, true);
  assert.equal(connect[0].action, undefined, "a disabled item must never carry a fireable action");
  assert.match(connect[0].reason ?? "", /agent panes? only/);
});

test("#3939: an agy pane is refused as the TARGET of an armed connect too, with no completion item", () => {
  const items = buildPaneMenu(agySolo(), pendingFrom({ name: "claude-1" }));
  const connect = connectOnly(items);
  assert.equal(connect.length, 1);
  assert.equal(connect[0].disabled, true);
  assert.match(connect[0].reason ?? "", /agent panes? only/);
  assert.ok(!items.some((i) => i.action?.kind === "connect-complete"), "no join and no direction on an agy pane");
});

test("#3939: an agy pane adoption never reached is refused with the same reason, not the generic one", () => {
  const connect = connectOnly(buildPaneMenu(agySolo({ group: null, agentId: null }), null));
  assert.equal(connect[0].disabled, true);
  assert.match(connect[0].reason ?? "", /agent panes? only/);
});

test("#3939: an agy pane keeps its Solo fork and its watch item", () => {
  const items = buildPaneMenu(agySolo(), null);
  const fork = forkOf(items);
  assert.ok(fork, "the typed-fork item survives");
  assert.equal(fork.disabled, undefined, "the Solo fork is offered, not refused");
  assert.equal(fork.action?.kind, "fork");
  assert.ok(items.some((i) => i.action?.kind === "toggle-watch"));
});

test("#3939: the pane-only answer is the engine's, row by row", () => {
  const rows = engineRows();
  assert.ok(rows.length >= 6, `the capability table was read (${rows.length} rows)`);
  assert.ok(rows.some(([, paneOnly]) => paneOnly), "the table names a pane-only CLI (instrument control)");
  for (const [cli, paneOnly] of rows) {
    const connect = connectOnly(buildPaneMenu(soloPane({ agentCli: cli, command: cli }), null))[0];
    assert.equal(connect.disabled === true, paneOnly, `${cli}: Connect is disabled exactly when the engine's row says pane_only`);
  }
});

// ---------- Back to launcher ----------
//
// End what runs in a pane and show the launcher in its slot, so the human can
// pick a different CLI there. Offered on every pane outside a group
// group; disabled, with a reason, on a member, whose group still counts on it.

const backOf = (items: PaneMenuItem[]) => items.find((i) => i.label === BACK_TO_LAUNCHER_LABEL);

test("Back to launcher: a Solo agent, a bare agent, a shell and a content pane are all offered it, enabled", () => {
  const cases: [string, PaneConnectState][] = [
    ["a solo pane", soloPane()],
    ["an agent pane with no channel identity", free({ group: null, agentId: null })],
    ["a codex solo pane", soloPane({ agentCli: "codex" })],
    ["a shell", free({ group: null, agentId: null, agentCli: null })],
    ["a content pane", free({ group: null, agentId: null, agentCli: null, terminal: false })],
  ];
  for (const [what, pane] of cases) {
    const back = backOf(buildPaneMenu(pane, null));
    assert.ok(back, `${what} offers no Back to launcher item`);
    assert.equal(back.disabled, undefined, `${what}'s item is disabled`);
    assert.deepEqual(back.action, { kind: "back-to-launcher" });
  }
});

test("Back to launcher: a pane that already shows the launcher has no item", () => {
  const shell = free({ group: null, agentId: null, agentCli: null });
  assert.equal(backOf(buildPaneMenu({ ...shell, welcome: true }, null)), undefined);
  // Control: the same pane off the launcher IS offered it.
  assert.ok(backOf(buildPaneMenu({ ...shell, welcome: false }, null)));
});

test("Back to launcher sits in its own section, above the reset and the watch", () => {
  const items = buildPaneMenu(soloPane(), null);
  const i = items.findIndex((x) => x.label === BACK_TO_LAUNCHER_LABEL);
  assert.ok(i > 0);
  assert.equal(items[i - 1].separator, true);
  assert.equal(items[i + 1].separator, true);
  assert.equal(items[i + 2].action?.kind, "reset-terminal-modes");
});
