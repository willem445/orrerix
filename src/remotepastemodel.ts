// The pure rules of image paste into a remote agent pane (#3979). DOM-free, so node:test pins
// them; `remotepaste.ts` holds the I/O and `panecompose.ts` / `remotepastedrop.ts` the gestures.
// Design note: docs/design/remote-image-paste.md.
//
// In a remote agent pane the CLI runs on another machine, so its own image paste reads THAT
// machine's clipboard. Orrerix reads this PC's clipboard instead, uploads the image over the
// pane's SSH settings (`src-tauri/src/remotepaste.rs`) and types the remote path into the prompt.

import type { RemoteShell } from "./sshprofile";

// ---------------------------------------------------------------------------
// When the feature applies
// ---------------------------------------------------------------------------

/** The three gestures that can start a remote paste. */
export type PasteGesture = "alt-v" | "paste-key" | "drop";

/** What the gesture decision reads about a pane, all known synchronously at keydown. */
export interface PasteFacts {
  /** The pane is an SSH pane (`Pane.isSshPane`). */
  ssh: boolean;
  /** The far-end CLI of the pane (`Pane.sshDefaultCli`), or null for a plain SSH shell. */
  remoteCli: string | null;
  /** The `remoteImagePaste` setting. */
  enabled: boolean;
  /** The remote shell of the pane's machine, as last read, or null when not read yet. */
  shell: RemoteShell | null;
}

/** Does `gesture` start a remote paste in a pane with these facts?
 *
 *  - Never in a local pane: a local CLI reads the local clipboard itself.
 *  - Never with the setting off.
 *  - Alt+V only in a remote agent pane (a far-end CLI is known). A plain SSH shell keeps
 *    Alt+V, which emacs and readline users bind.
 *  - The paste key and a drop in any SSH pane: the paste key only reaches here when the
 *    clipboard has no text, which was a no-op before.
 *  - A machine known to run `cmd` keeps Alt+V and the paste key unchanged. A drop still
 *    applies there, so the run can say why nothing was pasted (`posixRefusal`).
 *
 *  An unread shell counts as POSIX, the default of every profile; the run re-reads the
 *  machine and refuses a `cmd` one. */
export function remoteImagePasteApplies(facts: PasteFacts, gesture: PasteGesture): boolean {
  if (!facts.enabled || !facts.ssh) return false;
  if (gesture === "drop") return true;
  if (facts.shell === "cmd") return false;
  return gesture === "paste-key" || facts.remoteCli !== null;
}

/** What a run says when the machine turns out to run `cmd`: a sentence for a gesture the app
 *  took (Alt+V, a drop), nothing for the paste key, which then behaves as before. */
export function posixRefusal(gesture: PasteGesture): string | null {
  return gesture === "paste-key" ? null : NEEDS_POSIX;
}

// ---------------------------------------------------------------------------
// The clipboard image
// ---------------------------------------------------------------------------

/** The image types the backend accepts, in order of preference, with the extension it names. */
export const IMAGE_TYPES: readonly { mime: string; ext: string }[] = [
  { mime: "image/png", ext: "png" },
  { mime: "image/jpeg", ext: "jpg" },
  { mime: "image/gif", ext: "gif" },
  { mime: "image/webp", ext: "webp" },
];

/** The best image type among a clipboard item's types: PNG, then JPEG, GIF, WebP. Null when
 *  none of them is offered. Text types are ignored. */
export function pickClipboardImage(types: readonly string[]): { mime: string; ext: string } | null {
  for (const t of IMAGE_TYPES) if (types.includes(t.mime)) return t;
  return null;
}

// ---------------------------------------------------------------------------
// Limits. The backend owns the real check (`remotepaste.rs`); these refuse early, before any
// bytes cross IPC. `test/remotepastemodel.test.ts` keeps the two sides equal.
// ---------------------------------------------------------------------------

/** The largest clipboard image, in bytes. */
export const MAX_IMAGE_BYTES = 20 * 1024 * 1024;

/** The largest dropped file, in bytes. */
export const MAX_FILE_BYTES = 50 * 1024 * 1024;

/** The most files one drop uploads. */
export const MAX_DROP_FILES = 10;

/** Can a drop of `paths` start? Refuses an empty drop and one over the count limit. The
 *  backend checks each item (a folder, a link, a size) before it uploads anything. */
export function planDrop(paths: readonly string[]): { ok: true } | { ok: false; message: string } {
  if (paths.length === 0) return { ok: false, message: "Nothing was dropped." };
  if (paths.length > MAX_DROP_FILES) {
    return { ok: false, message: `Drop at most ${MAX_DROP_FILES} files at a time. Use the Files view to copy more.` };
  }
  return { ok: true };
}

// ---------------------------------------------------------------------------
// The text typed into the prompt
// ---------------------------------------------------------------------------

/** A remote path as one shell word: a backslash before every ASCII character outside
 *  `[A-Za-z0-9/._-]`. Non-ASCII letters are kept. Null when the path holds a control
 *  character, which no escape makes safe to type. Not quoted: an agent CLI reads a quoted path
 *  as text, and every name in it is the backend's own, so only the home folder can need an
 *  escape at all. */
export function escapePosixPath(path: string): string | null {
  let out = "";
  for (const ch of path) {
    const code = ch.codePointAt(0) ?? 0;
    if (code < 0x20 || (code >= 0x7f && code <= 0x9f)) return null;
    if (code < 0x80 && !/[A-Za-z0-9/._-]/.test(ch)) out += "\\";
    out += ch;
  }
  return out;
}

/** How each agent CLI takes an image by path, read by CLI name. A CLI not in this table gets
 *  the plain path. `doc` names the vendor page each row rests on; `verified: false` means the
 *  vendor page does not say a typed path becomes an image attachment, so the row is a manual
 *  check (docs/design/remote-image-paste.md, "Per-CLI form"). */
export const PASTE_PATH_FORM: Readonly<Record<string, { prefix: string; verified: boolean; doc: string }>> = {
  claude: {
    prefix: "",
    verified: true,
    doc: "code.claude.com/docs/en/common-workflows, Work with images: provide an image path",
  },
  copilot: {
    prefix: "@",
    verified: true,
    doc: "docs.github.com use-copilot-cli, Attach images and PDFs: @ followed by the path",
  },
  codex: { prefix: "", verified: false, doc: "Codex CLI reference: -i/--image at launch only" },
  opencode: { prefix: "", verified: false, doc: "opencode TUI page: @ file search, no word on images" },
  pi: { prefix: "", verified: false, doc: "pi docs/usage.md: paste or drag an image; no word on a typed path" },
  agy: { prefix: "", verified: false, doc: "agy CLI reference, Prompt focus keys: no word on a typed path" },
};

/** The prefix `cli` puts before an image path. */
export function pathPrefixFor(cli: string | null): string {
  if (cli === null || !Object.prototype.hasOwnProperty.call(PASTE_PATH_FORM, cli)) return "";
  return PASTE_PATH_FORM[cli].prefix;
}

/** The text a paste types: each path escaped, with the CLI's prefix, joined by one space,
 *  plus ONE trailing space so the human can type straight on. No line break, so no Enter.
 *  Null when a path cannot be escaped (`escapePosixPath`). */
export function pastePathText(paths: readonly string[], cli: string | null): string | null {
  const prefix = pathPrefixFor(cli);
  const words: string[] = [];
  for (const p of paths) {
    const escaped = escapePosixPath(p);
    if (escaped === null) return null;
    words.push(prefix + escaped);
  }
  return words.join(" ") + " ";
}

// ---------------------------------------------------------------------------
// What the human reads
// ---------------------------------------------------------------------------

export const NO_IMAGE = "No image on the clipboard.";
export const UNSUPPORTED_IMAGE = "Only PNG, JPEG, GIF and WebP images can be pasted.";
/** The sentence a failed clipboard read already shows for a text paste. */
export const READ_FAILED = "Paste failed — click the pane and try again.";
export const IN_FLIGHT = "An upload is already in progress.";
export const NEEDS_POSIX = "Image paste needs a machine with a POSIX shell, and this machine's remote shell is cmd.exe.";
export const CONNECT_FIRST = "Connect a pane to this machine first.";
export const MACHINE_GONE = "This pane's machine is no longer saved, so nothing was pasted.";
export const PANE_GONE = "The pane closed or reconnected during the upload, so nothing was pasted.";
export const BAD_PATH = "The machine returned a path that cannot be typed safely, so nothing was pasted.";
/** The same sentence the backend answers a cancelled upload with (`CANCELLED` in remotepaste.rs). */
export const UPLOAD_CANCELLED = "The upload was cancelled, so nothing was pasted.";

/** The refusal of a clipboard image over the limit. */
export function imageTooLarge(): string {
  return `The clipboard image is larger than ${MAX_IMAGE_BYTES / (1024 * 1024)} MiB, so it was not pasted.`;
}

/** A byte count for a sentence: KB below one MB, MB with one decimal above. */
export function formatSize(bytes: number): string {
  if (bytes < 1024 * 1024) return `${Math.max(1, Math.round(bytes / 1024))} KB`;
  return `${(bytes / (1024 * 1024)).toFixed(1)} MB`;
}

/** The progress line of a running upload. */
export function uploadingText(count: number, bytes: number | null, kind: "image" | "file"): string {
  const what = kind === "image" ? (count === 1 ? "image" : "images") : count === 1 ? "file" : "files";
  const size = bytes === null ? "" : ` (${formatSize(bytes)})`;
  return `Uploading ${count} ${what}${size} to the machine…`;
}
