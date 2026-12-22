// The secondary views a pane can show, split out of pane.ts (#3498 F1): git,
// issues, task board, needs-you, the file editor and file transfer — each one's lazy construction, its registration into the embed
// registry, its toggle, and its header button. Where each view SHOWS (overlay or
// slot) is PaneEmbeds' job (paneembeds.ts); this file is split from it only so
// neither exceeds the 1,500-line TS class ceiling (test/filebudget.test.ts).
//
// A satellite of `Pane`: DOM glue, hand-validated like pane.ts itself. Design
// note: docs/design/embedded-panels.md; layout conventions: docs/design/module-layout.md.

import { GitView } from "./gitview";
import { IssuesView } from "./issuesview";
import { TasksView } from "./tasksview";
import { DecisionsView } from "./decisionsview";
import { EMBED_MIN_PANEL_PX } from "./embedsplit";
import { FileEditView } from "./fileedit";
import { TransferView } from "./transferview";
import { icon } from "./icons.ts";
import { EMBED_TOGGLE_TITLE } from "./paneembeds";
import type { Pane } from "./pane";
import { soloBoardGroup } from "./soloboard";

export const ICON_BTN_PX = 13;
const TASKS_ICON = icon("list-checks", ICON_BTN_PX);
// NEEDS-YOU panel (#1091, Alt+Q): a raised hand — an agent asking for the
// human, rather than offering them help.
const DECISIONS_ICON = icon("hand", ICON_BTN_PX);
const GIT_ICON = icon("git-graph", ICON_BTN_PX);
// Issues view (Alt+I): a dot inside a circle — GitHub's open-issue glyph.
const ISSUES_ICON = icon("circle-dot", ICON_BTN_PX);
// File-editor overlay (#174): a page with a pencil, to read as "edit files"
// distinct from the external-editor </> glyph above.
const FILES_ICON = icon("file-pen", ICON_BTN_PX);

export class PaneViews {
  /** Lazily created git view; null until the first toggle. */
  gitView: GitView | null = null;
  /** Floating container for the git view + divider. It overlays the top of
   *  the terminal instead of shrinking it: resizing the PTY makes ConPTY and
   *  full-screen TUIs repaint from scratch, flooding scrollback with
   *  duplicate frames. */
  gitOverlay: HTMLElement | null = null;
  gitBtn!: HTMLButtonElement;
  /** GitHub issues view (any pane in a git repo), same overlay mechanics. */
  issuesView: IssuesView | null = null;
  issuesOverlay: HTMLElement | null = null;
  issuesBtn!: HTMLButtonElement;
  /** Task board (a solo pane with a repository board), same overlay mechanics. */
  tasksView: TasksView | null = null;
  tasksOverlay: HTMLElement | null = null;
  tasksBtn: HTMLButtonElement;
  /** NEEDS-YOU panel (#1091), same overlay mechanics — pending human decisions
   *  and demo-gated board rows. */
  decisionsView: DecisionsView | null = null;
  decisionsOverlay: HTMLElement | null = null;
  decisionsBtn: HTMLButtonElement;
  /** File-editor overlay (#174): file tree + code editor + search/replace.
   *  Unlike the others it is UNGATED — present in every pane type, plain
   *  terminals included. Same no-resize overlay mechanics. */
  fileEditView: FileEditView | null = null;
  fileEditOverlay: HTMLElement | null = null;
  fileEditBtn!: HTMLButtonElement;
  /** File transfer view (#3962): two panels, this PC and the machine, to copy files between
   *  them. Only on an SSH pane; same no-resize overlay mechanics as the editor. */
  transferView: TransferView | null = null;
  transferOverlay: HTMLElement | null = null;
  transferBtn!: HTMLButtonElement;

  constructor(private readonly pane: Pane, header: HTMLElement) {
    this.tasksBtn = document.createElement("button");
    this.tasksBtn.className = "pane-btn";
    this.tasksBtn.innerHTML = TASKS_ICON;
    this.tasksBtn.title = EMBED_TOGGLE_TITLE.tasks;
    this.tasksBtn.hidden = true; // shown once the pane has a repository board (`syncSoloBoardBtns`)
    this.tasksBtn.addEventListener("click", (e) => {
      e.stopPropagation();
      this.toggleTasksView();
    });
    header.appendChild(this.tasksBtn);

    this.decisionsBtn = document.createElement("button");
    this.decisionsBtn.className = "pane-btn";
    this.decisionsBtn.innerHTML = DECISIONS_ICON;
    this.decisionsBtn.title = EMBED_TOGGLE_TITLE.decisions;
    this.decisionsBtn.hidden = true; // shown once the pane has a repository board (`syncSoloBoardBtns`)
    this.decisionsBtn.addEventListener("click", (e) => {
      e.stopPropagation();
      this.toggleDecisionsView();
    });
    header.appendChild(this.decisionsBtn);

  }

  /** Constructor wiring that runs later in the header's build order than the rest. */
  wireOverlayToggles(header: HTMLElement): void {
    // The three overlay buttons below are `pty-only`: their panels FLOAT over the
    // terminal and are sized from its height, so they mean nothing on a pane that
    // has no terminal. CSS hides them on a files pane (#214) — see the toggles,
    // which refuse the hotkey path for the same reason.
    this.issuesBtn = document.createElement("button");
    this.issuesBtn.className = "pane-btn pty-only";
    this.issuesBtn.innerHTML = ISSUES_ICON;
    this.issuesBtn.title = EMBED_TOGGLE_TITLE.issues;
    this.issuesBtn.addEventListener("click", (e) => {
      e.stopPropagation();
      this.toggleIssuesView();
    });
    header.appendChild(this.issuesBtn);

    this.gitBtn = document.createElement("button");
    this.gitBtn.className = "pane-btn pty-only";
    this.gitBtn.innerHTML = GIT_ICON;
    this.gitBtn.title = EMBED_TOGGLE_TITLE.git;
    this.gitBtn.addEventListener("click", (e) => {
      e.stopPropagation();
      this.toggleGitView();
    });
    header.appendChild(this.gitBtn);

    // File-editor overlay (#174). Unconditional — every pane type gets it,
    // including plain terminals (unlike the board buttons above).
    // Except a files pane, which IS this surface already.
    this.fileEditBtn = document.createElement("button");
    this.fileEditBtn.className = "pane-btn pty-only";
    this.fileEditBtn.innerHTML = FILES_ICON;
    this.fileEditBtn.title = "File editor (Alt+F)";
    this.fileEditBtn.addEventListener("click", (e) => {
      e.stopPropagation();
      this.toggleFileEditView();
    });
    header.appendChild(this.fileEditBtn);

    // File transfer (#3962): only a pane that runs on a remote machine has anything to
    // transfer with, so the button is hidden until `syncTransferBtn` finds an SSH pane.
    this.transferBtn = document.createElement("button");
    this.transferBtn.className = "pane-btn pty-only";
    this.transferBtn.textContent = "⇄";
    this.transferBtn.title = EMBED_TOGGLE_TITLE.transfer;
    this.transferBtn.hidden = true;
    this.transferBtn.addEventListener("click", (e) => {
      e.stopPropagation();
      this.toggleTransferView();
    });
    header.appendChild(this.transferBtn);
  }

  /** Show the transfer button on an SSH pane and on no other. Called where the pane learns what
   *  it runs (`start`, `respawnFresh`). A reveal changes what the header must fit. */
  syncTransferBtn(): void {
    const hide = !this.pane.isSshPane;
    if (this.transferBtn.hidden === hide) return;
    this.transferBtn.hidden = hide;
    this.pane.scheduleHeaderSync();
  }

  /** The group the Tasks and Decisions views open on: a standalone pane started with
   *  Orrerix tools has its repository's (#3968); one without has no board. */
  private board(): string | null {
    return soloBoardGroup(this.pane.channelAgentInfo);
  }

  /** Show the Tasks and Decisions buttons on a standalone pane that has a repository
   *  board, and hide them on one that has not. Called wherever the pane learns its
   *  channel identity (`start`, `setChannelAgent`). */
  syncSoloBoardBtns(): void {
    const hide = this.board() === null;
    if (this.tasksBtn.hidden === hide && this.decisionsBtn.hidden === hide) return;
    this.tasksBtn.hidden = hide;
    this.decisionsBtn.hidden = hide;
    this.pane.scheduleHeaderSync();
  }

  /** Tear down every view that was built. Called by `Pane.dispose`. */
  dispose(): void {
    this.gitView?.dispose();
    this.issuesView?.dispose();
    this.tasksView?.dispose();
    this.decisionsView?.dispose();
    this.fileEditView?.dispose();
    this.transferView?.dispose();
  }

  /** Toggle the git view. It FLOATS over the top of the terminal — the
   *  terminal keeps its full size and PTY dimensions, so toggling never
   *  triggers a resize repaint (which would push duplicate TUI frames into
   *  scrollback). The bottom strip of the terminal stays visible and usable,
   *  with a draggable divider on the overlay's lower edge. */
  toggleGitView(): void {
    // Alt+G on a git pane: the pane already IS the git view. Refusing with a toast
    // would be absurd — just put the cursor in it.
    if (this.pane.contentKind === "git") {
      this.pane.focus();
      return;
    }
    if (this.pane.embeds.refuseOverlay("The git view")) return;
    this.ensureGitView();
    this.pane.embeds.toggleView("git");
  }

  /** Lazily construct the git view and register it into `embedRegistry`
   *  (#361) — the error-recovery `openView` wraps every `show()` in (never
   *  leave the pane half-toggled) generalizes what was originally a
   *  git-specific `try`/`catch` here, since a `refresh()` failure was the
   *  one case any view's `show()` could throw synchronously. */
  ensureGitView(): void {
    if (this.gitView) return;
    this.gitView = new GitView({
      getCwd: () => this.pane.cwdRaw,
      onClose: () => this.toggleGitView(),
      onRepoAction: () => {
        if (this.pane.cwdRaw) void this.pane.refreshDir(this.pane.cwdRaw);
      },
      onEmbedMenu: (anchor) => this.pane.embeds.showEmbedMenu("git", anchor),
    });
    this.gitOverlay = document.createElement("div");
    this.gitOverlay.className = "git-overlay";
    this.gitOverlay.hidden = true;
    this.gitOverlay.append(this.gitView.el, this.pane.embeds.makeOverlayDivider(() => this.gitOverlay!));
    this.pane.el.appendChild(this.gitOverlay);
    this.pane.embeds.embedRegistry.set("git", {
      overlayEl: this.gitOverlay,
      viewEl: this.gitView.el,
      show: () => this.gitView!.show(),
      hide: () => this.gitView!.hide(),
      setPanelActive: (active) => this.gitView!.setPanelActive(active),
      floorPx: () => EMBED_MIN_PANEL_PX,
    });
  }

  /** Toggle the GitHub issues overlay. Available on any pane whose cwd is a git
   *  repo (the view resolves the repo root itself). Same no-resize overlay
   *  mechanics as the git view — it FLOATS over the terminal and never resizes
   *  the PTY; only one overlay is open at a time. */
  toggleIssuesView(): void {
    if (this.pane.embeds.refuseOverlay("The issues view")) return;
    this.ensureIssuesView();
    this.pane.embeds.toggleView("issues");
  }

  /** Lazily construct the issues view and register it into `embedRegistry`
   *  (#361). */
  private ensureIssuesView(): void {
    if (this.issuesView) return;
    this.issuesView = new IssuesView({
      getCwd: () => this.pane.cwdRaw,
      // No orchestration group exists any more, so the veto spelling is the repo's own.
      getGroupId: () => null,
      onClose: () => this.toggleIssuesView(),
      onEmbedMenu: (anchor) => this.pane.embeds.showEmbedMenu("issues", anchor),
    });
    this.issuesOverlay = document.createElement("div");
    this.issuesOverlay.className = "git-overlay";
    this.issuesOverlay.hidden = true;
    this.issuesOverlay.append(
      this.issuesView.el,
      this.pane.embeds.makeOverlayDivider(() => this.issuesOverlay!)
    );
    this.pane.el.appendChild(this.issuesOverlay);
    this.pane.embeds.embedRegistry.set("issues", {
      overlayEl: this.issuesOverlay,
      viewEl: this.issuesView.el,
      show: () => this.issuesView!.show(),
      hide: () => this.issuesView!.hide(),
      setPanelActive: (active) => this.issuesView!.setPanelActive(active),
      floorPx: () => EMBED_MIN_PANEL_PX,
    });
  }

  /** Toggle the task board open/closed (`Alt+T`, and the board's own ✕). Which
   *  mode/side it opens in is a separate, persisted preference (see
   *  `embedViewAtSide`); this never changes it. */
  toggleTasksView(): void {
    if (!this.board() || this.tasksBtn.hidden) return;
    this.ensureTasksView();
    this.pane.embeds.toggleView("tasks");
  }

  /** Lazily construct the task board and register it into `embedRegistry`
   *  (#361). */
  ensureTasksView(): void {
    if (this.tasksView) return;
    this.tasksView = new TasksView(this.board()!, {
      onClose: () => this.toggleTasksView(),
      onEmbedMenu: (anchor) => this.pane.embeds.showEmbedMenu("tasks", anchor),
      takeFocus: () => this.pane.embeds.pendingFocus.take("tasks"),
      // The board-to-panel direction of the focus hook (#1091 slice G): a row
      // marked decision-blocked or demo-gated links straight to that item in
      // the NEEDS-YOU panel, routed through this same hook the panel's own
      // onFocusTask below uses the other way.
      onFocusDecision: (id) => this.pane.requestEmbedFocus("decisions", id),
      // The board's own bounded release (#1318): the pane's authoritative
      // on-screen read, so a `hide`/`show` pair that never arrives cannot leave
      // a visible board frozen. Read live, never snapshotted — the same
      // contract `getRepo`/`isDocked` take on the other views.
      isVisible: () => this.pane.embeds.isViewVisible("tasks"),
    });
    this.tasksOverlay = document.createElement("div");
    this.tasksOverlay.className = "git-overlay";
    this.tasksOverlay.hidden = true;
    this.tasksOverlay.append(this.tasksView.el, this.pane.embeds.makeOverlayDivider(() => this.tasksOverlay!));
    this.pane.el.appendChild(this.tasksOverlay);
    this.pane.embeds.embedRegistry.set("tasks", {
      overlayEl: this.tasksOverlay,
      viewEl: this.tasksView.el,
      show: () => this.tasksView!.show(),
      // Stops the board refetching-and-rebuilding while its panel is closed,
      // on every `orch-tasks-changed` (#1318). See `EmbedEntry.hide` for the
      // rule and for why this entry was written without one.
      hide: () => this.tasksView!.hide(),
      setPanelActive: (active) => this.tasksView!.setPanelActive(active),
      floorPx: () => EMBED_MIN_PANEL_PX,
    });
  }

  /** Toggle the NEEDS-YOU panel open/closed (`Alt+Q`, and the panel's own ✕),
   *  exactly like the board's own toggle. */
  toggleDecisionsView(): void {
    if (!this.board() || this.decisionsBtn.hidden) return;
    this.ensureDecisionsView();
    this.pane.embeds.toggleView("decisions");
  }

  /** Lazily construct the NEEDS-YOU panel and register it into
   *  `embedRegistry` (#361, #1091 slice C). */
  ensureDecisionsView(): void {
    if (this.decisionsView) return;
    this.decisionsView = new DecisionsView(this.board()!, {
      onClose: () => this.toggleDecisionsView(),
      onEmbedMenu: (anchor) => this.pane.embeds.showEmbedMenu("decisions", anchor),
      // The panel-to-board direction of the focus hook: a card citing `t-N`
      // asks the PANE for the board, and the pane decides how to serve it.
      // The panel never reaches into another view.
      onFocusTask: (taskId) => this.pane.requestEmbedFocus("tasks", taskId),
      takeFocus: () => this.pane.embeds.pendingFocus.take("decisions"),
      // This panel's own bounded release (#1318) — see the board's, above.
      isVisible: () => this.pane.embeds.isViewVisible("decisions"),
    });
    this.decisionsOverlay = document.createElement("div");
    this.decisionsOverlay.className = "git-overlay";
    this.decisionsOverlay.hidden = true;
    this.decisionsOverlay.append(
      this.decisionsView.el,
      this.pane.embeds.makeOverlayDivider(() => this.decisionsOverlay!)
    );
    this.pane.el.appendChild(this.decisionsOverlay);
    this.pane.embeds.embedRegistry.set("decisions", {
      overlayEl: this.decisionsOverlay,
      viewEl: this.decisionsView.el,
      show: () => this.decisionsView!.show(),
      // Same as the board's (#1318), over three streams rather than two — and
      // one board write can fire two of them, since the demo-gate hook raises
      // or resolves a needs-you item inside `upsert_task`.
      hide: () => this.decisionsView!.hide(),
      setPanelActive: (active) => this.decisionsView!.setPanelActive(active),
      floorPx: () => EMBED_MIN_PANEL_PX,
    });
  }

  /** Toggle the file-editor overlay (#174). Ungated — works in every pane
   *  type, plain terminals included. Same no-resize overlay mechanics as the
   *  other views, and (#361 scope increase) the same embed contract:
   *  dockable to any of the three slots, its toggle disabled while docked,
   *  single-occupant per slot — see docs/design/embedded-panels.md for why
   *  this changed (and what didn't: the #217 content-pane editor is a fully
   *  separate instance/class-option, `host.embedded`, untouched by this). */
  toggleFileEditView(): void {
    // Alt+F on an editor pane: the pane already IS the file editor. Same for a files
    // pane, whose surface is the file MANAGER — a sibling of the editor, and the pane
    // the user is looking at either way. Refusing with a toast would be absurd; just
    // put the cursor in it.
    if (this.pane.contentKind === "editor" || this.pane.contentKind === "files") {
      this.pane.focus();
      return;
    }
    if (this.pane.embeds.refuseOverlay("The file editor")) return;
    this.ensureFileEditView();
    this.pane.embeds.toggleView("editor");
  }

  /** Lazily construct the file editor and register it into `embedRegistry`
   *  (#361 scope increase). `isDocked` lets `FileEditView.requestClose` skip
   *  the #219 discard-confirm dialog while docked, since the underlying
   *  toggle no-ops then anyway — see `FileEditHost.isDocked`'s own doc
   *  comment for why that ordering matters (a "yes" on that dialog would
   *  otherwise discard real edits for a click that doesn't actually close
   *  anything). */
  ensureFileEditView(): void {
    if (this.fileEditView) return;
    this.fileEditView = new FileEditView({
      getCwd: () => this.pane.cwdRaw,
      onClose: () => this.toggleFileEditView(),
      onEmbedMenu: (anchor) => this.pane.embeds.showEmbedMenu("editor", anchor),
      isDocked: () => this.pane.embeds.sideOf("editor") !== null,
    });
    this.fileEditOverlay = document.createElement("div");
    this.fileEditOverlay.className = "git-overlay";
    this.fileEditOverlay.hidden = true;
    this.fileEditOverlay.append(
      this.fileEditView.el,
      this.pane.embeds.makeOverlayDivider(() => this.fileEditOverlay!)
    );
    this.pane.el.appendChild(this.fileEditOverlay);
    this.pane.embeds.embedRegistry.set("editor", {
      overlayEl: this.fileEditOverlay,
      viewEl: this.fileEditView.el,
      show: () => this.fileEditView!.show(),
      hide: () => this.fileEditView!.hide(),
      setPanelActive: (active) => this.fileEditView!.setPanelActive(active),
      floorPx: () => EMBED_MIN_PANEL_PX,
    });
  }

  /** Toggle the file transfer view (#3962): SSH panes only. Same no-resize overlay mechanics,
   *  and the same dock-to-a-side contract, as the file editor. */
  toggleTransferView(): void {
    if (!this.pane.isSshPane) return;
    if (this.pane.embeds.refuseOverlay("The file transfer view")) return;
    this.ensureTransferView();
    this.pane.embeds.toggleView("transfer");
  }

  /** Lazily construct the transfer view and register it into `embedRegistry`. */
  ensureTransferView(): void {
    if (this.transferView) return;
    this.transferView = new TransferView({
      machine: () => this.pane.sshProfile,
      paneRemoteCwd: () => this.pane.remoteCwd,
      onClose: () => this.toggleTransferView(),
      onEmbedMenu: (anchor) => this.pane.embeds.showEmbedMenu("transfer", anchor),
    });
    this.transferOverlay = document.createElement("div");
    this.transferOverlay.className = "git-overlay";
    this.transferOverlay.hidden = true;
    this.transferOverlay.append(
      this.transferView.el,
      this.pane.embeds.makeOverlayDivider(() => this.transferOverlay!)
    );
    this.pane.el.appendChild(this.transferOverlay);
    this.pane.embeds.embedRegistry.set("transfer", {
      overlayEl: this.transferOverlay,
      viewEl: this.transferView.el,
      show: () => this.transferView!.show(),
      hide: () => this.transferView!.hide(),
      setPanelActive: (active) => this.transferView!.setPanelActive(active),
      floorPx: () => EMBED_MIN_PANEL_PX,
    });
  }
}
