// Session browser sidebar: lists the resumable agent sessions the backend
// discovered — Claude Code's and Copilot CLI's transcripts, OpenCode's store
// (#722) — and clicking one restores it into a new pane. Nothing here
// enumerates those CLIs: the badge, the label and the filter all read the
// row's own `source`, so a scanner added on the backend shows up correctly
// here without a matching edit.

import { listSessions, type SessionInfo } from "./pty";
import {
  sessionMatchesQuery,
  notesChipLabel,
  paneNameLine,
  refocusAfterRender,
  sessionBadgeLabel,
  type SessionFocusTarget,
  type SessionRowControl,
} from "./sessionmeta";
import { icon } from "./icons";
import { RefreshGate } from "./refreshgate";
import { RemoteSessionsView } from "./remotesessionsview";
import type { RemoteSectionHost } from "./remoteopen";
import { collapsedGroups, groupOpen, LOCAL_GROUP, paintGroupHead, toggleGroup } from "./sessiongroups.ts";
import { SessionStore } from "./sessionstore";
import {
  buildForkIndex,
  forkTreeRows,
  parentLink,
  sessionDisplayName,
  type ForkIndex,
  type ForkPointer,
  type ParentLink,
} from "./forklineage";
/** The notes chip's glyph — the same `file-text` the pane header's Notes button
 *  carries, so the two entry points into one overlay look like one thing. */
const NOTES_ICON = icon("file-text", 12);

/** What the session rows need from orrerix's own sessions log (#2116 slice E2):
 *  four reads, a subscription, and the one gesture — never the store itself.
 *
 *  `SessionLogStore` owns a single multi-tenant file whose whole safety rule is
 *  that a write is published only from a handle that has read it, so a second
 *  thing able to write it is the shape that rule exists to prevent. This class
 *  reads; `main.ts` keeps the one writer and supplies `openNotes`, which is
 *  where the overlay already lives (`notesdialog.ts`). `SessionLogStore`
 *  satisfies the read half structurally, so the adapter is five lines and no
 *  new state. */
export interface SessionNotesHost {
  /** Whether the log has been read back at least once. What separates "this
   *  session has no notes" from "nobody has read the file" — `notesChipLabel`
   *  is where that separation is spent. */
  readonly loaded: boolean;
  /** Read the log if it has not been read. Never throws; resolves `false` when
   *  the read failed, and a later call retries. */
  ensureLoaded(): Promise<boolean>;
  /** The recorded pane name, or `undefined` for an unknown session and for an
   *  unread store alike. A SCALAR read, not `get(id)?.pane_name`: `get` clones
   *  the whole record — a fresh object per note on it — and this is read once
   *  per row on every render (#2319 review round 1). */
  paneName(sessionId: string): string | undefined;
  notesCount(sessionId: string): number;
  /** Fires on every change the store makes. Returns an unsubscribe. */
  onChange(cb: () => void): () => void;
  /** Open the notes overlay against a recorded session — live or dead alike: a
   *  note is the human's record ABOUT a session, and whether it can still be
   *  resumed is the harness's concern, not the note's. Resolves on close. */
  openNotes(session: SessionInfo, title: string): Promise<void>;
}

/** What the fork tree needs from the rest of the window (#3368): the pointers
 *  only main.ts can see (open panes' `forkOf`, the sessions log's `fork_of`),
 *  the sessions it knows of, and the one gesture.
 *
 *  Optional for the reason every dep above it is: without it the list is the
 *  flat pre-#3368 list, never a broken tree. */
export interface SessionForkHost {
  /** Pointers from the open panes and the sessions log (`gatherForkPointers`). */
  pointers(): ForkPointer[];
  /** Session ids some record outside the CLI scan knows of — open panes, the
   *  sessions log — so a parent with no browser row is still KNOWN, not
   *  dangling. */
  known(): Iterable<string>;
  /** The name of the OPEN pane running this session, if one is. */
  openPaneName(sessionId: string): string | undefined;
  /** When the sessions log first recorded this session — a fork's fork time. */
  forkedAtMs(sessionId: string): number | undefined;
  /** Go to this session: focus its pane, or resume it if its pane is gone. */
  returnTo(sessionId: string): void;
  /** Follow each live keyed Antigravity pane's own record before the list is drawn
   *  (#3930). Optional, like every member here: without it the list shows each pane's
   *  stored id. It must not reject. */
  followLive?(): Promise<void>;
  /** Called after every refresh — main.ts re-derives the header crumbs off it. */
  refreshed?(): void;
}

/** Human "3h ago" / "just now" rendering for a `modified_ms` timestamp. Exported
 *  for the D2 dormant-card enrichment (#440, main.ts), which wants the identical
 *  age phrasing the sidebar itself uses for the same underlying timestamp. */
export function timeAgo(ms: number): string {
  const s = Math.max(0, (Date.now() - ms) / 1000);
  if (s < 60) return "just now";
  if (s < 3600) return `${Math.floor(s / 60)}m ago`;
  if (s < 86400) return `${Math.floor(s / 3600)}h ago`;
  if (s < 604800) return `${Math.floor(s / 86400)}d ago`;
  return new Date(ms).toLocaleDateString();
}

const shortPath = (p: string): string => p.replace(/^.*[\\/](?=[^\\/]+[\\/][^\\/]+$)/, "…\\");

export class SessionBrowser {
  /** THE PANEL BODY'S ONE SCROLL BOX (#2334). Every list this view renders is
   *  a child of this element, never of `this.el` directly: `this.el` is the
   *  tab body `leftpanel.ts` owns, a fixed-height flex column, and anything
   *  mounted straight into it grows with its content and is then simply clipped
   *  — which is what happened to a list mounted there until #2334. The chrome
   *  above it (heading, filter box) is fixed-height
   *  and belongs there; a LIST never does. `test/sessionsscroll.test.ts`
   *  default-denies anything else being appended to the body.
   *
   *  It has no width of its own and no transition, so it reaches no PTY resize
   *  (CLAUDE.md constraint 1). */
  private scrollEl: HTMLElement;
  private listEl: HTMLElement;
  /** The header of this PC's group (#3987). The local list is the group's body. */
  private localHeadEl: HTMLButtonElement;
  /** Whether the local scan has answered once. */
  private scanned = false;
  /** The machine groups (#3987), ABOVE the local list in the same scroll box: the local
   *  list is hundreds of rows, and anything under it is never seen. */
  private remoteEl: HTMLElement;
  private remote: RemoteSessionsView | null;
  private searchEl: HTMLInputElement;
  /** The app's single session list (#493) — not a private copy. Every other
   *  consumer of the scan (main.ts's group-restore resumability check, the #440
   *  reconciler) goes through this same store, so no two of them can have a scan
   *  in flight at once. */
  private store = new SessionStore(listSessions);
  /** Single-flight guard (rev-9 review): the boot-time prefetch and a human
   *  opening the sidebar before it resolves must not run two concurrent
   *  `listSessions()` scans — the exact I/O the prefetch
   *  exists to front-load, doubled. Same mechanism IssuesView uses for its
   *  refresh loop; reused rather than a second de-dup scheme. This stays HERE
   *  and not in `SessionStore` (#493): the store's job is "never two scans at
   *  once", while this gate also covers the render, and owes a dropped caller its one trailing re-run. */
  private refreshGate = new RefreshGate();
  /** Parents whose forks the human expanded (#3368). In memory and per window,
   *  a reading state, not a setting. Collapsed is the
   *  default so a session forked five times is one row until asked. */
  private expandedForks = new Set<string>();

  constructor(
    private el: HTMLElement,
    private onRestore: (session: SessionInfo) => void,
    /** Orrerix's own sessions log (#2116 slice E2) — the recorded pane name and
     *  the note count on each row, and the way into that session's notes.
     *  Optional so a caller that only wants the session list (and the tests)
     *  need not supply one; without it a row is exactly the pre-#2116 row. */
    private notes?: SessionNotesHost,
    /** The fork tree (#3368). Optional, for the reason the sessions log above is. */
    private forks?: SessionForkHost,
    /** The remote section (#3987). Without it the panel lists this PC only. */
    remoteHost?: RemoteSectionHost
  ) {
    const head = document.createElement("div");
    head.className = "sessions-head";
    const title = document.createElement("h2");
    title.textContent = "Sessions";
    const refresh = document.createElement("button");
    refresh.className = "bar-btn";
    refresh.textContent = "↻";
    refresh.title = "Refresh";
    refresh.addEventListener("click", () => {
      void this.refresh();
      this.remote?.refresh(true);
    });
    head.append(title, refresh);

    this.searchEl = document.createElement("input");
    this.searchEl.className = "sessions-search";
    this.searchEl.placeholder = "Filter sessions…";
    this.searchEl.addEventListener("input", () => this.render());

    this.listEl = document.createElement("div");
    this.listEl.className = "sessions-list";

    // The panel's fixed-width inner column belongs to `leftpanel.ts` as of
    // #2122 slice B: this class is handed a BODY inside it and appends its own
    // content there. It used to build `.sessions-inner` itself, which is what
    // made the browser and the panel one thing — they are two now, and only
    // the panel's own open/close moves a column (CLAUDE.md constraint 1).

    // ONE SCROLL BOX FOR THE WHOLE LIST (#2334): only the heading and the filter
    // box stay put. Before this the lists were direct children of the body, so a
    // list above `.sessions-list` could not be reached at all once it outgrew the
    // panel.
    this.scrollEl = document.createElement("div");
    this.scrollEl.className = "sessions-scroll";
    this.remoteEl = document.createElement("div");
    this.remoteEl.className = "sessions-remote";
    this.remote = remoteHost ? new RemoteSessionsView(this.remoteEl, remoteHost, timeAgo) : null;
    this.localHeadEl = document.createElement("button");
    this.localHeadEl.className = "sessions-group-head";
    this.localHeadEl.addEventListener("click", () => {
      toggleGroup(LOCAL_GROUP);
      this.render();
    });
    this.paintLocalHead(null);
    this.scrollEl.append(this.remoteEl, this.localHeadEl, this.listEl);

    this.el.append(head, this.searchEl, this.scrollEl);

    // A note added or deleted anywhere — this list, a pane's own header — moves
    // the chip on every row that shows that session, and a rename moves the
    // pane-name line. Re-render off the store's own event rather than polling.
    //
    // SKIPPED WHILE THE TAB IS NOT THE VISIBLE ONE. `this.el` is the panel body
    // `leftpanel.ts` hides, and its `onShow` calls `refresh()`, which renders —
    // so a change that lands while the human is looking at the Agents tab (or
    // has the panel shut) is picked up the moment they come back, and a pane
    // rename does not rebuild a list nobody is reading. Never a width change
    // either way: this replaces the children of a list inside the fixed-width
    // `.sessions-inner` column, so it reaches no PTY resize (constraint 1).
    this.notes?.onChange(() => {
      if (!this.el.hidden) this.render();
    });
  }

  /** Draw this PC's group header, and show or hide its list. */
  private paintLocalHead(count: number | null): void {
    const open = groupOpen(collapsedGroups(), LOCAL_GROUP, this.searchEl.value);
    const state = this.scanned ? "" : "listing…";
    paintGroupHead(this.localHeadEl, { name: "This PC", count, state, open });
    this.listEl.hidden = !open;
  }

  /** List the saved machines again (#3987). The panel calls this when the Sessions
   *  tab becomes the visible one. Never from `refresh()`: that runs off timers and
   *  boot, and each listing is a login to every machine. */
  showRemote(): void {
    this.remote?.refresh(false);
  }

  /** Put the cursor in the filter box. The panel calls this when the Sessions
   *  tab becomes the visible one — the moment the old `toggle()` did it. */
  focusSearch(): void {
    this.searchEl.focus();
  }

  /** The last-fetched session list, without triggering a scan (#440). The
   *  session-id reconciler (main.ts) reuses this — and this class's own
   *  single-flight `refresh()` when it needs a fresh read — instead of
   *  running a second `listSessions()` scan of its own (#342: that scan is
   *  real I/O, and the whole point of the boot prefetch this class already
   *  does is to front-load it once). Empty before the first `refresh()`
   *  resolves. */
  get cached(): readonly SessionInfo[] {
    return this.store.cached;
  }

  /** The session list for a consumer that needs the DATA, not freshness (#493):
   *  reuses the boot prefetch's result, or joins it if it's still running, and
   *  only scans when neither can answer. main.ts's group-restore resumability
   *  check calls this — it used to call `listSessions()` directly, which is what
   *  made a restore click issue a second concurrent full scan and then wait on
   *  it. Rejects if the underlying scan failed rather than caching that failure
   *  as an empty success, so the next caller retries; the call site's own
   *  empty-vs-error handling is unchanged (main.ts's pre-existing `seenAny`
   *  guard treats a successful empty list and a rejection ALIKE — see
   *  docs/design/session-index.md). */
  ensureLoaded(): Promise<readonly SessionInfo[]> {
    return this.store.ensureLoaded();
  }

  /** The fork index over everything this window knows (#3368): the host's
   *  pointers (open panes, the sessions log) and every session any of them — or
   *  the CLI scan — has a record of. Derived on
   *  every call; there is nothing to keep in step. */
  forkIndex(): ForkIndex {
    const pointers = this.forks?.pointers() ?? [];
    const known = [...this.store.cached.map((s) => s.id), ...(this.forks?.known() ?? [])];
    return buildForkIndex(pointers, known);
  }

  /** What a session is called, by the one rule (`sessionDisplayName`). */
  sessionName(sessionId: string): string {
    return sessionDisplayName(sessionId, {
      paneName: (id) => this.forks?.openPaneName(id),
      loggedName: (id) => this.notes?.paneName(id),
      title: (id) => this.store.cached.find((s) => s.id === id)?.title,
    });
  }

  async refresh(): Promise<void> {
    // Single-flight, loss-safe (rev-9 review, mirrors IssuesView.refresh):
    // a call arriving while one is already in flight (the boot prefetch
    // racing a human's click, or a rapid double-toggle) is coalesced into
    // one trailing re-run rather than starting a second concurrent scan —
    // any number of dropped calls still end in exactly one fresh fetch.
    if (!this.refreshGate.begin()) return;
    try {
      // #3930: the live panes' records first, so the rows and the fork tree name the
      // conversation each pane is on now.
      await (this.forks?.followLive?.() ?? Promise.resolve());
      await Promise.all([
        this.store.refresh(),
        // The sessions log (#2116), so the first render already knows whether
        // it can state a count. Without this the store is read lazily — the
        // first thing to open the overlay — and every chip would sit in its
        // "the notes file has not been read" state until then. Best-effort: a
        // rejected read leaves `loaded` false, which the chip states honestly
        // rather than as a zero.
        this.notes?.ensureLoaded().catch(() => false) ?? Promise.resolve(false),
      ]);
      this.scanned = true;
      this.render();
      this.forks?.refreshed?.();
    } finally {
      if (this.refreshGate.end()) void this.refresh();
    }
  }

  private render(): void {
    // Read BEFORE anything is replaced (#2319 review round 1): once
    // `replaceChildren` has run, the element the human was standing on is gone
    // and `document.activeElement` is `<body>`, which cannot be told apart from
    // "focus was never in this list".
    const held = this.heldRowFocus();
    const q = this.searchEl.value.trim().toLowerCase();
    this.remote?.render(q);
    const shown = this.store.cached.filter((s) => sessionMatchesQuery(s, q));
    this.paintLocalHead(this.scanned ? shown.length : null);

    this.listEl.replaceChildren();
    if (shown.length === 0) {
      const empty = document.createElement("div");
      empty.className = "sessions-empty";
      empty.textContent = q ? "No sessions match." : "No sessions found on this machine.";
      this.listEl.appendChild(empty);
      // Not an early return any more: the human may have been standing on a
      // row that this very render removed, and an empty list is the case where
      // there is most certainly nothing left under them.
      this.applyRowFocus(refocusAfterRender(held, []), new Map());
      return;
    }

    /** The rows this render built, keyed by session id — what the focus handoff
     *  resolves its target against. */
    const built = new Map<string, { item: HTMLElement; chip: HTMLElement | null }>();
    // #3368: the list as a fork tree. `forkTreeRows` keeps display order and
    // only nests a fork under a parent that is itself in the list; a typed
    // filter expands everything, so a fork the human searched for is never
    // behind a collapsed parent. Without a host it is the flat list.
    const index = this.forks ? this.forkIndex() : null;
    const byId = new Map(shown.map((s) => [s.id, s]));
    const rows = index
      ? forkTreeRows(
          shown.map((s) => s.id),
          index,
          this.expandedForks,
          q !== ""
        )
      : shown.map((s) => ({ id: s.id, depth: 0, forks: 0, expanded: false }));
    for (const treeRow of rows) {
      const s = byId.get(treeRow.id)!;
      // A ROW IS A WRAPPER, NOT A BUTTON (#2116 slice E2). The restore action
      // and the notes chip are two independent actions on one row, so they are
      // two sibling `<button>`s inside a plain div — never a button nested in a
      // button, which is invalid HTML and leaves a keyboard user with a control
      // they cannot reach separately. The row's hover/press feedback moved onto
      // this wrapper for the same reason: hovering either half now lifts the
      // whole row once, rather than the item alone or twice over.
      const row = document.createElement("div");
      row.className = "session-row";
      // What the focus handoff below keys on. The session id and not the
      // position: this list is re-sorted on every refresh, so an index would
      // land the human on whichever row happened to move into their slot.
      row.dataset.sessionId = s.id;
      // Indentation is a CSS custom property on the row, never a width anyone
      // measures: the list is inside the panel's fixed-width column, so a deep
      // tree ellipsises its text rather than moving a column (constraint 1).
      if (treeRow.depth > 0) {
        row.classList.add("session-fork-child");
        row.style.setProperty("--fork-depth", String(Math.min(treeRow.depth, 4)));
      }

      const item = document.createElement("button");
      item.className = "session-item";
      item.title = `${s.resume_command}\nin ${s.cwd || "(unknown cwd)"}`;

      const top = document.createElement("div");
      top.className = "session-top";
      const badge = document.createElement("span");
      badge.className = `session-badge ${s.source}`;
      badge.textContent = sessionBadgeLabel(s.source);
      const title = document.createElement("span");
      title.className = "session-title";
      title.textContent = s.title;
      top.append(badge, title);

      // The name the human gave the pane (#2116). `paneNameLine` decides when
      // one is worth a second line — the fallback IS the title the row already
      // shows, never a placeholder — so a `null` here renders nothing at all.
      const paneName = paneNameLine(this.notes?.paneName(s.id), s.title, s.source);
      const paneNameEl = paneName ? document.createElement("div") : null;
      if (paneNameEl) {
        paneNameEl.className = "session-pane-name";
        paneNameEl.textContent = paneName!;
        paneNameEl.title = `You called this pane “${paneName!}”`;
      }

      const meta = document.createElement("div");
      meta.className = "session-meta";
      const cwd = document.createElement("span");
      cwd.className = "cwd";
      cwd.textContent = shortPath(s.cwd || "");
      const when = document.createElement("span");
      when.className = "when";
      when.textContent = timeAgo(s.modified_ms);
      meta.append(cwd, when);

      // "↳ fork of <parent> · forked 3h ago" (#3368), on every fork row —
      // nested or not, since a fork at the top level (its parent filtered out,
      // or hidden with the delegates) is exactly the one whose parent you
      // cannot see beside it.
      const link = index ? parentLink(index, s.id) : null;
      const forkLine = link ? this.forkLineEl(s.id, link) : null;

      item.append(top);
      if (forkLine) item.append(forkLine);
      if (paneNameEl) item.append(paneNameEl);
      item.append(meta);
      item.addEventListener("click", () => this.onRestore(s));
      row.appendChild(item);
      if (treeRow.forks > 0) row.appendChild(this.forksToggleEl(s.id, treeRow.forks, treeRow.expanded, q !== ""));
      if (link?.kind === "known") row.appendChild(this.returnToParentEl(link.parent));
      // The overlay is titled with what the human called the pane when there is
      // one worth showing, and with the transcript title otherwise — the same
      // fallback the line itself uses, so the row and the dialog cannot
      // disagree about what this session is called.
      const chip = this.notes ? this.notesChipEl(s, paneName ?? s.title) : null;
      if (chip) row.appendChild(chip);
      this.listEl.appendChild(row);
      built.set(s.id, { item, chip });
    }

    this.applyRowFocus(refocusAfterRender(held, [...built.keys()]), built);
  }

  /** The "fork of …" line inside a fork row's restore button (#3368). Text
   *  only — it is inside a `<button>`, so it can carry no control of its own;
   *  the return action is the row's sibling button (`returnToParentEl`). */
  private forkLineEl(id: string, link: NonNullable<ParentLink>): HTMLElement {
    const el = document.createElement("div");
    el.className = "session-fork-line";
    const at = this.forks?.forkedAtMs(id);
    const when = at ? ` · forked ${timeAgo(at)}` : "";
    if (link.kind === "known") {
      const name = this.sessionName(link.parent);
      el.textContent = `↳ fork of ${name}${when}`;
      el.title = `Forked from “${name}”${at ? ` on ${new Date(at).toLocaleString()}` : ""}`;
    } else if (link.kind === "dangling") {
      // The dangling-parent rule: the chain stops here and SAYS so — never a
      // row that silently looks like the start of its own conversation.
      el.textContent = `↳ fork of session ${link.parent.slice(0, 8)} — no longer on record${when}`;
      el.title = `Forked from session ${link.parent}, which orrerix no longer has any record of (its transcript was removed, or its record aged out).`;
      el.classList.add("dangling");
    } else {
      el.textContent = "↳ fork lineage loops — not followed";
      el.title = `This session's recorded parents lead back to itself (at ${link.parent}), which a fork cannot do; orrerix refuses to follow it.`;
      el.classList.add("dangling");
    }
    return el;
  }

  /** "Show forks" on a parent row (#3368) — a sibling button, never nested in
   *  the restore button. While a filter is typed every fork is already shown
   *  and the toggle says so rather than pretending to collapse. */
  private forksToggleEl(id: string, count: number, expanded: boolean, forced: boolean): HTMLButtonElement {
    const b = document.createElement("button");
    b.className = "session-forks-toggle";
    b.type = "button";
    b.classList.toggle("open", expanded);
    b.textContent = `${expanded ? "▾" : "▸"} ${count}`;
    const noun = count === 1 ? "fork" : "forks";
    const label = forced
      ? `${count} ${noun} shown (a filter is typed)`
      : expanded
        ? `Hide ${count} ${noun}`
        : `Show ${count} ${noun}`;
    b.title = label;
    b.setAttribute("aria-label", label);
    b.setAttribute("aria-expanded", expanded ? "true" : "false");
    b.disabled = forced;
    b.addEventListener("click", () => {
      if (this.expandedForks.has(id)) this.expandedForks.delete(id);
      else this.expandedForks.add(id);
      this.render();
    });
    return b;
  }

  /** "Return to parent" on a fork row (#3368): the host focuses the parent's
   *  pane, or resumes it from this list when its pane is gone. */
  private returnToParentEl(parent: string): HTMLButtonElement {
    const b = document.createElement("button");
    b.className = "session-return";
    b.type = "button";
    b.textContent = "↰";
    const label = `Return to “${this.sessionName(parent)}” — its pane, or resume it if the pane is gone`;
    b.title = label;
    b.setAttribute("aria-label", label);
    b.addEventListener("click", () => this.forks?.returnTo(parent));
    return b;
  }

  /** Which row control the keyboard is standing on right now, or `null` when
   *  focus is anywhere else — including a terminal, which is where it usually
   *  is when a store change fires this render.
   *
   *  Read off the DOM because that is the only place the answer lives; the
   *  DECISION it feeds is pure and tested (`refocusAfterRender`). */
  private heldRowFocus(): { sessionId: string; control: SessionRowControl } | null {
    const active = document.activeElement;
    if (!(active instanceof HTMLElement) || !this.listEl.contains(active)) return null;
    const sessionId = active.closest<HTMLElement>(".session-row")?.dataset.sessionId;
    if (!sessionId) return null;
    return {
      sessionId,
      // `closest`, not `classList`: the chip holds a glyph and a count span, so
      // a focus that ever lands on a descendant must still read as the chip
      // rather than silently falling through to the restore button.
      control: active.closest(".session-notes") ? "notes" : "item",
    };
  }

  /** Put focus where `refocusAfterRender` decided, on the freshly built rows.
   *
   *  The pure half decides from ids alone, so the one thing left here is that a
   *  control it names can be ABSENT: a row has no chip when this browser was
   *  built without a notes host. Falling back to that row's restore button, and
   *  then to the search box, means every branch lands somewhere real — the
   *  whole point is that focus never ends up on `<body>`. */
  private applyRowFocus(
    target: SessionFocusTarget,
    rows: Map<string, { item: HTMLElement; chip: HTMLElement | null }>
  ): void {
    if (target.kind === "none") return;
    if (target.kind === "search") {
      this.searchEl.focus();
      return;
    }
    const els = rows.get(target.sessionId);
    const wanted = target.control === "notes" ? els?.chip : els?.item;
    (wanted ?? els?.item ?? this.searchEl).focus();
  }

  /** The notes chip on a session row (#2116 slice E2): the count, and the way
   *  into that session's notes.
   *
   *  RENDERED ON EVERY ROW, including a session with no notes and one whose
   *  count cannot be read. The acceptance criterion asks for "a way to open
   *  that session's notes", and a chip that appeared only once notes existed
   *  would be a way to read them and no way to write the first one.
   *  `notesChipLabel` owns what it SAYS in each of those three states. */
  private notesChipEl(session: SessionInfo, dialogTitle: string): HTMLButtonElement {
    const notes = this.notes!;
    const label = notesChipLabel(notes.notesCount(session.id), notes.loaded);
    const chip = document.createElement("button");
    chip.className = "session-notes";
    chip.type = "button";
    chip.classList.toggle("has-notes", label.hasNotes);
    // The glyph first, then the count: `innerHTML` REPLACES, so appending the
    // count before it would silently drop the number.
    chip.innerHTML = NOTES_ICON;
    if (label.text) {
      const count = document.createElement("span");
      count.className = "session-notes-count";
      count.textContent = label.text;
      chip.appendChild(count);
    }
    chip.title = label.title;
    // The glyph carries no text, so a screen reader would otherwise announce an
    // unlabelled button on every row. Same sentence as the tooltip.
    chip.setAttribute("aria-label", label.title);
    chip.addEventListener("click", () => {
      void notes.openNotes(session, dialogTitle).then(() => {
        // Hand focus back to somewhere that survives a re-render. The row this
        // chip lives on may not exist any more — adding a note fires the store
        // event that rebuilds the list — so the search box is the panel's own
        // home position, and it is where a keyboard user came from. Only while
        // this tab is still the visible one: stealing focus out of a terminal
        // the human went back to would be worse than losing it.
        if (!this.el.hidden) this.searchEl.focus();
      });
    });
    return chip;
  }
}
