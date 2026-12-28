# Image paste into a remote agent pane (#3979)

Status: shipped. Part of the remote agent panes epic (#3949,
[`remote-agent-panes.md`](remote-agent-panes.md)). User page:
[`../features/ssh-panes.md`](../features/ssh-panes.md), "Paste an image into a remote agent".

## The problem

A remote agent pane runs the agent CLI on another machine, inside the local `ssh` client. The
CLI's own image paste (`Ctrl+V`, or `Alt+V` on Windows) reads the clipboard of the machine the
CLI runs on. That is not the clipboard of the human at this desk. So a screenshot cannot reach a
remote agent, short of copying the file over by hand.

Orrerix fixes this on its own side. It reads the image on this PC's clipboard, copies it to the
machine over the pane's own SSH settings, and types the remote path into the prompt. Nothing is
installed on the machine.

## Behaviour

| Gesture | Pane | Result |
| --- | --- | --- |
| `Alt+V` | Remote agent pane, POSIX machine | Orrerix always takes the key. An image on the clipboard is uploaded and its path is typed. No image: a toast says so. |
| `Ctrl+V` / `Ctrl+Shift+V` | Any SSH pane, POSIX machine | Text first, as before. Only when the clipboard has no text and has an image, the image is uploaded and its path is typed. |
| A file dropped from Explorer on the terminal | Any SSH pane, POSIX machine | Each regular file is uploaded, and the paths are typed in drop order. |
| Any of them | Local pane | Unchanged. |
| `Alt+V`, `Ctrl+V` | SSH pane on a `cmd` machine | Unchanged. A drop says that image paste needs a POSIX machine. |

A "remote agent pane" is an SSH pane with a far-end CLI (`isSshPane && sshDefaultCli !== null`).
A plain SSH shell keeps `Alt+V`, because emacs and readline users bind it. It still gets the
paste-key and drop paths: an empty text paste was a no-op there anyway.

The typed text is the paths, each escaped, joined by one space, plus one trailing space. There is
no Enter: the human adds words and sends.

### Why `Alt+V` is taken without first reading the clipboard

The key handler must decide synchronously, because `preventDefault` cannot wait. The clipboard
read is asynchronous. In a remote agent pane the CLI's own `Alt+V` can only read the far
machine's clipboard, so taking the key loses nothing the human could use. No keystroke is
replayed to the PTY. `keyDisposition` (`src/pasteflow.ts`) is not changed and still answers
"pass" for `Alt+V`; the remote decision runs before it in `src/panecompose.ts`, because it reads
pane facts that `keyDisposition` deliberately has no input for.

### Why text wins on the paste key

A cell range copied from a spreadsheet puts text AND an image on the clipboard. The human means
the text. So the image fallback runs only when the text read succeeded and was empty.

### The setting

`settings.json` has `remoteImagePaste` (default `true`), beside `pasteOnPlainCtrlV`. Off gives
`Alt+V` back to the CLI and stops the image fallback of the paste key and the drop. The reason is
the one #370 gave for `pasteOnPlainCtrlV`: a multiplexer must not take a key from the program in
the pane with no way back.

### The machine's shell is read before the key

The `Alt+V` decision needs to know whether the machine runs `cmd`, and the machine store is read
asynchronously. `src/remotepaste.ts` keeps a copy of every machine's `remoteShell`, read once
when the first pane opens and again on every gesture. The decision reads that copy; an unread
machine counts as POSIX, the default of every profile. Every run reads the store again and
refuses a `cmd` machine whatever the copy said. Residual, stated: a machine changed to `cmd` in
the Remote machines dialog takes one `Alt+V` that it should have passed, which ends in the
POSIX toast and types nothing; the next one passes.

## Components

```text
keydown (panecompose.ts)                      drop (remotepastedrop.ts, one window listener)
   | isImagePasteKey + remoteImagePasteApplies     | hit-test the point -> pane
   v                                               v
runRemotePaste(pane, what)                    (remotepaste.ts)
   1. one upload per pane at a time (SubmitLatch, keyed by pane in a WeakMap)
   2. the clipboard image (clipboard.ts readClipboardImage) | the dropped local paths
   3. the machine from sshProfilesStore -> refuse cmd, refuse a missing machine
   4. hostArgsFor(machine)                          (null -> "connect a pane first")
   5. remote_paste_upload(id, request)  --> src-tauri/src/remotepaste.rs
                                             one ssh child per file, bytes on stdin
   6. the reply: absolute remote paths
   7. same pane, same ptyId -> pane.term.paste(pastePathText(paths, cli))
```

| File | Holds |
| --- | --- |
| `src/remotepastemodel.ts` | The pure rules: when a gesture applies, the clipboard type order, the limits, `escapePosixPath`, `PASTE_PATH_FORM`, `pastePathText`, `planDrop`, the sentences. Tested in `test/remotepastemodel.test.ts`. |
| `src/remotepaste.ts` | The bridge to the two commands, the shell copy, and `runRemotePaste`. The only module that names the commands. |
| `src/remotepastedrop.ts` | The one `onFileDrop` subscription and its hit test. |
| `src/clipboard.ts` | `readClipboardImage`. |
| `src/pasteflow.ts` | `isImagePasteKey`. |
| `src-tauri/src/remotepaste.rs` | The far script, the names, the checks, the runner, the cancel registry and the two commands. Tested in `src-tauri/tests/remotepaste.rs`. |

The drop listener starts from `PaneCompose`, which registers every pane, not from `main.ts`. A
drop is answered for a pane only when its facts say so at drop time, so a local pane registers
and is never acted on. This keeps the listener out of `main.ts`, which is at its file-size
ceiling (`test/filebudget.test.ts`).

## The command surface

`remote_paste_upload(id, request) -> { paths }` and `remote_paste_cancel(id)`. Both are `async`
and hand their whole body to `crate::blocking::run_blocking`; neither can panic on input, and
every lock uses `lock_safe`. The upload waits for its end, because a paste is short and the
caller needs the paths. App exit cancels every running paste where it cancels the file transfers.
One breadcrumb per upload names the outcome's variant (`ok`, `refused`, `failed`, `cancelled`,
`no-ssh`), never a path or a byte.

The request carries the host arguments and either `{ kind: "image", dataB64, ext }` or
`{ kind: "files", paths }`. The image crosses IPC as base64, because the transport carries JSON
objects. It is never written to a local file, so there is no local file to sweep.

### Why the webview reads the clipboard

`navigator.clipboard.read()` already hands a copied bitmap over as `image/png`. `arboard` and the
Tauri clipboard plugin stay out for the reason [`clipboard.md`](clipboard.md) records (a
getrandom path, CLAUDE.md constraint 2), and a hand-written Win32 reader would be Windows-only
code that also needs a PNG encoder. WebView2 asks the host for the clipboard-read permission, and
wry 0.55 (`webview2/mod.rs`, `PermissionRequested`) answers it with allow, so the packaged app
does not prompt. Limit: a file copied in Explorer is not visible to `clipboard.read()`; the drop
covers files.

### Why a dedicated ssh child and not the file transfer

The transfer job (`remotexfer.rs`) is the wrong tool, for four reasons. `sftp` cannot report
`$HOME`, and the CLI needs an absolute path. A private folder needs `umask`, `chmod`, an atomic
rename and an age sweep, which is one `sh` script but four `sftp` commands and no sweep.
`check_upload_leaf` refuses names with `* ? [ ] { }`. The job API streams events and belongs to
the Files view's model. What is reused is the transport rules: `check_host_words`,
`PROBE_OPTIONS`, `read_bounded_line`, `new_nonce` (`remoteprobe.rs`), `resolve_ssh`, `enrol`,
`release`, `no_console`, `drain_tail` (`sshtest.rs`) and `one_paragraph` (`remotexfer.rs`).

## The far side

Command line: `ssh <PROBE_OPTIONS> <host args> -- exec sh -c '<PASTE_SCRIPT>'`. Stdin: line 1
the file name, line 2 the byte count, then the bytes until the end of input. One child per file:
a frame of several files needs a reader that stops at a byte count (`head -c`), and only GNU
`head` is known to stop reading there. One child per file needs only `cat`.

The script is a constant (`PASTE_LINES`). Its rules:

1. No single quote and no line break in its text. A test asserts both.
2. No value is spliced into code. The name and the count are stdin lines, checked by `case`
   before use (the name only `[A-Za-z0-9._-]` and no leading dot, the count only digits), and
   used only inside double quotes.
3. The folder is `${XDG_CACHE_HOME:-$HOME/.cache}/orrerix/paste`: outside any repository, named
   for the app so a human can find it, and private. `umask 077` makes the file `0600`, and
   `chmod 700` on `orrerix` and `paste` is required to succeed (exit 4 otherwise), because a
   folder the script cannot make private must not receive the file.
4. The file is written as `.part.<pid>.<name>`, its size is compared with the header, and only
   then is it renamed. A dropped connection leaves a `.part` file that the next sweep removes,
   never a short image under its final name.
5. Every upload first removes the files of the folder that are 7 days old or older
   (`find -mtime +6`). Nothing removes a file when a pane closes: a CLI may read an image from
   an earlier turn, and no code here knows when a conversation ends. `find -exec ... \;` is used
   rather than `+`, which some busybox builds leave out.

Exit codes: 3 a header line is missing or refused, 4 the folder cannot be made private, 5 the
write or the rename failed, 6 the count differs. On success it prints `P TAB <path>`.

### The backend makes the name

The machine never chooses a name, and no caller text becomes one except through the sanitizer.

- Clipboard image: `<unix seconds>-<16 hex>.<ext>`. Seconds, because std has no calendar
  arithmetic and the name needs none. The hex comes from std's `RandomState` (`new_nonce`,
  constraint 2). `ext` is one of `png jpg gif webp`, and the bytes must start with that
  format's signature, or the paste is refused.
- Dropped file: `<unix seconds>-<16 hex>-<leaf>`, where every character of the local name
  outside `[A-Za-z0-9._-]` becomes `_`, a leading `.` becomes `_`, the result is cut to 80 bytes,
  and an empty result is `file`.

The extension is appended to the name outside any `format!` template, so the file-name scan of
`src-tauri/tests/pathseg.rs` has nothing to allow.

### The reply

The backend keeps the last line that starts with `P` TAB, because a login banner or an rc file
may print other lines first. It accepts the path only when it is absolute, has no control
character, is at most 1,024 bytes, and ends with `/` plus the exact name it sent.

### Limits

Constants in `remotepaste.rs`, mirrored in `remotepastemodel.ts` for an early refusal; a test
reads the Rust file and fails when the two differ.

| Limit | Value |
| --- | --- |
| Clipboard image | 20 MiB. The base64 text is length-checked before it is decoded. |
| Dropped file | 50 MiB each, 10 files per drop, regular files only (`symlink_metadata`: a folder or a link is refused, and the toast names the Files view). |
| Deadline per file | 30 s plus 1 s per 64 KiB, at most 15 minutes. |
| Cancel | The child is killed within one 25 ms poll step. |

A batch that fails types nothing. The files it already sent age out on the machine.

## What is typed into the terminal

`pane.markFirstInput()`, then `pane.term.paste(text)`: the same xterm call as a text paste. It
adds the bracketed-paste markers only when the program asked for them, and writes the text as one
piece, so the trailing space is inside the markers. `PaneCompose.pasteToTerminal` is not used: it
trims the space away.

`escapePosixPath` puts a backslash before every ASCII character outside `[A-Za-z0-9/._-]` and
keeps non-ASCII letters. A path with a control character is refused. The path is not quoted: an
agent CLI reads a quoted path as text. In practice only the home folder can need an escape,
because every name is the backend's own.

**The target is the pane that started the paste.** The text goes in only if that pane is not
disposed and still has the `ptyId` it had at the start. Otherwise nothing is typed and a toast
says so. While the upload runs, a 500 ms watch cancels it as soon as the pane closes or
reconnects, so no `ssh` child outlives the prompt it was for. A focus move does not cancel the
paste: the path belongs to the prompt it was asked for.

**A cancel always wins.** The run keeps its own `cancelled` flag, set by **Cancel** and by the
pane watch, and reads it after the upload returns. So a cancel that reaches the backend too late
to stop the child, or before the backend registered the id, still types nothing. The backend
registers the id first, before it checks or decodes the request, so a cancel during the decode of
a large image also finds its flag.

### Per-CLI form

`PASTE_PATH_FORM` is a table read by CLI name; a CLI not in it gets the plain path. The vendor
pages below were read on 2026-12-27.

| CLI | What the vendor reference says | State | Form |
| --- | --- | --- | --- |
| claude | `code.claude.com/docs/en/common-workflows`, *Work with images*: "Provide an image path to Claude, for example 'Analyze this image: /path/to/your/image.png'". | Documented | plain path |
| copilot | `docs.github.com`, *Use Copilot CLI*, *Attach images and PDFs*: "Reference the file in your prompt using `@` followed by the path to the file." | Documented | `@` + path |
| codex | The CLI reference documents `-i/--image` at launch only. | UNVERIFIED | plain path |
| opencode | The TUI page documents `@` file search, with no word on images. | UNVERIFIED | plain path |
| pi | `docs/usage.md`: "Paste an image or drag it into a compatible terminal." No word on a typed path. | UNVERIFIED | plain path |
| agy | CLI reference, *Prompt focus keys*: `Ctrl+V / Alt+V` "Pastes text, image files, or clipboard blocks". No word on a typed path. | UNVERIFIED | plain path |

For every UNVERIFIED row the typed path is still correct text: the agent can open the file with
its own tools. Whether the CLI turns it into an attachment is a manual check, not a claim.

## Security

- **Remote shell injection** is closed by construction: a constant script, values on stdin, and
  names from a closed alphabet that the backend makes. Tests run the real script under a local
  `sh` with the names `$(touch pwned)`, `../x`, `a b` and an empty line, and assert that each
  exits 3 and leaves the folder tree unchanged.
- **Host arguments** reach `ssh`, so `-o ProxyCommand=...` runs a local command: the posture of
  `ssh_test_connection` and `remote_xfer_start`, with the webview trusted. A word after the
  destination is refused (`check_host_shape`), so the caller never chooses what runs on the far
  side.
- **A machine that lies** can only return a path that fails the reply check, or one that passes
  and names its own file. The text goes to a CLI on that same machine.
- **Local files**: the backend reads only paths a drop gave, only regular files, up to the cap.
- **No log**: one breadcrumb with a variant name.
- **The clipboard** is read only on a key the human pressed. OSC 52 read requests stay ignored.
- **Auth**: `BatchMode=yes`. A machine that needs a typed password cannot take an upload, as with
  the Files view, and the toast says to load the key with `ssh-add`.

## Failure modes

| Failure | What the human sees |
| --- | --- |
| No image on the clipboard (`Alt+V`) | "No image on the clipboard." The paste key stays silent, as its empty paste always was. |
| An image of another type | "Only PNG, JPEG, GIF and WebP images can be pasted." |
| The clipboard cannot be read | "Paste failed — click the pane and try again." (`Alt+V` only.) |
| Over a limit | A sentence with the limit. |
| `cmd` machine | `Alt+V` and the paste key pass through. A drop says image paste needs a POSIX machine. |
| No resolved address for a machine with a resolve-host command | "Connect a pane to this machine first." |
| A login prompt, an unknown host key, no route, a timeout | One sentence from the end of ssh's stderr, `one_paragraph`-shaped. |
| A full far disk, a size mismatch | "The upload did not arrive whole, so nothing was pasted." |
| The pane closed or reconnected during the upload | The upload is cancelled, nothing is typed, one toast. |
| The human pressed **Cancel** | "The upload was cancelled, so nothing was pasted." Nothing is typed, even when the upload had already finished. |
| A second paste in the same pane while one runs | The running upload's progress toast, with **Cancel**, shows again. Before that toast exists: "An upload is already in progress." A held `Alt+V` starts one paste: key repeats stay taken and start nothing. |

An upload that takes longer than 400 ms shows a progress toast with the count, the size of a
clipboard image, and a **Cancel** button. The toast stays until its run ends (its timeout only
bounds a run that never ends: a full drop at the 15-minute ceiling per file). Each run owns its
toast by its id, so the end of one pane's upload never hides another pane's toast. There is no
percent bar: the writer to ssh's stdin knows its byte count, so one can be added later without a
new protocol.

## Out of scope

A `cmd` machine. A file copied in Explorer and pasted with a key. A percent bar. Deleting uploads
when a pane closes. Image paste into a LOCAL pane: the local CLI reads the local clipboard itself.
A helper program on the machine.

## Tests, and what has none

- `test/remotepastemodel.test.ts`: every crossing of pane kind, far-end CLI, setting, shell and
  gesture; the clipboard type order; `escapePosixPath`, proved against a real `sh` where one
  exists; the typed text; the per-CLI table; the drop limits; the limits equal the Rust ones.
- `test/pasteflow.test.ts`: `Alt+V` is the image key, `Ctrl+Alt+V` and `Alt+Shift+V` are not,
  and `keyDisposition` still passes `Alt+V`.
- `test/settings.test.ts`: the setting round-trips and falls back per key.
- `src-tauri/tests/remotepaste.rs`: the script and the arguments, the names, the signatures, the
  reply, the limits (counting the children a refused request starts: none), the runner against
  a fake far side on every platform (bytes `00 0A 0D 1A FF` and 1 MiB of mixed bytes arrive
  unchanged, the deadline, cancel, a short body), the real script under `sh` on unix (modes,
  sweep, hostile names, a short body), and the registry.

`src/panecompose.ts`, `src/remotepaste.ts` and `src/remotepastedrop.ts` are DOM and I/O glue
with no test file of their own, by the repo's convention. What they do is on the manual
checklist of the PR.
