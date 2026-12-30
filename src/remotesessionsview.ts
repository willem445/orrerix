// The DOM of the remote section of the Sessions tab (#3987): one group per saved machine, its
// kept sessions, then its session history. `sessions.ts` mounts the section inside its one
// scroll box. What a row means is decided in `remotelistmodel.ts`; this module draws it and
// runs its buttons. Text from a machine is set with `textContent` only.
//
// It is a list inside the fixed-width column, so nothing here reaches a PTY resize
// (CLAUDE.md constraint 1). Fetches happen on the tab's show and on the Refresh button, never
// on a timer.

import { createRemoteListStore } from "./remotelist";
import {
  historyViews,
  keptViews,
  machineStateLabel,
  remoteRowMatches,
  type HistoryView,
  type KeptView,
  type MachineEntry,
  type PaneRef,
  type RemoteListStore,
} from "./remotelistmodel.ts";
import { REMOTE_CHIP_GLYPH } from "./remotechip.ts";
import { openRemoteRow, type RemoteSectionHost } from "./remoteopen";
import { collapsedGroups, groupOpen, machineGroup, paintGroupHead, toggleGroup } from "./sessiongroups.ts";
import { hostArgsFor } from "./remoteprobe";
import { sessionBadgeLabel } from "./sessionmeta";
import { remoteTmuxEnd } from "./tmuxend";
import { endReached } from "./tmuxkeep.ts";
import { showToast } from "./toast";

/** How many history rows a machine shows before "Show all". */
const HISTORY_SHOWN = 10;

const STATE_WORDS = { running: "running", ended: "agent ended", unknown: "" } as const;

/** What an "off" machine's group says, by its header word. */
const OFF_LINES: Record<string, string> = {
  off: "The machine is off. Orrerix does not start it to list it.",
  starting: "The machine is starting. Press ↻ when it is up.",
};

export class RemoteSessionsView {
  private readonly store: RemoteListStore;
  private query = "";
  /** The kept session whose End button was pressed once (`machine/id`). */
  private armed: string | null = null;
  /** The keep ids of sessions being ended now. */
  private readonly ending = new Set<string>();
  /** Machines whose whole history is shown. */
  private readonly expanded = new Set<string>();

  constructor(
    private readonly el: HTMLElement,
    private readonly host: RemoteSectionHost,
    /** The list's own age wording. */
    private readonly age: (ms: number) => string
  ) {
    // A kept session started or ended here makes every answer stale.
    this.store = createRemoteListStore(() =>
      host
        .panes()
        .flatMap((p) => p.keepId ?? [])
        .sort()
        .join(" ")
    );
    this.store.onChange(() => this.render(this.query));
  }

  /** List every machine again. `force` is the Refresh button. */
  refresh(force: boolean): void {
    void this.store.refresh(force);
  }

  /** Draw the machine groups for the filter box's current text. */
  render(query: string): void {
    this.query = query;
    const held = this.heldFocus();
    this.el.replaceChildren();
    if (this.store.error) this.el.append(div("remote-error", this.store.error));
    const panes = this.host.panes();
    for (const entry of this.store.entries) this.machine(entry, panes);
    if (held) this.el.querySelector<HTMLElement>(`[data-remote-key="${CSS.escape(held)}"]`)?.focus();
  }

  private heldFocus(): string | null {
    const active = document.activeElement;
    if (!(active instanceof HTMLElement) || !this.el.contains(active)) return null;
    return active.dataset.remoteKey ?? null;
  }

  private machine(entry: MachineEntry, panes: readonly PaneRef[]): void {
    const kept = keptViews(entry, panes);
    const history = historyViews(entry, panes, kept);
    const shownKept = kept.filter((k) => remoteRowMatches(this.query, [entry.name, k.cli, k.cwd]));
    const shownHistory = history.filter((h) => remoteRowMatches(this.query, [entry.name, h.cli, h.title, h.cwd]));
    const group = machineGroup(entry.id);
    const open = groupOpen(collapsedGroups(), group, this.query);
    const head = button("sessions-group-head", "", `${entry.id}/head`, () => {
      toggleGroup(group);
      this.render(this.query);
    });
    paintGroupHead(head, {
      name: `${REMOTE_CHIP_GLYPH} ${entry.name}`,
      count: entry.listing ? shownKept.length + shownHistory.length : null,
      state: machineStateLabel(entry.phase, entry.note),
      open,
    });
    this.el.append(head);
    if (!open) return;
    // Every machine without rows says why: a failed listing is a row, never nothing.
    if (entry.phase === "error") this.el.append(div("remote-error", entry.note));
    else if (entry.phase === "off") this.el.append(div("remote-empty", OFF_LINES[entry.note] ?? entry.note));
    else if (entry.phase === "noAddress" || entry.phase === "unsupported") this.el.append(div("remote-empty", entry.note));
    else if (entry.phase === "loading" && !entry.listing) this.el.append(div("remote-empty", "Listing…"));
    for (const row of shownKept) this.el.append(this.keptRow(entry, row));
    const all = this.expanded.has(entry.id) || this.query.trim() !== "";
    for (const row of all ? shownHistory : shownHistory.slice(0, HISTORY_SHOWN)) {
      this.el.append(this.historyRow(entry, row));
    }
    if (!all && shownHistory.length > HISTORY_SHOWN) {
      const more = button("remote-more", `Show all ${shownHistory.length}`, `${entry.id}/more`, () => {
        this.expanded.add(entry.id);
        this.render(this.query);
      });
      this.el.append(more);
    }
    if (entry.phase === "ready" && kept.length === 0 && history.length === 0) {
      this.el.append(div("remote-empty", "No sessions on this machine."));
    }
    if (entry.listing?.truncated) this.el.append(div("remote-empty", "The list was cut. There may be more."));
  }

  private keptRow(entry: MachineEntry, row: KeptView): HTMLElement {
    const key = `${entry.id}/${row.id}`;
    // A pane holds it: closing that pane ends it, so End here would only be a surprise.
    if (row.pane && this.armed === key) this.armed = null;
    const words = [
      "kept",
      STATE_WORDS[row.state],
      row.attachedElsewhere ? "attached elsewhere" : "",
      row.pane ? "open in a pane" : "not in any open pane",
    ].filter((w) => w !== "");
    const item = this.rowItem(row.cli ?? "?", row.cli ? `${row.cli} session` : "kept session", row.cwd, row.createdMs);
    item.insertBefore(div("remote-flags", words.join(" · ")), item.lastChild);
    const open = button(
      "session-return",
      row.pane ? "Show" : "Attach",
      `${key}/attach`,
      () => void this.open(entry.id, { kind: "attach", row })
    );
    open.title = row.pane
      ? "Go to the pane that runs this session"
      : "Open a pane on the running session. Another client attached to it is detached.";
    const end = button("session-return remote-end", this.armed === key ? "End agent?" : "End", `${key}/end`, () => {
      if (this.armed !== key) {
        this.armed = key;
        this.render(this.query);
        return;
      }
      this.armed = null;
      void this.end(entry.id, row.id);
    });
    end.title = row.pane
      ? "A pane runs this session. Close that pane to end it."
      : "End the agent session on the machine. The agent stops.";
    end.disabled = row.pane !== null || this.ending.has(row.id);
    const wrap = div("session-row");
    wrap.append(item, open, end);
    // Leaving the row disarms End, so a later click cannot end it by surprise.
    wrap.addEventListener("pointerleave", () => {
      // A redraw removes this row: that is not the pointer leaving it.
      if (!wrap.isConnected || this.armed !== key) return;
      this.armed = null;
      this.render(this.query);
    });
    return wrap;
  }

  private historyRow(entry: MachineEntry, row: HistoryView): HTMLElement {
    const item = this.rowItem(row.cli, row.title || "(no prompt)", row.cwd, row.modifiedMs);
    const wrap = div("session-row");
    wrap.append(item);
    const kept = row.kept ?? row.maybeKept;
    const pane = row.pane ?? kept?.pane ?? null;
    if (row.maybeKept) item.insertBefore(div("remote-flags", "may be running in a kept session"), item.lastChild);
    if (pane) {
      wrap.append(button("session-return", "Show", `${entry.id}/${row.id}/show`, () => this.host.showPane(pane.key)));
    } else if (kept) {
      const attach = button("session-return", "Attach", `${entry.id}/${row.id}/attach`, () =>
        void this.open(entry.id, { kind: "attach", row: kept })
      );
      attach.title = row.kept
        ? "This conversation runs in a kept session. Open a pane on it."
        : "A running kept session in this folder may be this conversation. Open a pane on it.";
      wrap.append(attach);
    } else if (row.resumable) {
      const resume = button("session-return", "Resume", `${entry.id}/${row.id}/resume`, () =>
        void this.open(entry.id, { kind: "resume", row })
      );
      resume.title = `Open a pane on this machine that resumes this ${row.cli} conversation`;
      wrap.append(resume);
    }
    return wrap;
  }

  /** The body of a row: the CLI badge and title, then the folder and the age. */
  private rowItem(cli: string, title: string, cwd: string, ms: number): HTMLDivElement {
    const item = div("session-item remote-item");
    const top = div("session-top");
    const badge = span(`session-badge ${/^[a-z]+$/.test(cli) ? cli : ""}`, sessionBadgeLabel(cli));
    top.append(badge, span("session-title", title));
    const meta = div("session-meta");
    meta.append(span("cwd", cwd), span("when", ms > 0 ? this.age(ms) : ""));
    item.title = cwd ? `${title}\n${cwd}` : title;
    item.append(top, meta);
    return item;
  }

  private async open(machineId: string, target: Parameters<typeof openRemoteRow>[1]): Promise<void> {
    await openRemoteRow(machineId, target, this.host);
    // The pane that now holds the row changes what its buttons say.
    this.render(this.query);
  }

  private async end(machineId: string, keepId: string): Promise<void> {
    // A pane may have taken the session since the row was drawn.
    if (this.host.panes().some((p) => p.keepId === keepId)) return this.render(this.query);
    this.ending.add(keepId);
    this.render(this.query);
    let ended = false;
    try {
      const hostArgs = await hostArgsFor(machineId);
      if (hostArgs !== null) ended = endReached(await remoteTmuxEnd(hostArgs, [keepId]), keepId);
    } catch {
      ended = false;
    } finally {
      this.ending.delete(keepId);
    }
    if (ended) this.store.removeKept(keepId);
    else {
      showToast("The session was not ended, because the machine could not be reached.", "error");
      this.render(this.query);
    }
  }
}

function div(className: string, text?: string): HTMLDivElement {
  const el = document.createElement("div");
  el.className = className;
  if (text !== undefined) el.textContent = text;
  return el;
}

function span(className: string, text: string): HTMLSpanElement {
  const el = document.createElement("span");
  el.className = className;
  el.textContent = text;
  return el;
}

function button(className: string, text: string, key: string, run: () => void): HTMLButtonElement {
  const b = document.createElement("button");
  b.type = "button";
  b.className = className;
  b.textContent = text;
  b.dataset.remoteKey = key;
  b.addEventListener("click", run);
  return b;
}
