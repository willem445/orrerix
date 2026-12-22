// Which board a pane's Tasks and Decisions views open on (#3968).
//
// A standalone pane started with the launcher's "Orrerix tools" box shares one
// task board and one decision inbox with every other such pane in its
// repository. The backend names that group (`orch_solo_prepare` returns it);
// this module turns the pane's identity into "which group". Pure and DOM-free so
// it is unit-tested (test/soloboard.test.ts); the DOM wiring is in paneviews.ts.

/** The shared standalone group that has NO board — solopane.rs's `SOLO_GROUP`.
 *  A pane that landed here (no folder, or a CLI that cannot carry a token) has
 *  no repository to share a board with. A literal rather than an import: this
 *  module must stay loadable by `node --test`, and `solo.ts` is not. */
const NO_BOARD_GROUP = "__solo__";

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
