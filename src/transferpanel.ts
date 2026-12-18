// One side of the file transfer view (#3962): a path bar, a list of rows and a status line.
// DOM glue, hand-validated like the other panes' views; every rule it applies is in the pure
// `transfermodel.ts`. The panel is generic over the kind of path it holds (`LocalPath` or
// `RemotePath`), so the local panel cannot be handed a remote path and the other way round.
//
// WHAT IT DOES NOT DO. It copies nothing: the view above it owns the plan, the confirmation and
// the jobs. It reads folders through a `PanelSource` (a local one over the file manager
// commands, a remote one over the machine's background session) and shows what they say.
//
// DRAGGING USES THE MOUSE EVENTS OF `startDragSession`, not HTML5 drag and drop: the window
// turns on Tauri's file-drop handling, which disables HTML5 drag and drop inside the webview.

import { fileIconSvg, folderIconSvg } from "./fileicons";
import { startDragSession } from "./dragsession";
import {
  applyClick,
  EMPTY_SELECTION,
  formatBytes,
  formatModified,
  listingStatus,
  pruneSelection,
  selectAll,
  visibleRows,
  type PanelEntry,
  type SelectionState,
} from "./transfermodel.ts";

/** What a source answers for a folder. A failure carries a sentence for the status line. */
export type OpenResult<P extends string> =
  | { ok: true; path: P; entries: PanelEntry[]; capped: boolean }
  | { ok: false; message: string };

/** Where a panel's folders come from. `P` is the path type of its side. */
export interface PanelSource<P extends string> {
  /** Read the folder `target` names (an absolute path, `~`, or a typed one the model resolved). */
  open(target: string): Promise<OpenResult<P>>;
  /** What to open to go up from `path`, or null at the top. */
  parentTarget(path: P): string | null;
  /** What to open for the entry `name` of `path`, or null when the name is not plain. */
  childTarget(path: P, name: string): string | null;
  /** What to open for the text typed in the path bar, or null when it cannot be opened. */
  typedTarget(text: string, current: P | null): string | null;
}

export interface PanelHost {
  /** The human asked to make a folder named `name` in the panel's current folder. */
  onNewFolder(name: string): void;
  /** A drag that began on this panel ended at `x`,`y`. The view decides where it landed. */
  onDragEnd(x: number, y: number): void;
  /** A drag that began on this panel is over `x`,`y`: the view lights the other panel. */
  onDragOver(x: number, y: number): void;
  /** The selection changed (the view enables its copy buttons from it). */
  onSelection(): void;
  /** A folder was read and is now the one shown. */
  onOpened(path: string): void;
}

function h<K extends keyof HTMLElementTagNameMap>(tag: K, className?: string, text?: string): HTMLElementTagNameMap[K] {
  const e = document.createElement(tag);
  if (className) e.className = className;
  if (text !== undefined) e.textContent = text;
  return e;
}

/** The mouse must move this far (CSS px) before a press on a row becomes a drag. */
const DRAG_THRESHOLD_PX = 5;

export class TransferPanel<P extends string> {
  readonly el: HTMLElement;
  private readonly source: PanelSource<P>;
  private readonly host: PanelHost;
  private readonly titleEl: HTMLElement;
  private readonly upBtn: HTMLButtonElement;
  private readonly pathInput: HTMLInputElement;
  private readonly refreshBtn: HTMLButtonElement;
  private readonly newBtn: HTMLButtonElement;
  private readonly hiddenBtn: HTMLButtonElement;
  private readonly newRow: HTMLElement;
  private readonly newInput: HTMLInputElement;
  private readonly listEl: HTMLElement;
  private readonly footEl: HTMLElement;
  private currentPath: P | null = null;
  private all: PanelEntry[] = [];
  private shown: PanelEntry[] = [];
  private capped = false;
  private showHidden = false;
  private selection: SelectionState = EMPTY_SELECTION;
  private rowEls = new Map<string, HTMLElement>();
  private seq = 0;
  private disposed = false;
  private message: string | null = null;
  private dragGhost: HTMLElement | null = null;
  private readonly maxEntries: number;

  constructor(source: PanelSource<P>, host: PanelHost, label: string, side: "local" | "remote", maxEntries: number) {
    this.source = source;
    this.host = host;
    this.maxEntries = maxEntries;
    this.el = h("section", `xfer-panel xfer-${side}`);
    this.el.dataset.side = side;
    this.titleEl = h("div", "xfer-panel-title", label);

    this.upBtn = h("button", "pane-btn xfer-up", "↑");
    this.upBtn.title = "Up one folder (Backspace)";
    this.upBtn.addEventListener("click", () => this.goUp());
    this.pathInput = h("input", "xfer-path");
    this.pathInput.type = "text";
    this.pathInput.spellcheck = false;
    this.pathInput.setAttribute("autocomplete", "off");
    this.pathInput.setAttribute("aria-label", `${label} folder`);
    this.pathInput.addEventListener("keydown", (e) => {
      e.stopPropagation();
      if (e.key === "Enter") {
        e.preventDefault();
        this.openTyped();
      } else if (e.key === "Escape") {
        this.pathInput.value = this.currentPath ?? "";
        this.listEl.focus();
      }
    });
    this.refreshBtn = h("button", "pane-btn xfer-refresh", "↻");
    this.refreshBtn.title = "Read this folder again (F5)";
    this.refreshBtn.addEventListener("click", () => void this.refresh());
    this.newBtn = h("button", "pane-btn xfer-new", "＋");
    this.newBtn.title = "New folder";
    this.newBtn.addEventListener("click", () => this.beginNewFolder());
    this.hiddenBtn = h("button", "pane-btn xfer-hidden-toggle", ".*");
    this.hiddenBtn.title = "Show hidden items";
    this.hiddenBtn.addEventListener("click", () => {
      this.showHidden = !this.showHidden;
      this.hiddenBtn.classList.toggle("active", this.showHidden);
      this.hiddenBtn.title = this.showHidden ? "Hide hidden items" : "Show hidden items";
      this.render();
    });
    const bar = h("div", "xfer-bar");
    bar.append(this.upBtn, this.pathInput, this.refreshBtn, this.newBtn, this.hiddenBtn);

    this.newRow = h("div", "xfer-newrow");
    this.newRow.hidden = true;
    this.newInput = h("input", "xfer-newname");
    this.newInput.type = "text";
    this.newInput.placeholder = "New folder name";
    this.newInput.spellcheck = false;
    this.newInput.addEventListener("keydown", (e) => {
      e.stopPropagation();
      if (e.key === "Enter") {
        e.preventDefault();
        this.commitNewFolder();
      } else if (e.key === "Escape") {
        this.endNewFolder();
      }
    });
    this.newRow.append(h("span", "xfer-newicon", "＋"), this.newInput);

    const cols = h("div", "xfer-cols");
    cols.append(h("span", "xfer-col-name", "Name"), h("span", "xfer-col-size", "Size"), h("span", "xfer-col-time", "Modified"));

    this.listEl = h("div", "xfer-list");
    this.listEl.tabIndex = 0;
    this.listEl.setAttribute("role", "listbox");
    this.listEl.setAttribute("aria-multiselectable", "true");
    this.listEl.addEventListener("keydown", (e) => this.handleKey(e));
    this.footEl = h("div", "xfer-foot");
    this.el.append(this.titleEl, bar, this.newRow, cols, this.listEl, this.footEl);
    this.render();
  }

  // ---- what the view reads -------------------------------------------------

  /** The folder shown, or null before the first listing. */
  get path(): P | null {
    return this.currentPath;
  }

  /** Every entry of the folder (hidden ones too), as last read. */
  get entries(): readonly PanelEntry[] {
    return this.all;
  }

  /** Whether the list was cut at the entry cap. */
  get isCapped(): boolean {
    return this.capped;
  }

  get selected(): ReadonlySet<string> {
    return this.selection.selected;
  }

  setTitle(label: string): void {
    this.titleEl.textContent = label;
  }

  /** Light the panel as the place a drag would land. */
  setDropTarget(on: boolean): void {
    this.el.classList.toggle("drop-target", on);
  }

  /** The bounding box, for a drop's hit test. */
  rect(): DOMRect {
    return this.el.getBoundingClientRect();
  }

  focusList(): void {
    this.listEl.focus();
  }

  dispose(): void {
    this.disposed = true;
    this.seq++;
    this.endDragGhost();
  }

  // ---- opening folders -----------------------------------------------------

  /** Open `target` (see `PanelSource.open`). A newer call makes an older, slower answer stale.
   *  A move to another folder clears the selection once the folder is read; a failed move leaves
   *  it. `keepSelection` keeps the names that are still there (a refresh). */
  async open(target: string, keepSelection = false): Promise<boolean> {
    const mine = ++this.seq;
    this.message = null;
    this.footEl.textContent = "Reading…";
    this.el.classList.add("loading");
    let result: OpenResult<P>;
    try {
      result = await this.source.open(target);
    } catch {
      result = { ok: false, message: "That folder could not be read." };
    }
    if (this.disposed || mine !== this.seq) return false;
    this.el.classList.remove("loading");
    if (!result.ok) {
      // The folder on show stays; only the line under the list says why the move failed.
      this.message = result.message;
      this.pathInput.value = this.currentPath ?? "";
      this.render();
      return false;
    }
    this.currentPath = result.path;
    this.all = result.entries;
    this.capped = result.capped;
    this.pathInput.value = result.path;
    const order = visibleRows(this.all, this.showHidden).map((e) => e.name);
    this.selection = keepSelection ? pruneSelection(this.selection, order) : EMPTY_SELECTION;
    this.render();
    this.host.onOpened(result.path);
    this.host.onSelection();
    return true;
  }

  /** Read the folder on show again, keeping the selection of the names still there. */
  async refresh(): Promise<void> {
    if (this.currentPath === null) return;
    await this.open(this.currentPath, true);
  }

  private goUp(): void {
    if (this.currentPath === null) return;
    const target = this.source.parentTarget(this.currentPath);
    if (target !== null) void this.open(target);
  }

  private openTyped(): void {
    const target = this.source.typedTarget(this.pathInput.value, this.currentPath);
    if (target === null) {
      this.message = "That is not a folder path.";
      this.render();
      return;
    }
    void this.open(target).then((ok) => {
      if (ok) this.listEl.focus();
    });
  }

  private openEntry(entry: PanelEntry): void {
    if (this.currentPath === null) return;
    // A link may point at a folder; the machine says whether it does. A file does nothing.
    if (entry.kind !== "dir" && entry.kind !== "link") return;
    const target = this.source.childTarget(this.currentPath, entry.name);
    if (target === null) return;
    void this.open(target);
  }

  // ---- new folder ------------------------------------------------------------

  private beginNewFolder(): void {
    if (this.currentPath === null) return;
    this.newRow.hidden = false;
    this.newInput.value = "";
    this.newInput.focus();
  }

  private endNewFolder(): void {
    this.newRow.hidden = true;
    this.listEl.focus();
  }

  private commitNewFolder(): void {
    const name = this.newInput.value.trim();
    if (name === "") return;
    this.endNewFolder();
    this.host.onNewFolder(name);
  }

  /** Say something under the list (a refusal or a failure of the view's own). */
  say(message: string | null): void {
    this.message = message;
    this.render();
  }

  // ---- keys --------------------------------------------------------------------

  private handleKey(e: KeyboardEvent): void {
    const order = this.shown.map((x) => x.name);
    const mods = { ctrl: e.ctrlKey || e.metaKey, shift: e.shiftKey };
    if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === "a") {
      e.preventDefault();
      e.stopPropagation();
      this.selection = selectAll(order);
      this.syncSelection();
      return;
    }
    if (e.altKey) return; // Alt chords belong to the app's shortcuts
    // A key this list uses is kept from the app's handlers. One it does not use, and Escape with
    // nothing selected, bubble up: the view closes on Escape.
    let handled = true;
    switch (e.key) {
      case "ArrowDown":
      case "ArrowUp": {
        e.preventDefault();
        if (order.length === 0) return;
        const from = this.selection.anchor === null ? -1 : order.indexOf(this.selection.anchor);
        const at = e.key === "ArrowDown" ? Math.min(order.length - 1, from + 1) : Math.max(0, from < 0 ? 0 : from - 1);
        this.selection = applyClick(this.selection, order, order[at], { ctrl: false, shift: mods.shift && from >= 0 });
        this.syncSelection();
        this.rowEls.get(order[at])?.scrollIntoView({ block: "nearest" });
        break;
      }
      case "Enter": {
        const only = this.shown.filter((x) => this.selection.selected.has(x.name));
        if (only.length === 1) {
          e.preventDefault();
          this.openEntry(only[0]);
        } else {
          handled = false;
        }
        break;
      }
      case "Backspace":
        e.preventDefault();
        this.goUp();
        break;
      case "F5":
        e.preventDefault();
        void this.refresh();
        break;
      case "Escape":
        if (this.selection.selected.size > 0) {
          this.selection = EMPTY_SELECTION;
          this.syncSelection();
        } else {
          handled = false;
        }
        break;
      default:
        handled = false;
    }
    if (handled) e.stopPropagation();
  }

  // ---- drawing ---------------------------------------------------------------

  private syncSelection(): void {
    for (const [name, row] of this.rowEls) {
      const on = this.selection.selected.has(name);
      row.classList.toggle("selected", on);
      row.setAttribute("aria-selected", on ? "true" : "false");
    }
    this.host.onSelection();
  }

  private render(): void {
    this.shown = visibleRows(this.all, this.showHidden);
    this.upBtn.disabled = this.currentPath === null || this.source.parentTarget(this.currentPath) === null;
    this.newBtn.disabled = this.currentPath === null;
    this.refreshBtn.disabled = this.currentPath === null;
    this.listEl.replaceChildren();
    this.rowEls.clear();
    const frag = document.createDocumentFragment();
    for (const entry of this.shown) frag.append(this.makeRow(entry));
    this.listEl.append(frag);
    const hiddenCount = this.all.length - this.shown.length;
    this.footEl.textContent = this.message ?? (this.currentPath === null ? "" : listingStatus(this.shown.length, hiddenCount, this.capped, this.maxEntries));
    this.footEl.classList.toggle("error", this.message !== null);
  }

  private makeRow(entry: PanelEntry): HTMLElement {
    const row = h("div", `xfer-row ${entry.kind}${entry.hidden ? " hidden-entry" : ""}`);
    row.dataset.name = entry.name;
    row.setAttribute("role", "option");
    const on = this.selection.selected.has(entry.name);
    row.classList.toggle("selected", on);
    row.setAttribute("aria-selected", on ? "true" : "false");
    const icon = h("span", "xfer-icon");
    icon.innerHTML = entry.kind === "dir" ? folderIconSvg(false) : fileIconSvg(entry.name);
    const name = h("span", "xfer-name", entry.name);
    name.title = entry.kind === "link" ? `${entry.name} (a link: not copied)` : entry.name;
    const size = h("span", "xfer-size", entry.kind === "file" ? formatBytes(entry.size) : "");
    const time = h("span", "xfer-time", formatModified(entry.modifiedMs));
    row.append(icon, name, size, time);
    row.addEventListener("mousedown", (e) => this.onRowDown(e, entry));
    row.addEventListener("dblclick", () => this.openEntry(entry));
    this.rowEls.set(entry.name, row);
    return row;
  }

  // ---- click and drag -------------------------------------------------------------

  private onRowDown(e: MouseEvent, entry: PanelEntry): void {
    if (e.button !== 0) return;
    // No text selection, no native drag image; the list takes the focus by hand.
    e.preventDefault();
    this.listEl.focus();
    const order = this.shown.map((x) => x.name);
    const mods = { ctrl: e.ctrlKey || e.metaKey, shift: e.shiftKey };
    const wasSelected = this.selection.selected.has(entry.name);
    // A press on a row that is already selected keeps the whole selection, so it can be dragged.
    // If no drag follows, the release makes it a plain click.
    const deferred = wasSelected && !mods.ctrl && !mods.shift;
    if (!deferred) {
      this.selection = applyClick(this.selection, order, entry.name, mods);
      this.syncSelection();
    }
    const startX = e.clientX;
    const startY = e.clientY;
    let dragging = false;
    let lastX = startX;
    let lastY = startY;
    startDragSession({
      onMove: (m: MouseEvent) => {
        lastX = m.clientX;
        lastY = m.clientY;
        if (!dragging && Math.hypot(lastX - startX, lastY - startY) >= DRAG_THRESHOLD_PX) {
          dragging = this.beginDragGhost();
        }
        if (dragging) {
          this.moveDragGhost(lastX, lastY);
          this.host.onDragOver(lastX, lastY);
        }
      },
      onEnd: () => {
        if (dragging) {
          this.endDragGhost();
          this.host.onDragEnd(lastX, lastY);
        } else if (deferred) {
          this.selection = applyClick(this.selection, order, entry.name, { ctrl: false, shift: false });
          this.syncSelection();
        }
      },
    });
  }

  private beginDragGhost(): boolean {
    const count = this.selection.selected.size;
    if (count === 0) return false;
    const ghost = h("div", "xfer-drag-ghost", count === 1 ? [...this.selection.selected][0] : `${count} items`);
    document.body.append(ghost);
    this.dragGhost = ghost;
    this.el.classList.add("dragging-source");
    return true;
  }

  private moveDragGhost(x: number, y: number): void {
    if (this.dragGhost) this.dragGhost.style.transform = `translate(${x + 12}px, ${y + 12}px)`;
  }

  private endDragGhost(): void {
    this.dragGhost?.remove();
    this.dragGhost = null;
    this.el.classList.remove("dragging-source");
  }
}
