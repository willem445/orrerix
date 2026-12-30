// The groups of the Sessions tab (#3987): one per saved machine, then this PC. Each has a
// header row that collapses it, and the choice is remembered per viewer.
//
// One `localStorage` key holding the collapsed group ids, on the terms of `agentorder.ts`:
// one scalar, written straight through, with no other tenant to erase. Every access is
// guarded, so a browser that refuses storage shows every group open.

export const SESSION_GROUPS_KEY = "loomux.sessionsCollapsed";

export const LOCAL_GROUP = "local";
export const machineGroup = (machineId: string): string => `machine:${machineId}`;

/** The collapsed ids in a stored value. Anything else reads as none. */
export function collapsedFromStored(raw: string | null): Set<string> {
  if (raw === null) return new Set();
  try {
    const value: unknown = JSON.parse(raw);
    return new Set(Array.isArray(value) ? value.filter((v): v is string => typeof v === "string") : []);
  } catch {
    return new Set();
  }
}

/** Whether a group's rows show. A typed filter opens every group, as it opens every fork:
 *  a match must never hide behind a closed header. */
export function groupOpen(collapsed: ReadonlySet<string>, id: string, query: string): boolean {
  return query.trim() !== "" || !collapsed.has(id);
}

/** This viewer's collapsed groups. Held here so a choice lasts the window's life even when
 *  storage refuses it. */
let collapsed: Set<string> | null = null;

export function collapsedGroups(): ReadonlySet<string> {
  if (collapsed === null) {
    try {
      collapsed = collapsedFromStored(localStorage.getItem(SESSION_GROUPS_KEY));
    } catch {
      collapsed = new Set();
    }
  }
  return collapsed;
}

/** Collapse an open group, or open a collapsed one. */
export function toggleGroup(id: string): void {
  const next = new Set(collapsedGroups());
  if (!next.delete(id)) next.add(id);
  collapsed = next;
  try {
    localStorage.setItem(SESSION_GROUPS_KEY, JSON.stringify([...next]));
  } catch {
    /* storage unavailable: the choice applies to this session and is not kept */
  }
}

export interface GroupHead {
  name: string;
  /** How many rows the group holds under the current filter, or null when not known. */
  count: number | null;
  /** A few words on the group's state (`listing…`, `off`, `error`), or "". */
  state: string;
  open: boolean;
}

/** Draw `head` into a group's header button. DOM only; text is set, never parsed. */
export function paintGroupHead(button: HTMLButtonElement, head: GroupHead): void {
  const part = (className: string, text: string): HTMLSpanElement => {
    const el = document.createElement("span");
    el.className = className;
    el.textContent = text;
    return el;
  };
  button.type = "button";
  button.setAttribute("aria-expanded", head.open ? "true" : "false");
  button.replaceChildren(
    part("sessions-group-chevron", head.open ? "▾" : "▸"),
    part("sessions-group-name", head.name),
    part("sessions-group-count", head.count === null ? "" : String(head.count)),
    part("sessions-group-state", head.state)
  );
}
