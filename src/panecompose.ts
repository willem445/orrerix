// The pane's clipboard paths and voice surface, split out of pane.ts (#3498
// F1): the OSC 52 copy + clipboard key handling (#65, #370, #402), the entry
// points of image paste into a remote agent pane (#3979), and the
// voice-prompt indicator (#58). The module keeps the name it had when it also
// held a compose strip.
//
// A satellite of `Pane`: it owns this cluster's DOM and state and reads the rest
// of the pane through `pane`. DOM glue, hand-validated like pane.ts itself; the
// pure decisions it calls live in pasteflow.ts, remotepastemodel.ts and
// clipboard.ts. Design notes: docs/design/clipboard.md,
// docs/design/remote-image-paste.md, docs/design/voice.md; layout
// conventions: docs/design/module-layout.md.

import type { VoicePhase } from "./voicecontrol";
import { parseOsc52, writeClipboard, readClipboard } from "./clipboard";
import { isImagePasteKey, keyDisposition, selectionIsLive } from "./pasteflow";
import { remoteImagePasteApplies } from "./remotepastemodel";
import { pasteFacts, runRemotePaste } from "./remotepaste";
import { watchPaneForDrops } from "./remotepastedrop";
import { getSettings } from "./settings";
import { showToast } from "./toast";
import { isAppShortcut } from "./shortcuts";
import type { Pane } from "./pane";

export class PaneCompose {
  /** Overlay badge shown while a voice capture targets THIS pane's terminal
   *  (#58). Overlay chrome — floats over `.xterm`, never resizes the PTY. */
  voiceIndicator: HTMLElement | null = null;

  constructor(private readonly pane: Pane) {
    // Clipboard integration: a CLI (e.g. claude code) copies by emitting
    // OSC 52. xterm.js doesn't implement it, so without this handler the
    // sequence is dropped — the CLI says "copied" but the system clipboard
    // stays empty (#65). Decode the base64 payload and write it out; ignore
    // read requests (`?`) so we never leak the clipboard back to the process,
    // and refuse an oversized payload rather than balloon memory decoding it.
    this.pane.term.parser.registerOscHandler(52, (payload) => {
      const parsed = parseOsc52(payload);
      if (parsed.ok) {
        void this.copyToClipboard(parsed.text);
      } else if (parsed.reason === "oversize") {
        showToast("Ignored an oversized copy request from the terminal.");
      }
      return true;
    });

    // Let app-level shortcuts pass through xterm untouched; handle clipboard
    // combos here (Ctrl+Shift+C/V always work; plain Ctrl+V additionally
    // pastes when the `pasteOnPlainCtrlV` setting (default on) allows it —
    // #370's review found the unconditional version silently broke vim's
    // VISUAL BLOCK mode and readline's quoted-insert, so it's an opt-out,
    // not a forced default; see settings.ts).
    //
    // Plain Ctrl+C (#402 third live-demo round: copy appeared to work in
    // agent panes but not plain terminal panes) copies too, but ONLY with an
    // active selection — with none, it MUST fall through as the shell's
    // interrupt, unconditionally, since Ctrl+C is the terminal's actual ^C
    // key. There is no pane-kind branch in the copy and text-paste paths:
    // `keyDisposition` is identical for a plain terminal or an agent pane — see keyDisposition's own doc comment
    // (pasteflow.ts) for why a prior perceived divergence was never a
    // pane-kind difference in this code at all.
    //
    // The ONE pane-kind branch is Alt+V in a remote agent pane (#3979). The
    // CLI there runs on another machine, so its own Alt+V reads that
    // machine's clipboard, never the human's; Orrerix takes the key and
    // uploads the local image instead. The decision is synchronous (it must
    // be, to preventDefault) and reads only pane facts, never the clipboard,
    // so the key is taken even when the clipboard holds no image — the run
    // then says so in a toast. No keystroke is replayed to the PTY.
    //
    // preventDefault() on copy/paste is load-bearing, not decoration (#402
    // live-demo finding): returning `false` from attachCustomKeyEventHandler
    // only tells XTERM not to process the key — it does NOT suppress the
    // browser's own native handling of it. Without preventDefault, plain
    // Ctrl+V ALSO triggered the browser's native paste on xterm's focused
    // textarea, which xterm itself listens for (its own "paste" DOM
    // listener) and pastes AGAIN — the double-paste bug. See keyDisposition's
    // own doc comment (pasteflow.ts) for the full mechanism.
    this.pane.term.attachCustomKeyEventHandler((e) => {
      if (e.type !== "keydown") return true;
      if (isAppShortcut(e)) return false;
      if (isImagePasteKey(e) && remoteImagePasteApplies(pasteFacts(this.pane), "alt-v")) {
        e.preventDefault();
        // A held key repeats: only the first press starts a paste, and the repeats stay taken.
        if (!e.repeat) void runRemotePaste(this.pane, "alt-v");
        return false;
      }
      const term = this.pane.term;
      const sel = term.getSelection();
      // Plain Ctrl+C copies only a VISIBLE selection (#3595): one scrolled off
      // screen by new output would otherwise swallow the interrupt. The copy
      // branch below still copies `sel` whenever it is non-empty, which is what
      // keeps Ctrl+Shift+C copying an off-screen selection too.
      const live = selectionIsLive(sel, term.getSelectionPosition(), {
        top: term.buffer.active.viewportY,
        rows: term.rows,
      });
      switch (keyDisposition(e, getSettings().pasteOnPlainCtrlV, live)) {
        case "copy":
          e.preventDefault();
          if (sel) {
            void this.copyToClipboard(sel);
            this.pane.term.clearSelection();
          }
          return false;
        case "paste":
          e.preventDefault();
          void this.pasteFromClipboard();
          return false;
        case "pass":
          return true;
      }
    });

    // xterm.js binds its OWN native "paste" DOM-event listener directly on
    // its internal textarea/root element (independent of our keydown
    // handling above), so ANY browser-native paste — e.g. the Ctrl+V
    // accelerator on a path this preventDefault doesn't reach — lands there
    // too, double-pasting alongside our own explicit readClipboard()-driven
    // paste (#402 live-demo finding). We own paste entirely now; xterm's
    // native path is never wanted. Capture phase, so this runs BEFORE the
    // event reaches xterm's own listener (bound to a descendant of termEl,
    // in the bubble phase) no matter what triggered it. Our own paste calls
    // are `this.pane.term.paste(text)` — a direct method call that never
    // dispatches a DOM "paste" event — so this can never block a paste WE
    // intended.
    this.pane.termEl.addEventListener(
      "paste",
      (e) => {
        e.preventDefault();
        e.stopPropagation();
      },
      true
    );

    // A file dropped from Explorer on this terminal reaches the remote paste when this is an
    // SSH pane (#3979). Registered for every pane: the drop listener asks the pane's facts at
    // drop time, and a local pane answers no.
    watchPaneForDrops(this.pane);
  }

  /** Copy `text` to the system clipboard, surfacing a toast if the write fails
   *  outright (locked-down webview) — otherwise a failed OSC 52 copy would
   *  silently no-op and reintroduce the "said copied, clipboard empty" symptom
   *  from #65 with no signal to the user. */
  private async copyToClipboard(text: string): Promise<void> {
    const ok = await writeClipboard(text);
    if (!ok) showToast("Copy failed — click the pane and try again.");
  }

  /** Paste the system clipboard into the terminal (#370): Ctrl+V, Ctrl+Shift+V,
   *  and the right-click menu all route here. Never fails silently — a genuine
   *  read failure (readClipboard exhausts its own fallback) surfaces a toast
   *  instead of the prior `.catch(() => {})`, which looked identical to a
   *  keypress that simply did nothing. An empty clipboard is not a failure.
   *
   *  Text always wins. Only when the read succeeded with NO text, in an SSH
   *  pane, does the paste try the clipboard image (#3979): a cell range copied
   *  from a spreadsheet carries text and an image, and it must still paste as
   *  text. That empty-text paste was a no-op before, so nothing is lost. */
  private async pasteFromClipboard(): Promise<void> {
    const res = await readClipboard();
    if (!res.ok) {
      // Wording deliberately doesn't assert "blocked" — readClipboard can also
      // fail on a transient condition (a momentary focus loss) that a retry
      // clears on its own, and claiming a permission block for that would be
      // its own small lie (#370 review).
      showToast("Paste failed — click the pane and try again.");
      return;
    }
    if (res.text) {
      this.pane.markFirstInput(); // #440 B2-R: a clipboard paste IS human input, same as a keystroke
      this.pane.term.paste(res.text);
    } else if (remoteImagePasteApplies(pasteFacts(this.pane), "paste-key")) {
      void runRemotePaste(this.pane, "paste-key");
    }
  }

  // ----- VoiceTargetPane (#58): the surface the global voiceController drives.
  // The controller owns the single-capture state machine; a Pane only knows how
  // to receive a transcript and show a recording indicator.

  /** Reflect the capture phase on this pane's indicator: a lazily-created
   *  overlay badge floating over `.xterm` (so it never resizes the PTY). */
  setVoicePhase(phase: VoicePhase): void {
    if (phase === "off") {
      this.voiceIndicator?.remove();
      this.voiceIndicator = null;
      return;
    }
    if (!this.voiceIndicator) {
      const badge = document.createElement("div");
      badge.className = "pane-voice-indicator";
      this.pane.termEl.appendChild(badge);
      this.voiceIndicator = badge;
    }
    const recording = phase === "recording";
    this.voiceIndicator.classList.toggle("transcribing", !recording);
    this.voiceIndicator.innerHTML = recording
      ? `<span class="pane-voice-dot"></span>Recording — Alt+S to insert · Esc to cancel`
      : `<span class="pane-voice-spinner"></span>Transcribing… · Esc to cancel`;
  }

  /** Route a transcript into this pane's terminal as if pasted — xterm's paste
   *  path applies bracketed-paste semantics (when the app enabled them) and adds
   *  NO trailing newline, so the human reviews and presses Enter. */
  pasteToTerminal(text: string): void {
    if (this.pane.disposed) return; // pane closed during transcription — drop it
    const t = text.trim();
    if (t) {
      this.pane.markFirstInput(); // #440 B2-R: a dictated transcript is human input too
      this.pane.term.paste(t);
    }
  }
}
