// Which board a pane's Tasks and Decisions views open on, and which of the
// board's actions make sense there (#3968).
//
// A standalone pane started with the launcher's "Orrerix tools" box shares one
// task board and one decision inbox with every other such pane in its
// repository. The backend names that group (`orch_solo_prepare` returns it);
// this module turns the pane's identity into "which group, in which mode".
// Pure and DOM-free so it is unit-tested (test/soloboard.test.ts); the DOM
// wiring is in paneviews.ts and panelifecycle.ts.

/** The shared standalone group that has NO board — solopane.rs's `SOLO_GROUP`.
 *  A pane that landed here (no folder, or a CLI that cannot carry a token) has
 *  no repository to share a board with. A literal rather than an import: this
 *  module must stay loadable by `node --test`, and `orchestration.ts` is not. */
const NO_BOARD_GROUP = "__solo__";

/** How a board is hosted. `orchestration` is an orchestrator pane's: workers
 *  behind it take the work. `solo` is one agent's own pane: nothing takes work
 *  from the board but that agent and the human. */
export type BoardMode = "orchestration" | "solo";

/** The slice of a pane's standalone channel identity this decision reads. */
export interface SoloIdentity {
  readonly group: string;
  readonly role: string;
}

/** The group a standalone pane's board lives in, or null when it has none. */
export function soloBoardGroup(info: SoloIdentity | null | undefined): string | null {
  if (!info || info.role !== "solo") return null;
  return info.group === "" || info.group === NO_BOARD_GROUP ? null : info.group;
}

/** The group and mode a pane's Tasks and Decisions views open on, or null when
 *  the pane has no board. An orchestration identity always wins: a pane that is
 *  an orchestrator's keeps the orchestrator's board whatever else it carries. */
export function boardFor(
  orchGroup: string | null,
  channel: SoloIdentity | null | undefined
): { group: string; mode: BoardMode } | null {
  if (orchGroup) return { group: orchGroup, mode: "orchestration" };
  const group = soloBoardGroup(channel);
  return group === null ? null : { group, mode: "solo" };
}

/** The board actions that hand work to someone else, by mode. Each one tells an
 *  orchestrator to do something, so on a solo board it would be a button that
 *  writes a note to nobody:
 *  - `start`: nudge the orchestrator to begin a queued task;
 *  - `approve`: grant a merge and tell the orchestrator (single and bulk);
 *  - `proceed`: tell the orchestrator to build a prototype for production.
 *  Everything else — status, notes, deps, nesting, sprints, delete — is the
 *  board itself and stays. */
export interface BoardAffordances {
  readonly start: boolean;
  readonly approve: boolean;
  readonly proceed: boolean;
}

export function boardAffordances(mode: BoardMode): BoardAffordances {
  const orchestrated = mode === "orchestration";
  return { start: orchestrated, approve: orchestrated, proceed: orchestrated };
}
