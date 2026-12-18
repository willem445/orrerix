// The catalog of launchable agent CLIs plus the small persisted settings bundle
// (default agent, custom command, autopilot, recent repos). Everything lives in
// localStorage — there is no server-side config. There is no global "agent mode"
// toggle anymore: every pane declares its kind at creation via the welcome /
// pane-setup screen (#194).

import { mergeRecentDir } from "./recentdirs.ts";
// The catalog's own first-token parse (#452's single derivation), reused here
// rather than re-spelled — see `LAUNCHABLE_AGENT_PROGRAMS`.
import { normalizeAgentProgram, programFromRestore } from "./panerestore.ts";

export interface AgentDef {
  readonly id: string;
  readonly label: string;
  /** Command line run through the default shell; "" means user-provided. */
  readonly command: string;
}

/** The catalog. `readonly` so a later feature cannot `push` a
 *  user-configured or plugin CLI onto it at runtime: that would widen the
 *  launcher and NOT the Agents tab, because `LAUNCHABLE_AGENT_PROGRAMS`
 *  below is a snapshot taken at import — and the catalog test asserts the
 *  eight names, so it would stay green through it (#2514 review round 2,
 *  premortem 2). A compile error is the loud failure; a runtime freeze
 *  would only be a late one.
 *
 *  `readonly` on the ARRAY refuses `push`; `readonly` on `AgentDef`'s own
 *  fields refuses `AGENTS[0].command = "…"`, which is the same widening one
 *  level down and which the array-level modifier alone still compiled
 *  (#2514 review round 3, premortem 2). Both are needed: the set below is a
 *  snapshot taken at import, so a row rewritten in place after it is built
 *  widens the launcher and not the tab. */
export const AGENTS: readonly AgentDef[] = [
  { id: "claude", label: "Claude Code", command: "claude" },
  { id: "copilot", label: "Copilot CLI", command: "copilot" },
  { id: "codex", label: "Codex", command: "codex" },
  { id: "opencode", label: "OpenCode", command: "opencode" },
  { id: "pi", label: "pi", command: "pi" },
  { id: "gemini", label: "Gemini CLI", command: "gemini" },
  { id: "agy", label: "Antigravity", command: "agy" },
  { id: "hermes", label: "Hermes", command: "hermes" },
  { id: "ante", label: "Ante", command: "ante" },
  { id: "custom", label: "Custom…", command: "" },
];

/** The program names loomux's own launcher can start an agent pane on.
 *
 *  DERIVED from `AGENTS` rather than spelled a second time, and through
 *  `programFromRestore` rather than a private first-token parse, so a ninth
 *  CLI is one edit to the catalog above and nothing here. The `custom` row
 *  drops out on its own: its command is empty, which names no program.
 *
 *  **This set answers "is this pane an agent at all", and `agentrows.ts`'s
 *  `isAgentPane` is its one caller (#2514).** It is deliberately NOT the
 *  session-store set (`sessionCliFromCommand`, six names) and deliberately
 *  NOT "does this resolve to any program at all": the first would drop a
 *  `codex` pane out of the Agents tab, and the second would put a
 *  hand-typed `make` pane into it. A custom-command pane naming a program
 *  loomux does not recognise is not an agent as far as this window is
 *  concerned — the honest answer, and the one the Agents tab renders. */
export const LAUNCHABLE_AGENT_PROGRAMS: ReadonlySet<string> = new Set(
  AGENTS.map((a) => programFromRestore(a.command, null)).filter((p): p is string => p !== null),
);

/** The CLIs that run as a Solo agent pane and nothing else (#3939). This is
 *  the frontend's copy of `CliCaps::pane_only`. `test/panemenu.test.ts` reads
 *  the engine's table row by row, so a row the engine adds that this list does
 *  not mirror fails there. */
const PANE_ONLY_CLIS: readonly string[] = ["agy"];

/** Is this program a pane-only CLI (#3939)? The one question the connect and
 *  promote gestures ask (`panemenu.ts`), so no site keeps its own list. */
export function isPaneOnlyCli(program: string | null | undefined): boolean {
  return PANE_ONLY_CLIS.includes(normalizeAgentProgram(program ?? ""));
}

const KEY_DEFAULT = "loomux.defaultAgent";
const KEY_CUSTOM = "loomux.customAgentCommand";
const KEY_REPOS = "loomux.recentRepos";
const KEY_AUTOPILOT = "loomux.singlePaneAutopilot";
// A new key (#3964): the old one holds the "1" every launch wrote while the
// default was ON, so reading it would keep the Orrerix MCP on for everyone.
const KEY_CHANNEL_TOOLS = "loomux.soloChannelToolsOptIn";
const KEY_SUBAGENTS = "loomux.orrerixSubagents";

// One-time cleanup (#194): the removed agents-mode toggle left this key behind in
// every existing profile. Drop it on load so stale profiles don't carry it
// forever. Guarded because this module is also imported by DOM-free unit tests
// (no localStorage in Node).
try {
  localStorage.removeItem("loomux.agentMode");
} catch {
  /* no localStorage (unit-test / SSR context) — nothing to clean */
}

/** Interpret a persisted autopilot value. Default ON (#101): only an explicit
 *  "0" is off, so an absent or unrecognized value stays on. Pure so the
 *  default-ON semantics are unit-testable without a localStorage shim. */
export const autopilotFromStored = (v: string | null): boolean => v !== "0";

/** Single-pane / multi-pane "autopilot — allow all" launch toggle (#101).
 *  Defaults ON: an absent key means the user has never opted out. Persisted so
 *  the last choice is the default next time, like the other launcher prefs. */
export const getAutopilot = (): boolean => autopilotFromStored(localStorage.getItem(KEY_AUTOPILOT));
export const setAutopilot = (on: boolean): void =>
  localStorage.setItem(KEY_AUTOPILOT, on ? "1" : "0");

/** Interpret a persisted channel-tools value. Default OFF, same shape as
 *  `subagentsFromStored`: only the exact "1" turns it on — see `getChannelTools`. */
export const channelToolsFromStored = (v: string | null): boolean => v === "1";

/** Standalone channel tools toggle (#271 W3 addendum, part A2 / PR #289
 *  review round 2, N1): whether launching a claude/copilot Agent pane
 *  eagerly mints it a channel-scoped MCP token (`orch_solo_prepare`) so it's
 *  a full member from the moment it boots. Defaults OFF (#3964): the mint
 *  adds Orrerix's MCP config to the command line, and on claude that comes
 *  with `--strict-mcp-config`, which hides every MCP server the user set up
 *  themselves. A normal agent pane must launch as the plain CLI. With it off
 *  a pane starts with no channel identity and becomes a **delivery-only**
 *  member on its first Connect gesture (the adopt-on-connect path every
 *  other CLI uses). A restored pane follows the toggle too
 *  (`remintSoloIdentity`). Lead panes are separate and keep their MCP. */
export const getChannelTools = (): boolean => channelToolsFromStored(localStorage.getItem(KEY_CHANNEL_TOOLS));
export const setChannelTools = (on: boolean): void =>
  localStorage.setItem(KEY_CHANNEL_TOOLS, on ? "1" : "0");

/** Interpret a persisted orrerix-subagents value. Default OFF — the INVERSE of
 *  `channelToolsFromStored`'s polarity, and deliberately so (#2519 C1): the
 *  other launcher toggles default ON because doing nothing should not silently
 *  downgrade a capability the user already has, while this toggle gates minting
 *  a lead pane a real group it can spawn workers into — real groups, real
 *  processes, a cap's worth of live agents. That is a gesture to opt INTO, so
 *  an absent, stale, or corrupted value reads OFF, and only the exact "1"
 *  `setSubagents(true)` writes turns it on. Pure so the default-OFF semantics
 *  are unit-testable without a localStorage shim. */
export const subagentsFromStored = (v: string | null): boolean => v === "1";

/** The "orrerix subagents" toggle (#2519): whether the launcher offers minting
 *  a pane a real lead group it can spawn `worker` children into. Persisted like
 *  the other launcher prefs, and guarded with try/catch around BOTH the read
 *  and the write because this module is also imported by DOM-free unit tests —
 *  a refused read degrades to OFF (the default), a refused write is swallowed
 *  (there is nothing to recover, same policy as `addRecentRepo`). */
export const getSubagents = (): boolean => {
  try {
    return subagentsFromStored(localStorage.getItem(KEY_SUBAGENTS));
  } catch {
    return false; // no localStorage (unit-test context) or the read was refused
  }
};
export const setSubagents = (on: boolean): void => {
  try {
    localStorage.setItem(KEY_SUBAGENTS, on ? "1" : "0");
  } catch {
    /* write failed (quota / security) — nothing to recover, same as before */
  }
};

/** The agent preselected in the launcher; updated on every launch. */
export function getDefaultAgent(): AgentDef {
  const id = localStorage.getItem(KEY_DEFAULT);
  return AGENTS.find((a) => a.id === id) ?? AGENTS[0];
}
export const setDefaultAgent = (id: string): void => localStorage.setItem(KEY_DEFAULT, id);

export const getCustomCommand = (): string => localStorage.getItem(KEY_CUSTOM) ?? "";
export const setCustomCommand = (cmd: string): void => localStorage.setItem(KEY_CUSTOM, cmd);

export function getRecentRepos(): string[] {
  return readRepoList() ?? [];
}

/** The stored recents, or `null` when the list could not be READ at all — a
 *  distinct state from "empty", so a write can decline rather than overwrite
 *  what it never saw (#2010; the single-tenant cousin of the BoardPrefsStore
 *  rule). A blob that parses to garbage is NOT this case: the data itself is
 *  gone and there is nothing to preserve, so that reads as an empty list. */
function readRepoList(): string[] | null {
  let raw: string | null;
  try {
    raw = localStorage.getItem(KEY_REPOS);
  } catch {
    return null;
  }
  try {
    const v = raw === null ? [] : JSON.parse(raw);
    return Array.isArray(v) ? v.filter((x): x is string => typeof x === "string") : [];
  } catch {
    return [];
  }
}

export function addRecentRepo(path: string): void {
  const next = mergeRecentDir(readRepoList(), path);
  if (next === null) return; // the read failed — decline the write, never wipe (#2010)
  try {
    localStorage.setItem(KEY_REPOS, JSON.stringify(next));
  } catch {
    /* write failed (quota / security) — nothing to recover, same as before */
  }
}

/** What the launcher does with the "orrerix subagents" control for one form
 *  state (#2519 C2). Pure so the gate can be pinned without a DOM — the DOM
 *  wiring that reads it is hand-validated, per this repo's convention.
 *
 *  Three outcomes, and the difference between the last two is the whole point:
 *
 *   - **hidden** — the toggle does not APPLY. Another pane kind, a custom
 *     command (the human owns that line; appending MCP flags to it could
 *     collide with flags they typed), or a CLI the LEAD launch path has no
 *     flag string for (`isLeadCli` false). That last set is narrower than the
 *     channel-tools one and deliberately so: opencode and gemini deliver
 *     their MCP config through a file or the environment, and codex's rides
 *     its command line but `lead_mcp_args` has no arm for it — offering the
 *     toggle there would offer a checkbox whose only outcome is an
 *     internal-error toast. See `LEAD_CLIS`.
 *   - **disabled with a reason** — it applies, but not HERE: one tab owns at
 *     most one orchestration group (`tabs.groupForWorkspace` is singular), and
 *     a lead pane mints one of its own. Shown-and-explained rather than hidden,
 *     because a control that vanishes teaches nothing: the human's next move is
 *     a new tab, and the title says so.
 *   - **enabled** — the launch may mint a lead group.
 *
 *  `reason` is non-null exactly when `disabled` is true, so a caller cannot
 *  render a disabled control with no explanation. */
export interface SubagentsToggleState {
  readonly hidden: boolean;
  readonly disabled: boolean;
  readonly reason: string | null;
}

/** What a submit does with the subagents checkbox, given the gate's answer AT
 *  SUBMIT TIME (#2519, review round 1 B1). Three outcomes, and the middle one is
 *  the finding this function exists for.
 *
 *  The DOM is painted when the form opens and the gate's answer can change
 *  under it: `onSplit` puts a second welcome form in the same tab, so form B
 *  can launch a lead — binding a group to that tab — while form A sits there
 *  with an enabled checkbox, and a session restore can bind one with no form
 *  gesture at all. Deciding from the checkbox alone then minted a SECOND group
 *  into one tab; deciding from the live gate alone would silently drop a box the
 *  human ticked. So the refusal is a value, not a `return`:
 *
 *   - `mint` — go ahead: the gate allows it and the box is ticked.
 *   - `refusal` — the box is ticked and the gate now says no. The launch
 *     proceeds WITHOUT a lead group (the human still gets their agent pane) and
 *     the caller surfaces this text, on the same channel a failed mint uses.
 *   - neither — the box is not ticked, or the toggle does not apply here at
 *     all, which is not something to tell anyone about.
 *
 *  A HIDDEN gate never refuses out loud: it covers form states where the control
 *  is not on screen (another kind, a custom line, a CLI with no lead flags), so
 *  a ticked-but-hidden box is a stale preference from a previous launch rather
 *  than a request the human just made. Only `disabled` — shown, ticked, and
 *  newly impossible — is worth a word. */
export function subagentsLaunchDecision(
  gate: SubagentsToggleState,
  checked: boolean
): { mint: boolean; refusal: string | null } {
  if (!checked || gate.hidden) return { mint: false, refusal: null };
  if (gate.disabled) return { mint: false, refusal: gate.reason };
  return { mint: true, refusal: null };
}

/** How many panes a launch opens once the subagents toggle is applied (#2519).
 *
 *  ONE, always, for a lead launch. The fan-out field means "open N of this
 *  pane", and N leads is N orchestration groups minted into one tab from one
 *  gesture — which is the very thing the toggle's own disabled reason tells the
 *  human a tab cannot have. Rather than let the form contradict itself, the
 *  count is clamped and the field is disabled with that reason while the toggle
 *  is on, so nothing is silently ignored: the human sees the 1 they are going to
 *  get before they submit.
 *
 *  (A fan-out of leads is not incoherent in principle — `bindGroup` has held
 *  several groups per tab since #485 — but the tab strip's chip and its
 *  pause/resume act on the FIRST group only, so N of them in one tab is a UI
 *  that misreports itself. A lead per tab is the shape this feature is for.) */
export function leadLaunchCount(count: number, subagentsOn: boolean): number {
  return subagentsOn ? 1 : count;
}

export function subagentsToggleState(form: {
  /** The welcome form's chosen kind — only `"agent"` can be a lead. */
  readonly kind: string;
  /** The resolved program name, or null when the form names none. */
  readonly program: string | null;
  /** The human typed their own command line. */
  readonly isCustom: boolean;
  /** The lead launch path can serve this CLI (`isLeadCli`) — passed in rather
   *  than computed so the caller keeps ONE reading of it. Named for what it
   *  decides, not for the seam underneath: the seam is necessary and not
   *  sufficient (`LEAD_CLIS`). */
  readonly leadCapableCli: boolean;
  /** The tab this pane would open in already owns an orchestration group. */
  readonly tabOwnsGroup: boolean;
}): SubagentsToggleState {
  if (form.kind !== "agent" || form.isCustom || form.program === null || !form.leadCapableCli) {
    return { hidden: true, disabled: false, reason: null };
  }
  if (form.tabOwnsGroup) {
    return {
      hidden: false,
      disabled: true,
      reason:
        "This tab already runs an orchestration group — a lead pane needs a tab of its own. " +
        "Open a new tab (Ctrl+Shift+T) and launch it there.",
    };
  }
  return { hidden: false, disabled: false, reason: null };
}

/** The guardrails a RESTORED lead pane's re-minted group runs under (#2519 C2).
 *
 *  A restore re-mints a lead group rather than resuming one, and `lead_prepare`
 *  takes the four numbers the launcher's guardrail row supplies — but the
 *  persisted pane record carries a FLAG, not a configuration (`PersistedPane.lead`),
 *  so the numbers the human set at launch are not on disk to read back. These are
 *  the launcher's own defaults, named once here so the restore and the form cannot
 *  drift into two different answers, and disclosed as a v1 residual in
 *  `docs/features/orrerix-subagents.md`: a lead pane restored from a previous boot
 *  comes back on the DEFAULT guardrails, not the ones its launch was given.
 *
 *  `autoOps` is deliberately `false` rather than a default read off anything: it
 *  is the permissions posture, and the conservative answer is the only one a
 *  restore may assume on the human's behalf. */
export const LEAD_RESTORE_GUARDRAILS = {
  maxAgents: 4,
  autoOps: false,
  idleKillMinutes: 0,
  maxSpawnsPerHour: 0,
  watchdogStallMinutes: 10,
} as const;
