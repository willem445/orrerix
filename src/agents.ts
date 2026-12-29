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
  { id: "omp", label: "omp (oh-my-pi)", command: "omp" },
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

/** The CLIs that take a session id on the launch line before the session
 *  exists, so a launch mints one (`--session-id <uuid>`). This is the
 *  frontend's copy of `CliCaps::premints_session_id`; `test/agentrows.test.ts`
 *  reads the engine's table row by row, so a row the engine adds that this
 *  list does not mirror fails there. */
const PREMINTS_SESSION_ID: readonly string[] = ["claude", "pi", "omp"];

/** Does a fresh launch of `program` carry a pre-minted session id? */
export function premintsSessionId(program: string | null | undefined): boolean {
  return PREMINTS_SESSION_ID.includes(normalizeAgentProgram(program ?? ""));
}

const KEY_DEFAULT = "loomux.defaultAgent";
const KEY_CUSTOM = "loomux.customAgentCommand";
const KEY_REPOS = "loomux.recentRepos";
const KEY_AUTOPILOT = "loomux.singlePaneAutopilot";
// A new key (#3964): the old one holds the "1" every launch wrote while the
// default was ON, so reading it would keep the Orrerix MCP on for everyone.
const KEY_CHANNEL_TOOLS = "loomux.soloChannelToolsOptIn";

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

/** Interpret a persisted channel-tools value. Default OFF: only the exact "1"
 *  turns it on — see `getChannelTools`. */
export const channelToolsFromStored = (v: string | null): boolean => v === "1";

/** The launcher's "Orrerix tools" toggle (#271 W3 addendum, part A2; #3968):
 *  whether launching an Agent pane mints it an MCP identity
 *  (`orch_solo_prepare`) — a task board, decision inbox and to-do list shared
 *  by its repository, plus the channel tools. Defaults OFF (#3964): a normal
 *  agent pane must launch as the plain CLI. The Orrerix server is ADDED to the
 *  user's own MCP servers, never swapped for them. With it off a pane starts
 *  with no identity and becomes a **delivery-only** channel member on its first
 *  Connect gesture. The value only seeds the NEXT launch: a restored pane keeps
 *  the choice its own launch command recorded (`remintSoloIdentity`). */
export const getChannelTools = (): boolean => channelToolsFromStored(localStorage.getItem(KEY_CHANNEL_TOOLS));
export const setChannelTools = (on: boolean): void =>
  localStorage.setItem(KEY_CHANNEL_TOOLS, on ? "1" : "0");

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
