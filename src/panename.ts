// A pane's name and the "exited" mark beside it. Pure and DOM-free.
//
// The mark is a reading of the pane's state, never part of its name. A name that carried it
// would be saved with the layout and handed back to the next launch: an SSH Reconnect starts
// the new process under the pane's current name, so the pane would say "exited" while its
// agent ran (#3987).

export const EXITED_MARK = " · exited";

/** `name` without the marks an earlier build wrote into it (a saved layout can hold them). A
 *  name that is nothing but the mark stays as it is. */
export function baseName(name: string): string {
  let out = name;
  while (out.length > EXITED_MARK.length && out.endsWith(EXITED_MARK)) out = out.slice(0, -EXITED_MARK.length);
  return out;
}

/** What the header and the dock chip show. */
export function shownName(name: string, exited: boolean): string {
  return exited ? `${name}${EXITED_MARK}` : name;
}
