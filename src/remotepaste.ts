// Image paste into a remote agent pane (#3979): the typed bridge to the two backend commands
// and the one run every gesture funnels through. The decisions live in remotepastemodel.ts and
// are tested there; what is left is I/O and DOM glue, validated by hand.
// Design note: docs/design/remote-image-paste.md.
//
// This is the only module that names `remote_paste_upload` and `remote_paste_cancel`.

import { invoke } from "./transport.ts";
import { readClipboardImage } from "./clipboard";
import { hideToast, showToast } from "./toast";
import { SubmitLatch, withSubmitLatch } from "./panesetup";
import { sshProfilesStore } from "./sshstore";
import { hostArgsFor } from "./remoteprobe";
import { getSettings } from "./settings";
import type { RemoteShell } from "./sshprofile";
import type { Pane } from "./pane";
import {
  BAD_PATH,
  CONNECT_FIRST,
  IN_FLIGHT,
  MACHINE_GONE,
  MAX_DROP_FILES,
  MAX_IMAGE_BYTES,
  NO_IMAGE,
  PANE_GONE,
  READ_FAILED,
  UNSUPPORTED_IMAGE,
  UPLOAD_CANCELLED,
  imageTooLarge,
  pastePathText,
  planDrop,
  posixRefusal,
  uploadingText,
  type PasteFacts,
  type PasteGesture,
} from "./remotepastemodel";

// ---------------------------------------------------------------------------
// The bridge
// ---------------------------------------------------------------------------

/** What to upload, as the backend reads it (`PasteSource` in `remotepaste.rs`). */
export type PasteSourceWire =
  | { kind: "image"; dataB64: string; ext: string }
  | { kind: "files"; paths: string[] };

/** One request: the ssh host arguments of the pane's machine and what to upload. */
export interface PasteRequestWire {
  hostArgs: string[];
  source: PasteSourceWire;
}

/** The absolute remote paths, in request order. */
export interface PasteReplyWire {
  paths: string[];
}

/** Upload, and wait for the remote paths. Rejects with a one-paragraph message. */
export const remotePasteUpload = (id: number, request: PasteRequestWire): Promise<PasteReplyWire> =>
  invoke<PasteReplyWire>("remote_paste_upload", { id, request });

/** Stop upload `id`. Idempotent. */
export const remotePasteCancel = (id: number): Promise<void> => invoke<void>("remote_paste_cancel", { id });

// ---------------------------------------------------------------------------
// The machine's shell, known synchronously
// ---------------------------------------------------------------------------

/** The remote shell of each machine, as last read from the store. The keydown decision must
 *  be synchronous (it has to call preventDefault), and the store read is not, so the decision
 *  reads this copy. Every run re-reads the store and refuses a `cmd` machine whatever this
 *  copy said, so a stale entry costs at most one refused paste. */
const shells = new Map<string, RemoteShell>();
let refreshing: Promise<void> | null = null;

/** Re-read every machine's shell into the copy above. One read at a time. */
export function refreshRemoteShells(): Promise<void> {
  if (refreshing) return refreshing;
  refreshing = sshProfilesStore
    .read()
    .then((store) => {
      if (store) for (const p of store.profiles) shells.set(p.id, p.remoteShell);
    })
    .catch(() => undefined)
    .finally(() => {
      refreshing = null;
    });
  return refreshing;
}

/** The facts `remoteImagePasteApplies` reads about `pane`, all synchronous. Starts a refresh
 *  of the shell copy for the next gesture. */
export function pasteFacts(pane: Pane): PasteFacts {
  void refreshRemoteShells();
  const id = pane.sshProfileId;
  return {
    ssh: pane.isSshPane,
    remoteCli: pane.sshDefaultCli,
    enabled: getSettings().remoteImagePaste,
    shell: id === null ? null : (shells.get(id) ?? null),
  };
}

// ---------------------------------------------------------------------------
// The run
// ---------------------------------------------------------------------------

/** What a run uploads: the clipboard image (after Alt+V or the paste key) or dropped files. */
export type RemotePasteWhat = "alt-v" | "paste-key" | { drop: readonly string[] };

/** One upload per pane at a time. A WeakMap keyed on the pane, like the SSH reconnect
 *  latches (`sshreconnect.ts`): it cannot outlive the pane, and a pane that never pastes an
 *  image never gets one. */
const latches = new WeakMap<Pane, SubmitLatch>();
function latchFor(pane: Pane): SubmitLatch {
  let latch = latches.get(pane);
  if (!latch) {
    latch = new SubmitLatch();
    latches.set(pane, latch);
  }
  return latch;
}

/** The id of the next upload. The backend refuses an id in use; one window hands out each once. */
let nextId = 1;

/** A quick upload ends before this, so its progress line never flashes. */
const PROGRESS_DELAY_MS = 400;

/** The progress line is hidden when its run ends. This only bounds a line whose run never
 *  ends: the worst batch, every file of a full drop at the backend's 15-minute ceiling. */
const PROGRESS_MAX_MS = MAX_DROP_FILES * 15 * 60 * 1000;

/** How often a running upload checks that its pane is still the pane that asked. */
const PANE_WATCH_MS = 500;

/** For each pane with an upload running: show its progress line (with Cancel) again. A second
 *  gesture on the same pane calls it, so the Cancel button comes back instead of a refusal. */
const showRunning = new WeakMap<Pane, () => void>();

/** Upload the clipboard image or the dropped files of `pane`'s machine, then type the remote
 *  paths into `pane`. Every failure ends in one toast and types nothing. A second run on the
 *  same pane while one is in flight starts nothing: it shows the running upload's progress line
 *  again, or says an upload is in progress when that line does not exist yet. */
export function runRemotePaste(pane: Pane, what: RemotePasteWhat): Promise<void> {
  const gesture: PasteGesture = typeof what === "string" ? what : "drop";
  return withSubmitLatch(
    latchFor(pane),
    () => {
      const again = showRunning.get(pane);
      if (again) again();
      else showToast(IN_FLIGHT);
    },
    () => runOnce(pane, what, gesture)
  );
}

/** A Blob as base64 text, without the `data:` prefix. */
function blobToBase64(blob: Blob): Promise<string> {
  return new Promise((resolve, reject) => {
    const reader = new FileReader();
    reader.onload = () => {
      const url = String(reader.result);
      const comma = url.indexOf(",");
      resolve(comma < 0 ? "" : url.slice(comma + 1));
    };
    reader.onerror = () => reject(reader.error);
    reader.readAsDataURL(blob);
  });
}

async function runOnce(pane: Pane, what: RemotePasteWhat, gesture: PasteGesture): Promise<void> {
  // The target is the pane that asked, on the process it had when it asked. A reconnect gives
  // the pane a new ptyId, and a path typed into that new prompt was asked for by nobody.
  const ptyId = pane.ptyId;
  const profileId = pane.sshProfileId;
  if (profileId === null || ptyId === null) return;

  // 1. The source. The clipboard first, while the gesture is fresh.
  let source: PasteSourceWire;
  let progress: string;
  if (typeof what === "string") {
    const image = await readClipboardImage();
    if (image.kind === "failed") {
      // The paste key already read the clipboard as text: a failed image read there keeps
      // the old empty-paste behaviour, which was silence.
      if (gesture === "alt-v") showToast(READ_FAILED);
      return;
    }
    if (image.kind === "none") {
      if (image.unsupported) showToast(UNSUPPORTED_IMAGE);
      else if (gesture === "alt-v") showToast(NO_IMAGE);
      return;
    }
    if (image.blob.size > MAX_IMAGE_BYTES) return void showToast(imageTooLarge());
    let dataB64: string;
    try {
      dataB64 = await blobToBase64(image.blob);
    } catch {
      return void showToast(READ_FAILED);
    }
    source = { kind: "image", dataB64, ext: image.ext };
    progress = uploadingText(1, image.blob.size, "image");
  } else {
    const plan = planDrop(what.drop);
    if (!plan.ok) return void showToast(plan.message);
    source = { kind: "files", paths: [...what.drop] };
    progress = uploadingText(what.drop.length, null, "file");
  }

  // 2. The machine, as it is now.
  const store = await sshProfilesStore.read().catch(() => null);
  const profile = store?.profiles.find((p) => p.id === profileId);
  if (!profile) return void showToast(MACHINE_GONE);
  shells.set(profileId, profile.remoteShell);
  if (profile.remoteShell === "cmd") {
    const refusal = posixRefusal(gesture);
    if (refusal !== null) showToast(refusal);
    return;
  }
  const hostArgs = await hostArgsFor(profileId);
  if (hostArgs === null) return void showToast(CONNECT_FIRST);

  // 3. The upload, with a Cancel button once it takes long enough to notice. Each run has its
  // own toast owner, so the end of one pane's upload never hides another pane's line.
  const id = nextId++;
  const owner = `remote-paste-${id}`;
  // Set by Cancel and by the pane watch. Read after the upload, so a cancel that reaches the
  // backend too late to stop it (or before the backend registered the id) still types nothing.
  let cancelled = false;
  const cancel = (): void => {
    if (cancelled) return;
    cancelled = true;
    hideToast(owner);
    void remotePasteCancel(id).catch(() => undefined);
  };
  const showProgress = (): void =>
    showToast(progress, "info", { label: "Cancel", run: cancel }, { owner, durationMs: PROGRESS_MAX_MS });
  const timer = window.setTimeout(showProgress, PROGRESS_DELAY_MS);
  showRunning.set(pane, showProgress);
  // A pane that closes or reconnects cancels its upload: nothing is left to receive the path.
  const watch = window.setInterval(() => {
    if (pane.disposed || pane.ptyId !== ptyId) cancel();
  }, PANE_WATCH_MS);
  let paths: string[] = [];
  let failure: string | null = null;
  try {
    paths = (await remotePasteUpload(id, { hostArgs, source })).paths;
  } catch (err) {
    failure = String(err);
  } finally {
    window.clearTimeout(timer);
    window.clearInterval(watch);
    showRunning.delete(pane);
    hideToast(owner);
  }

  // 4. The text, only into the pane that asked, and only when nobody cancelled.
  if (pane.disposed || pane.ptyId !== ptyId) return void showToast(PANE_GONE);
  if (cancelled) return void showToast(UPLOAD_CANCELLED, "info");
  if (failure !== null) return void showToast(failure, "error", undefined, { wrap: true });
  const text = paths.length === 0 ? null : pastePathText(paths, pane.sshDefaultCli);
  if (text === null) return void showToast(BAD_PATH);
  pane.markFirstInput(); // a paste is human input, as in pasteFromClipboard
  // `term.paste` adds the bracketed-paste markers only when the program asked for them, and
  // writes the text as one piece. Never `pasteToTerminal`: it trims the trailing space.
  pane.term.paste(text);
}
