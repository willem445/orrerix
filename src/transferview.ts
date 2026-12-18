// The file transfer view of a remote pane (#3962): two panels side by side, this PC on the left
// and the machine on the right, buttons and drag to copy between them, and one row per job.
// DOM glue, hand-validated like the other pane views; the rules (what a copy moves, what it
// would replace, how a job reads) are in `transfermodel.ts` and tested there.
//
// AN OVERLAY, NEVER A RESIZE. It floats over the terminal like the git view and can be docked
// beside it through the embed registry (`paneviews.ts`). Nothing here touches the PTY.
//
// WHERE THE DATA COMES FROM. The local panel reads folders through the file manager commands.
// The remote panel reads them over the machine's background ssh session (`remoteprobe.ts`, the
// `ls` op): the view holds that session while it is open, and never prompts. Copies run in the
// backend (`remotexfer.rs`), which streams progress as events; the view keeps the jobs, so a
// job goes on, and its row updates, while the view is hidden.
//
// TWO KINDS OF PATH. The local panel holds `LocalPath`s and the remote panel `RemotePath`s. A
// remote path never reaches `cwdRaw`, `refreshDir`, `dirInfo`, `setGitWatch` or a local file
// API (`remotepanes.ts` has the rule): `test/transfermodel.test.ts` scans this file for them.

import { admitRoot } from "./fileapi";
import { fmErrorCode, fmList, fmNewFolder } from "./filemgr";
import { acquireProbe, hostArgsFor, probeRead } from "./remoteprobe";
import { MAX_LS_ENTRIES, parseLs } from "./remoteprobemodel.ts";
import {
  cancelXfer,
  nextXferId,
  onXferEvent,
  startDownload,
  startMkdir,
  startUpload,
  xferHome,
} from "./remotexfer";
import { sshProfilesStore } from "./sshstore";
import { onFileDrop, type UnlistenFn } from "./transport.ts";
import { TransferPanel, type OpenResult, type PanelSource } from "./transferpanel";
import {
  applyXferEvent,
  asLocalPath,
  asRemotePath,
  conflictQuestion,
  fromLocal,
  fromRemote,
  isActive,
  isPlainName,
  itemsLabel,
  jobStatusText,
  lastSegment,
  localFailureText,
  localJoin,
  localParent,
  localStartPath,
  namesToSend,
  newJob,
  planNote,
  planTransfer,
  progressFraction,
  pruneJobs,
  remoteChild,
  remoteFailureText,
  remoteParentArg,
  remoteStartArg,
  splitLocalPath,
  typedLocalPath,
  typedRemoteArg,
  type ConflictChoice,
  type Direction,
  type Job,
  type LocalPath,
  type PanelEntry,
  type RemotePath,
  type TransferPlan,
  type XferEventLike,
} from "./transfermodel.ts";

/** The deadline of one remote folder listing. */
const LS_TIMEOUT_MS = 12_000;

/** The last local folder of each machine, for this session: the next view of that machine opens
 *  there. Not saved: it is a convenience, and a stale folder on the next run is worse than home. */
const lastLocalFolder = new Map<string, LocalPath>();

export interface TransferHost {
  /** The pane's machine (its SSH profile id), or null. */
  machine(): string | null;
  /** The folder the pane's shell reported on the machine, or null when not known. */
  paneRemoteCwd(): string | null;
  onClose(): void;
  onEmbedMenu?(anchor: HTMLElement): void;
}

function h<K extends keyof HTMLElementTagNameMap>(tag: K, className?: string, text?: string): HTMLElementTagNameMap[K] {
  const e = document.createElement(tag);
  if (className) e.className = className;
  if (text !== undefined) e.textContent = text;
  return e;
}

/** What the confirmation bar asks and offers. */
interface Pending {
  question: string;
  hint: string | null;
  /** The buttons, left to right. `replace` is labelled `copyLabel` when there is no conflict. */
  choices: ("replace" | "skip" | "cancel")[];
  copyLabel: string;
  run: (choice: ConflictChoice) => void;
}

export class TransferView {
  readonly el: HTMLElement;
  private readonly host: TransferHost;
  private readonly titleEl: HTMLElement;
  private readonly embedBtn: HTMLButtonElement;
  private readonly closeBtn: HTMLButtonElement;
  private readonly local: TransferPanel<LocalPath>;
  private readonly remote: TransferPanel<RemotePath>;
  private readonly uploadBtn: HTMLButtonElement;
  private readonly downloadBtn: HTMLButtonElement;
  private readonly noticeEl: HTMLElement;
  private readonly confirmEl: HTMLElement;
  private readonly jobsEl: HTMLElement;
  private jobs: Job[] = [];
  private readonly jobEls = new Map<number, { root: HTMLElement; status: HTMLElement; fill: HTMLElement; btn: HTMLButtonElement }>();
  private pending: Pending | null = null;
  private started = false;
  private visible = false;
  private disposed = false;
  private release: (() => void) | null = null;
  private unlistenEvents: UnlistenFn | null = null;
  private unlistenDrop: UnlistenFn | null = null;

  constructor(host: TransferHost) {
    this.host = host;
    this.el = h("div", "pane-xfer");
    this.el.hidden = true;
    this.el.tabIndex = -1;

    this.titleEl = h("span", "xfer-title", "Files");
    this.embedBtn = h("button", "pane-btn embed", "⬒");
    this.embedBtn.addEventListener("click", () => this.host.onEmbedMenu?.(this.embedBtn));
    this.closeBtn = h("button", "pane-btn close", "✕");
    this.closeBtn.title = "Back to terminal (Esc)";
    this.closeBtn.addEventListener("click", () => this.host.onClose());
    const head = h("div", "xfer-head");
    head.append(this.titleEl, h("span", "xfer-spacer"), this.embedBtn, this.closeBtn);

    this.local = new TransferPanel<LocalPath>(this.localSource(), this.panelHost("local"), "This PC", "local", MAX_LS_ENTRIES);
    this.remote = new TransferPanel<RemotePath>(this.remoteSource(), this.panelHost("remote"), "Machine", "remote", MAX_LS_ENTRIES);

    this.uploadBtn = h("button", "xfer-copy xfer-upload", "Upload →");
    this.uploadBtn.title = "Copy the selection of this PC into the machine's folder";
    this.uploadBtn.addEventListener("click", () => this.copySelection("upload"));
    this.downloadBtn = h("button", "xfer-copy xfer-download", "← Download");
    this.downloadBtn.title = "Copy the selection of the machine into this PC's folder";
    this.downloadBtn.addEventListener("click", () => this.copySelection("download"));
    const mid = h("div", "xfer-mid");
    mid.append(this.uploadBtn, this.downloadBtn);

    const panels = h("div", "xfer-panels");
    panels.append(this.local.el, mid, this.remote.el);

    this.noticeEl = h("div", "xfer-notice");
    this.noticeEl.hidden = true;
    this.confirmEl = h("div", "xfer-confirm");
    this.confirmEl.hidden = true;
    this.jobsEl = h("div", "xfer-jobs");

    this.el.append(head, panels, this.noticeEl, this.confirmEl, this.jobsEl);
    this.el.addEventListener("keydown", (e) => {
      if (e.key !== "Escape" || e.altKey || e.ctrlKey || e.shiftKey) return;
      if (this.pending !== null) {
        this.settle("cancel");
      } else if (!this.closeBtn.disabled) {
        this.host.onClose();
      }
    });
    this.setPanelActive(false);
    this.syncButtons();
    // Jobs go on while the view is hidden, so their events are read from the start.
    void onXferEvent((ev) => this.onEvent(ev)).then((un) => {
      if (this.disposed) un();
      else this.unlistenEvents = un;
    });
  }

  // ---- lifetime ------------------------------------------------------------

  get isVisible(): boolean {
    return this.visible;
  }

  show(): void {
    this.visible = true;
    this.el.hidden = false;
    const machine = this.host.machine();
    if (machine !== null && this.release === null) this.release = acquireProbe(machine, () => this.visible && !this.disposed);
    void this.loadMachineName();
    if (!this.started) {
      this.started = true;
      void this.openFirstFolders();
    } else {
      void this.local.refresh();
      void this.remote.refresh();
    }
    if (this.unlistenDrop === null) {
      void onFileDrop((drop) => this.onSystemDrop(drop.paths, drop.x, drop.y)).then((un) => {
        if (this.visible && !this.disposed && this.unlistenDrop === null) this.unlistenDrop = un;
        else un();
      });
    }
  }

  hide(): void {
    this.visible = false;
    this.el.hidden = true;
    this.release?.();
    this.release = null;
    this.unlistenDrop?.();
    this.unlistenDrop = null;
    this.settle("cancel");
  }

  /** The pane closed: stop what is running and let go of everything. */
  dispose(): void {
    this.disposed = true;
    this.hide();
    for (const job of this.jobs) if (isActive(job)) void cancelXfer(job.id).catch(() => undefined);
    this.unlistenEvents?.();
    this.unlistenEvents = null;
    this.local.dispose();
    this.remote.dispose();
  }

  /** Reflect whether the pane has this view docked to an embed slot (the pane moves it). */
  setPanelActive(active: boolean): void {
    this.embedBtn.classList.toggle("active", active);
    this.embedBtn.textContent = active ? "⬓" : "⬒";
    this.embedBtn.title = active ? "Un-embed — back to a floating overlay" : "Embed beside the terminal (resizes this pane)";
    this.closeBtn.disabled = active;
    this.closeBtn.title = active ? "Docked — un-embed it (side menu) to close" : "Back to terminal (Esc)";
  }

  private async loadMachineName(): Promise<void> {
    const id = this.host.machine();
    if (id === null) return;
    const store = await sshProfilesStore.read().catch(() => null);
    const name = store?.profiles.find((p) => p.id === id)?.name;
    if (this.disposed || name === undefined || name === "") return;
    this.titleEl.textContent = `Files · ${name}`;
    this.remote.setTitle(name);
  }

  private async openFirstFolders(): Promise<void> {
    const machine = this.host.machine();
    const remoteOpen = this.remote.open(remoteStartArg(this.host.paneRemoteCwd()));
    const home = await xferHome().catch(() => null);
    const start = localStartPath(machine === null ? null : (lastLocalFolder.get(machine) ?? null), home);
    if (start === null) this.local.say("Type a folder path above to start.");
    else await this.local.open(start);
    await remoteOpen;
  }

  // ---- the two sides --------------------------------------------------------

  private localSource(): PanelSource<LocalPath> {
    return {
      open: async (target): Promise<OpenResult<LocalPath>> => {
        const path = asLocalPath(target);
        if (path === null) return { ok: false, message: "That is not a folder path on this PC." };
        try {
          await admitRoot(path);
          const raw = await fmList(path, "");
          return { ok: true, path, entries: raw.map(fromLocal), capped: false };
        } catch (e) {
          return { ok: false, message: localFailureText(fmErrorCode(e)) };
        }
      },
      parentTarget: (p) => localParent(p),
      childTarget: (p, name) => localJoin(p, name),
      typedTarget: (text, current) => typedLocalPath(text, current),
    };
  }

  private remoteSource(): PanelSource<RemotePath> {
    return {
      open: async (target): Promise<OpenResult<RemotePath>> => {
        const machine = this.host.machine();
        if (machine === null) return { ok: false, message: "This pane has no machine." };
        // Hold the session: a read without a holder is refused, so a view that was opened
        // before the pane's own hold existed still reads.
        if (this.release === null) this.release = acquireProbe(machine, () => this.visible && !this.disposed);
        const r = await probeRead(machine, "ls", target, LS_TIMEOUT_MS);
        if (!r.ok) return { ok: false, message: remoteFailureText(r.reason) };
        const listing = parseLs(r.lines);
        const path = listing.path === null ? null : asRemotePath(listing.path);
        if (path === null) return { ok: false, message: "That is not a folder on the machine, or it cannot be read." };
        return { ok: true, path, entries: listing.rows.map(fromRemote), capped: listing.capped || r.truncated };
      },
      parentTarget: (p) => remoteParentArg(p),
      childTarget: (p, name) => remoteChild(p, name),
      typedTarget: (text, current) => typedRemoteArg(text, current),
    };
  }

  private panelHost(side: "local" | "remote") {
    return {
      onNewFolder: (name: string) => void this.newFolder(side, name),
      onDragOver: (x: number, y: number) => this.dragOver(side, x, y),
      onDragEnd: (x: number, y: number) => this.dragEnd(side, x, y),
      onSelection: () => this.syncButtons(),
      onOpened: (path: string) => {
        if (side !== "local") return;
        const machine = this.host.machine();
        const local = asLocalPath(path);
        if (machine !== null && local !== null) lastLocalFolder.set(machine, local);
      },
    };
  }

  // ---- copying ----------------------------------------------------------------

  private syncButtons(): void {
    this.uploadBtn.disabled = this.local.selected.size === 0 || this.remote.path === null;
    this.downloadBtn.disabled = this.remote.selected.size === 0 || this.local.path === null;
  }

  private notice(text: string | null): void {
    this.noticeEl.hidden = text === null;
    this.noticeEl.textContent = text ?? "";
  }

  private copySelection(direction: Direction): void {
    this.notice(null);
    if (direction === "upload") {
      const dir = this.local.path;
      if (dir === null || this.remote.path === null) return void this.notice("Open a folder on both sides first.");
      this.beginUpload(dir, this.local.selected, this.local.entries);
    } else {
      const dir = this.remote.path;
      if (dir === null || this.local.path === null) return void this.notice("Open a folder on both sides first.");
      this.beginDownload(dir, this.remote.selected, this.remote.entries);
    }
  }

  /** Plan an upload of `names` from the local folder `from` (with its listing) into the
   *  machine's folder on show, ask about what it would replace, and start it. */
  private beginUpload(from: LocalPath, names: ReadonlySet<string>, listed: readonly PanelEntry[]): void {
    const to = this.remote.path;
    if (to === null) return void this.notice("Open a folder on the machine first.");
    const plan = planTransfer("upload", names, listed, this.remote.entries);
    this.confirmThenRun(plan, listed, this.remote.isCapped, (choice) => {
      const send = namesToSend(plan, choice);
      this.launch("upload", `Upload ${itemsLabel(send)} to ${to}`, to, send, (id, hostArgs) =>
        startUpload(id, hostArgs, from, to, send)
      );
    });
  }

  private beginDownload(from: RemotePath, names: ReadonlySet<string>, listed: readonly PanelEntry[]): void {
    const to = this.local.path;
    if (to === null) return void this.notice("Open a folder on this PC first.");
    const plan = planTransfer("download", names, listed, this.local.entries);
    this.confirmThenRun(plan, listed, false, (choice) => {
      const send = namesToSend(plan, choice);
      this.launch("download", `Download ${itemsLabel(send)} to ${to}`, to, send, (id, hostArgs) =>
        startDownload(id, hostArgs, to, from, send)
      );
    });
  }

  /** Run `go` at once when nothing would be replaced, else ask first. */
  private confirmThenRun(plan: TransferPlan, source: readonly PanelEntry[], destCut: boolean, go: (choice: ConflictChoice) => void): void {
    const note = planNote(plan);
    const sendable = namesToSend(plan, "replace");
    if (sendable.length === 0) return void this.notice(note ?? "There is nothing to copy.");
    this.notice(note);
    const ask = conflictQuestion(plan, source);
    if (ask === null && !destCut) return go("replace");
    const cutWarning = "The folder holds more items than the list shows, so a file of the same name there cannot be checked.";
    this.showConfirm({
      question: ask?.question ?? "Copy anyway?",
      hint: [ask?.hint ?? null, destCut ? cutWarning : null].filter((t): t is string => t !== null).join(" ") || null,
      choices: ask === null ? ["replace", "cancel"] : ["replace", "skip", "cancel"],
      copyLabel: ask === null ? "Copy" : "Replace",
      run: go,
    });
  }

  private showConfirm(p: Pending): void {
    this.pending = p;
    this.confirmEl.replaceChildren();
    const text = h("div", "xfer-confirm-text");
    text.append(h("strong", undefined, p.question));
    if (p.hint !== null) text.append(h("span", "xfer-confirm-hint", ` ${p.hint}`));
    const buttons = h("div", "xfer-confirm-buttons");
    for (const choice of p.choices) {
      const label = choice === "replace" ? p.copyLabel : choice === "skip" ? "Skip those" : "Cancel";
      const btn = h("button", `xfer-copy xfer-confirm-${choice}`, label);
      btn.addEventListener("click", () => this.settle(choice));
      buttons.append(btn);
    }
    this.confirmEl.append(text, buttons);
    this.confirmEl.hidden = false;
    (buttons.firstElementChild as HTMLElement | null)?.focus();
  }

  private settle(choice: "replace" | "skip" | "cancel"): void {
    const p = this.pending;
    this.pending = null;
    this.confirmEl.hidden = true;
    this.confirmEl.replaceChildren();
    if (p !== null && choice !== "cancel") p.run(choice);
  }

  /** Start a job: add its row, then ask the backend. A refusal ends the row with its message. */
  private launch(kind: Direction, label: string, destination: string, send: string[], begin: (id: number, hostArgs: string[]) => Promise<void>): void {
    if (send.length === 0) return void this.notice("There is nothing to copy.");
    void this.startJob(kind, label, destination, begin);
  }

  private async startJob(kind: Direction | "mkdir", label: string, destination: string, begin: (id: number, hostArgs: string[]) => Promise<void>): Promise<void> {
    const machine = this.host.machine();
    const hostArgs = machine === null ? null : await hostArgsFor(machine);
    if (hostArgs === null) return void this.notice("This machine has no address to use right now. Start it, then try again.");
    const id = nextXferId();
    this.jobs = pruneJobs([...this.jobs, newJob(id, kind, label, destination)]);
    this.renderJobs();
    try {
      await begin(id, hostArgs);
    } catch (e) {
      // The backend refused before a worker started, so no event will come: end the row here.
      this.onEvent({
        id,
        file: "",
        bytesDone: 0,
        bytesTotal: 0,
        filesDone: 0,
        filesTotal: 0,
        done: true,
        cancelled: false,
        error: typeof e === "string" ? e : e instanceof Error ? e.message : "The transfer could not start.",
      });
    }
  }

  private async newFolder(side: "local" | "remote", name: string): Promise<void> {
    this.notice(null);
    if (!isPlainName(name)) return void this.notice("A folder name cannot hold a slash or a control character.");
    if (side === "local") {
      const dir = this.local.path;
      if (dir === null) return;
      try {
        await fmNewFolder(dir, "", name);
        await this.local.refresh();
      } catch (e) {
        this.notice(fmErrorCode(e) === "exists" ? "A folder or file with that name exists." : "The folder could not be made.");
      }
      return;
    }
    const dir = this.remote.path;
    if (dir === null) return;
    void this.startJob("mkdir", `New folder ${name} in ${dir}`, dir, (id, hostArgs) => startMkdir(id, hostArgs, dir, name));
  }

  // ---- jobs ---------------------------------------------------------------------

  private onEvent(ev: XferEventLike): void {
    const i = this.jobs.findIndex((j) => j.id === ev.id);
    if (i < 0) return;
    const before = this.jobs[i];
    const after = applyXferEvent(before, ev);
    if (after === before) return;
    this.jobs[i] = after;
    this.renderJob(after);
    if (isActive(before) && !isActive(after)) this.afterJob(after);
  }

  /** Read the destination again, if a panel still shows it. A job that failed half-way has
   *  still changed it. */
  private afterJob(job: Job): void {
    // Hidden, the view reads nothing: the next show() lists both folders again.
    if (job.note !== undefined && job.state === "done") this.notice(job.note);
    if (!this.visible) return;
    if (this.remote.path !== null && job.destination === this.remote.path) void this.remote.refresh();
    if (this.local.path !== null && job.destination === this.local.path) void this.local.refresh();
  }

  private renderJobs(): void {
    const keep = new Set(this.jobs.map((j) => j.id));
    for (const [id, parts] of this.jobEls) {
      if (!keep.has(id)) {
        parts.root.remove();
        this.jobEls.delete(id);
      }
    }
    for (const job of this.jobs) this.renderJob(job);
    this.jobsEl.hidden = this.jobs.length === 0;
  }

  private renderJob(job: Job): void {
    let parts = this.jobEls.get(job.id);
    if (parts === undefined) {
      const root = h("div", "xfer-job");
      const label = h("div", "xfer-job-label", job.label);
      label.title = job.label;
      const status = h("div", "xfer-job-status");
      const track = h("div", "xfer-track");
      const fill = h("div", "xfer-fill");
      track.append(fill);
      const btn = h("button", "xfer-job-btn");
      btn.addEventListener("click", () => this.jobButton(job.id));
      const text = h("div", "xfer-job-text");
      text.append(label, status);
      root.append(text, track, btn);
      this.jobsEl.append(root);
      parts = { root, status, fill, btn };
      this.jobEls.set(job.id, parts);
    }
    const fraction = progressFraction(job);
    parts.root.className = `xfer-job ${job.state}`;
    parts.status.textContent = jobStatusText(job);
    parts.status.title = parts.status.textContent;
    parts.fill.style.width = fraction === null ? "" : `${Math.round(fraction * 100)}%`;
    parts.root.classList.toggle("waiting", fraction === null && isActive(job));
    parts.btn.textContent = isActive(job) ? "Cancel" : "✕";
    parts.btn.title = isActive(job) ? "Stop this transfer" : "Remove this row";
    parts.btn.disabled = job.state === "cancelling";
    this.jobsEl.hidden = false;
  }

  private jobButton(id: number): void {
    const i = this.jobs.findIndex((j) => j.id === id);
    if (i < 0) return;
    if (isActive(this.jobs[i])) {
      this.jobs[i] = { ...this.jobs[i], state: "cancelling" };
      this.renderJob(this.jobs[i]);
      void cancelXfer(id).catch(() => undefined);
      return;
    }
    this.jobs.splice(i, 1);
    this.renderJobs();
  }

  // ---- dragging -----------------------------------------------------------------

  private panelAt(x: number, y: number, side: "local" | "remote"): boolean {
    const r = (side === "local" ? this.local : this.remote).rect();
    return x >= r.left && x <= r.right && y >= r.top && y <= r.bottom;
  }

  private dragOver(from: "local" | "remote", x: number, y: number): void {
    const other = from === "local" ? "remote" : "local";
    (other === "local" ? this.local : this.remote).setDropTarget(this.panelAt(x, y, other));
  }

  private dragEnd(from: "local" | "remote", x: number, y: number): void {
    this.local.setDropTarget(false);
    this.remote.setDropTarget(false);
    const other = from === "local" ? "remote" : "local";
    if (!this.panelAt(x, y, other)) return;
    this.copySelection(from === "local" ? "upload" : "download");
  }

  /** Files dropped from the system's file manager onto the machine's panel upload into its
   *  folder. A drop anywhere else, or of items from more than one folder, does nothing. */
  private onSystemDrop(paths: string[], x: number, y: number): void {
    if (!this.visible || !this.panelAt(x, y, "remote")) return;
    this.notice(null);
    const parts = paths.map(splitLocalPath);
    const first = parts[0];
    if (first === null || first === undefined || parts.some((p) => p === null || p.dir !== first.dir)) {
      return void this.notice("Drop items from one folder at a time.");
    }
    const names = new Set(parts.map((p) => (p === null ? "" : p.name)));
    void (async () => {
      try {
        await admitRoot(first.dir);
        const listed = (await fmList(first.dir, "")).map(fromLocal);
        this.beginUpload(first.dir, names, listed);
      } catch {
        this.notice(`The folder ${lastSegment(first.dir)} could not be read.`);
      }
    })();
  }
}
