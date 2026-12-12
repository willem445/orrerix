// The folder browser of the Run on form (#3953): suggestions under the "Remote folder" field,
// read from the machine over its background ssh session. DOM glue; the rules (what to ask,
// how to filter, the debounce, the cache, newest-answer-wins) are pure and tested in
// `remoteprobemodel.ts`.
//
// Behaviour: focusing the field or typing asks the machine for the folder that holds what
// is typed (debounced, and cached for a few seconds, so typing within one folder asks once).
// Suggestions are click or Tab to accept: a click or Tab fills the field with the folder and
// a trailing slash, which asks for the next level. Arrow keys move, Escape closes. A machine
// that cannot be read shows nothing at all: no list, no message, no prompt.
//
// The text typed here is a REMOTE path. It goes to the machine as data (`ls-dirs`) and to the
// launch as the folder to `cd` into. It never reaches a local-path function.

import { acquireProbe, probeRead } from "./remoteprobe";
import {
  Debounce,
  LatestOnly,
  ListingCache,
  folderSuggestions,
  parseLsDirs,
  planFolderQuery,
} from "./remoteprobemodel";

/** Wait this long after the last keystroke before asking. */
export const FOLDER_DEBOUNCE_MS = 250;
/** A listing is reused this long. */
export const FOLDER_CACHE_MS = 20_000;
/** The deadline of one listing. A slow machine shows nothing rather than blocking. */
const LIST_MS = 8_000;

export class RemoteFolderBrowser {
  readonly list: HTMLElement;
  private release: (() => void) | null = null;
  private suggestions: string[] = [];
  private active = -1;
  private readonly latest = new LatestOnly();
  private readonly cache = new ListingCache(FOLDER_CACHE_MS);
  private readonly debounce = new Debounce(
    (fn, ms) => window.setTimeout(fn, ms),
    (h) => window.clearTimeout(h as number),
    FOLDER_DEBOUNCE_MS
  );

  constructor(
    private readonly input: HTMLInputElement,
    /** The picked machine's id, or null (This PC, or no machine). */
    private readonly machine: () => string | null
  ) {
    this.list = document.createElement("div");
    this.list.className = "remote-suggest";
    this.list.hidden = true;
    this.list.setAttribute("role", "listbox");
    input.setAttribute("autocomplete", "off");
    input.addEventListener("focus", () => this.onFocus());
    input.addEventListener("input", () => this.schedule());
    input.addEventListener("blur", () => this.onBlur());
    input.addEventListener("keydown", (e) => this.handleKeydown(e));
  }

  /** The machine changed (or was cleared): drop everything learned about the old one. */
  reset(): void {
    this.debounce.cancel();
    this.latest.cancel();
    this.cache.clear();
    this.dropHold();
    this.close();
  }

  private onFocus(): void {
    const id = this.machine();
    if (id === null) return;
    // Tied to the input: a form closed by Enter, a pane that went away or "Back to launcher"
    // removes it with no blur, and the hub's sweep then lets the machine go.
    if (!this.release) this.release = acquireProbe(id, () => this.input.isConnected);
    this.schedule();
  }

  private onBlur(): void {
    // A click on a suggestion fires mousedown first, which keeps focus (see `paint`), so a
    // blur here is the human leaving the field.
    this.debounce.cancel();
    this.latest.cancel();
    this.close();
    this.dropHold();
  }

  private dropHold(): void {
    this.release?.();
    this.release = null;
  }

  private schedule(): void {
    if (this.machine() === null) return;
    this.debounce.schedule(() => void this.refresh());
  }

  private async refresh(): Promise<void> {
    const id = this.machine();
    const query = planFolderQuery(this.input.value);
    if (id === null || query === null) return this.close();
    const ticket = this.latest.begin();
    let dirs = this.cache.get(id, query.parentArg, Date.now());
    if (dirs === null) {
      const r = await probeRead(id, "ls-dirs", query.parentArg, LIST_MS);
      if (!this.latest.isCurrent(ticket)) return;
      if (!r.ok) return this.close();
      dirs = parseLsDirs(r.lines).dirs;
      this.cache.set(id, query.parentArg, Date.now(), dirs);
    }
    this.suggestions = folderSuggestions(query, dirs).filter((s) => s !== this.input.value);
    this.paint();
  }

  private paint(): void {
    this.list.replaceChildren();
    this.active = -1;
    if (this.suggestions.length === 0) return this.close();
    for (const [i, path] of this.suggestions.entries()) {
      const item = document.createElement("button");
      item.type = "button";
      item.tabIndex = -1;
      item.setAttribute("role", "option");
      item.textContent = path;
      // mousedown, not click: the field keeps focus, so the list is not closed by the blur.
      item.addEventListener("mousedown", (e) => {
        e.preventDefault();
        this.accept(i);
      });
      this.list.append(item);
    }
    this.list.hidden = false;
  }

  private close(): void {
    this.suggestions = [];
    this.active = -1;
    this.list.hidden = true;
    this.list.replaceChildren();
  }

  private highlight(next: number): void {
    const items = [...this.list.children];
    this.active = next;
    items.forEach((el, i) => el.classList.toggle("active", i === next));
    items[next]?.scrollIntoView({ block: "nearest" });
  }

  private accept(i: number): void {
    const path = this.suggestions[i];
    if (path === undefined) return;
    this.input.value = path;
    this.input.dispatchEvent(new Event("input", { bubbles: true })); // asks for the next level
  }

  private handleKeydown(e: KeyboardEvent): void {
    if (this.list.hidden || this.suggestions.length === 0) return;
    const n = this.suggestions.length;
    if (e.key === "ArrowDown") {
      e.preventDefault();
      this.highlight((this.active + 1) % n);
    } else if (e.key === "ArrowUp") {
      e.preventDefault();
      this.highlight(this.active <= 0 ? n - 1 : this.active - 1);
    } else if (e.key === "Tab" && !e.shiftKey) {
      e.preventDefault();
      this.accept(this.active >= 0 ? this.active : 0);
    } else if (e.key === "Enter" && this.active >= 0) {
      e.preventDefault();
      this.accept(this.active);
    } else if (e.key === "Escape") {
      e.preventDefault();
      e.stopPropagation(); // the form's own Escape would close the whole dialog
      this.close();
    }
  }
}
