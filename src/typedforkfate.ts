// What a typed fork's submit tells the new pane's caller (#3930). The backend
// reports one of three states. The caller then decides the pane's fate, from the
// state and from any positive evidence that the child exists.

/** The backend's verdict on a typed fork's submit (`deliver_solo_fork`). */
export type TypedForkState = "confirmed" | "not-submitted" | "unconfirmed" | "human-typed";

/** What happens to the new pane. */
export type TypedForkFate = "fork" | "close" | "keep-unrecorded";

/** The fate of a typed fork's pane. A pane that may have forked is kept and not
 *  recorded as the fork, unless its child is positively seen. */
export function typedForkFate(state: TypedForkState, childEvidence: boolean): TypedForkFate {
  if (state === "confirmed") return "fork";
  // What the human typed is never read as the fork, whatever the record now names.
  if (state === "human-typed") return "keep-unrecorded";
  if (childEvidence) return "fork";
  return state === "not-submitted" ? "close" : "keep-unrecorded";
}
