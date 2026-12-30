// Image paste into a remote agent pane (#3979) — the pure rules in remotepastemodel.ts: when a
// gesture applies, which clipboard image is taken, how a remote path is typed, which CLI gets
// which form, the drop limits, and that the size limits equal the backend's.
import { test } from "node:test";
import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { readFileSync } from "node:fs";
import {
  remoteImagePasteApplies,
  posixRefusal,
  pickClipboardImage,
  escapePosixPath,
  pastePathText,
  pathPrefixFor,
  planDrop,
  PASTE_PATH_FORM,
  MAX_IMAGE_BYTES,
  MAX_FILE_BYTES,
  MAX_DROP_FILES,
  NEEDS_POSIX,
  UPLOAD_CANCELLED,
  type PasteFacts,
  type PasteGesture,
} from "../src/remotepastemodel.ts";

// ---------- when a gesture applies ----------

const GESTURES: readonly PasteGesture[] = ["alt-v", "paste-key", "drop"];

/** The rule as a table, written out independently of the implementation. */
function expected(f: PasteFacts, g: PasteGesture): boolean {
  if (!f.ssh || !f.enabled) return false;
  if (g === "alt-v") return f.remoteCli !== null && f.shell !== "cmd";
  if (g === "paste-key") return f.shell !== "cmd";
  return true;
}

function allFacts(): PasteFacts[] {
  const out: PasteFacts[] = [];
  for (const ssh of [true, false])
    for (const remoteCli of ["claude", null])
      for (const enabled of [true, false])
        for (const shell of ["posix", "cmd", null] as const) out.push({ ssh, remoteCli, enabled, shell });
  return out;
}

test("every crossing of pane x CLI x setting x shell x gesture gives the tabled answer", () => {
  let checked = 0;
  for (const f of allFacts()) {
    for (const g of GESTURES) {
      assert.equal(remoteImagePasteApplies(f, g), expected(f, g), `${JSON.stringify(f)} ${g}`);
      checked++;
    }
  }
  assert.equal(checked, 2 * 2 * 2 * 3 * 3, "the whole cross product was walked");
});

test("Alt+V applies only in a remote agent pane: an SSH pane WITH a far-end CLI", () => {
  const base: PasteFacts = { ssh: true, remoteCli: "claude", enabled: true, shell: "posix" };
  assert.equal(remoteImagePasteApplies(base, "alt-v"), true);
  assert.equal(remoteImagePasteApplies({ ...base, remoteCli: null }, "alt-v"), false, "a plain SSH shell keeps Alt+V");
  assert.equal(remoteImagePasteApplies({ ...base, shell: null }, "alt-v"), true, "an unread shell counts as POSIX");
});

test("the paste key and a drop apply to ANY SSH pane, agent or plain shell", () => {
  for (const remoteCli of ["copilot", null]) {
    const f: PasteFacts = { ssh: true, remoteCli, enabled: true, shell: "posix" };
    assert.equal(remoteImagePasteApplies(f, "paste-key"), true, `${remoteCli}`);
    assert.equal(remoteImagePasteApplies(f, "drop"), true, `${remoteCli}`);
  }
});

test("a local pane never applies, whatever else is true — its CLI reads the local clipboard itself", () => {
  for (const f of allFacts().filter((x) => !x.ssh)) {
    for (const g of GESTURES) assert.equal(remoteImagePasteApplies(f, g), false, `${JSON.stringify(f)} ${g}`);
  }
});

test("the setting off returns every gesture to its old behaviour", () => {
  for (const f of allFacts().filter((x) => !x.enabled)) {
    for (const g of GESTURES) assert.equal(remoteImagePasteApplies(f, g), false, `${JSON.stringify(f)} ${g}`);
  }
});

test("a cmd machine keeps Alt+V and the paste key; a drop still applies so the run can say why", () => {
  const cmd: PasteFacts = { ssh: true, remoteCli: "claude", enabled: true, shell: "cmd" };
  assert.equal(remoteImagePasteApplies(cmd, "alt-v"), false);
  assert.equal(remoteImagePasteApplies(cmd, "paste-key"), false);
  assert.equal(remoteImagePasteApplies(cmd, "drop"), true);
  assert.equal(posixRefusal("drop"), NEEDS_POSIX);
  assert.equal(posixRefusal("alt-v"), NEEDS_POSIX);
  assert.equal(posixRefusal("paste-key"), null, "the paste key stays silent, as its empty paste always was");
});

test("control: neither 'refuse everything' nor 'accept everything' matches the table", () => {
  const answers = allFacts().flatMap((f) => GESTURES.map((g) => expected(f, g)));
  assert.ok(answers.includes(true) && answers.includes(false), "the table has both answers");
  // So a constant implementation, either way, fails the crossing test above.
});

// ---------- the clipboard image ----------

test("png beats jpeg beats gif beats webp", () => {
  assert.deepEqual(pickClipboardImage(["image/webp", "image/gif", "image/jpeg", "image/png"]), { mime: "image/png", ext: "png" });
  assert.deepEqual(pickClipboardImage(["image/webp", "image/gif", "image/jpeg"]), { mime: "image/jpeg", ext: "jpg" });
  assert.deepEqual(pickClipboardImage(["image/webp", "image/gif"]), { mime: "image/gif", ext: "gif" });
  assert.deepEqual(pickClipboardImage(["image/webp"]), { mime: "image/webp", ext: "webp" });
});

test("no supported image type gives null, and text types are ignored", () => {
  assert.equal(pickClipboardImage([]), null);
  assert.equal(pickClipboardImage(["text/plain", "text/html"]), null);
  assert.equal(pickClipboardImage(["image/bmp", "image/svg+xml"]), null);
  assert.deepEqual(pickClipboardImage(["text/plain", "text/html", "image/png"]), { mime: "image/png", ext: "png" });
});

// ---------- escaping a remote path ----------

test("a path of safe characters is unchanged", () => {
  const p = "/home/me/.cache/orrerix/paste/1700000000-0123456789abcdef.png";
  assert.equal(escapePosixPath(p), p);
});

test("each shell-special ASCII character gets exactly one backslash", () => {
  for (const ch of [" ", "'", '"', "$", "`", ";", "&", "(", ")", "*", "~", "|", "<", ">", "?", "[", "#", "!", "\\", "=", "{"]) {
    assert.equal(escapePosixPath(`/a${ch}b`), `/a\\${ch}b`, JSON.stringify(ch));
  }
});

test("non-ASCII letters are kept; a control character is refused", () => {
  assert.equal(escapePosixPath("/home/jürgen/日本/x.png"), "/home/jürgen/日本/x.png");
  for (const bad of ["/a\nb", "/a\rb", "/a\tb", "/a\u0000b", "/a\u001bb", "/a\u007fb", "/a\u0085b"]) {
    assert.equal(escapePosixPath(bad), null, JSON.stringify(bad));
  }
});

function shAvailable(): boolean {
  const probe = spawnSync("sh", ["-c", "exit 0"], { encoding: "utf8" });
  return probe.error === undefined && probe.status === 0;
}
const SH_AVAILABLE = shAvailable();

/** Run `script` in sh, handed over on STDIN rather than as a `-c` argument: on Windows a
 *  command-line argument goes through the C runtime's quoting rules first, which eat
 *  backslashes before sh ever sees them, and that would test the transport, not the escape. */
function runSh(script: string) {
  return spawnSync("sh", ["-s"], { input: script, encoding: "utf8" });
}

test("the real proof: sh reads every escaped path back as the original path", { skip: !SH_AVAILABLE }, () => {
  const awkward = [
    "/home/me/.cache/orrerix/paste/1700000000-0123456789abcdef.png",
    "/home/my user/x y.png",
    "/home/o'brien/\"q\"/a.png",
    "/srv/$HOME/`id`/$(touch pwned)/a;b&c|d.png",
    "/tmp/*/?/[x]/{a,b}/~/#c/!e/=f/%g/^h.png",
    "/home/jürgen/日本/x.png",
    "~/x.png",
    "/a\\b.png",
  ];
  let checked = 0;
  for (const p of awkward) {
    const escaped = escapePosixPath(p);
    assert.ok(escaped !== null, p);
    const out = runSh(`printf %s ${escaped}`);
    assert.equal(out.status, 0, `${p}: ${out.stderr}`);
    assert.equal(out.stdout, p, `sh read ${escaped} as ${JSON.stringify(out.stdout)}`);
    checked++;
  }
  assert.equal(checked, awkward.length);
  // Control: the UNESCAPED form of the same paths does not survive, so the check can fail.
  const raw = runSh(`printf %s ${awkward[1]}`);
  assert.notEqual(raw.stdout, awkward[1]);
});

// ---------- the pasted text ----------

const A = "/home/me/.cache/orrerix/paste/1-a.png";
const B = "/home/me/.cache/orrerix/paste/2-b.png";

test("the pasted text ends with exactly one space, keeps the order and holds no line break", () => {
  const text = pastePathText([A, B], "claude");
  assert.equal(text, `${A} ${B} `);
  assert.ok(text !== null && text.endsWith(" ") && !text.endsWith("  "));
  assert.ok(!/[\r\n]/.test(text ?? ""), "no line break, so no Enter");
  assert.equal(pastePathText([B, A], "claude"), `${B} ${A} `, "drop order is kept");
});

test("copilot gets @ before each path, by the vendor's attach form", () => {
  assert.equal(pastePathText([A, B], "copilot"), `@${A} @${B} `);
});

test("a CLI the table does not name, and no CLI at all, get the plain path", () => {
  assert.equal(pastePathText([A], "some-future-cli"), `${A} `);
  assert.equal(pastePathText([A], null), `${A} `);
  assert.equal(pastePathText([A], "constructor"), `${A} `, "a prototype key such as constructor gets the plain path");
  assert.equal(pathPrefixFor("toString"), "");
});

test("a path that cannot be escaped refuses the whole paste", () => {
  assert.equal(pastePathText([A, "/home/x\ny.png"], "claude"), null);
});

test("the per-CLI table reads by name: only copilot carries a prefix, and every row cites a page", () => {
  const prefixed = Object.entries(PASTE_PATH_FORM).filter(([, r]) => r.prefix !== "").map(([k]) => k);
  assert.deepEqual(prefixed, ["copilot"]);
  for (const [cli, row] of Object.entries(PASTE_PATH_FORM)) assert.ok(row.doc.length > 0, cli);
  // Only the two CLIs whose vendor pages say a path attaches an image are marked verified.
  const verified = Object.entries(PASTE_PATH_FORM).filter(([, r]) => r.verified).map(([k]) => k).sort();
  assert.deepEqual(verified, ["claude", "copilot"]);
});

// ---------- drops ----------

test("a drop of 0 or of 11 files is refused with a sentence; 10 pass", () => {
  const files = (n: number) => Array.from({ length: n }, (_, i) => `C:\\x\\f${i}.png`);
  const none = planDrop([]);
  assert.equal(none.ok, false);
  const eleven = planDrop(files(MAX_DROP_FILES + 1));
  assert.ok(!eleven.ok && /at most 10 files/.test(eleven.message) && /Files view/.test(eleven.message));
  assert.deepEqual(planDrop(files(MAX_DROP_FILES)), { ok: true });
  assert.deepEqual(planDrop(files(1)), { ok: true });
});

// ---------- the limits equal the backend's ----------

/** The value of `pub const NAME: <type> = <a * b * c>;` in the Rust source. */
function rustConst(src: string, name: string): number {
  const m = new RegExp(`pub const ${name}: \\w+ = ([0-9_ *]+);`).exec(src);
  assert.ok(m, `${name} not found in remotepaste.rs`);
  return m[1]
    .split("*")
    .map((part) => Number(part.trim().replace(/_/g, "")))
    .reduce((a, b) => a * b, 1);
}

test("the size and count limits equal the constants in src-tauri/src/remotepaste.rs", () => {
  const src = readFileSync(new URL("../src-tauri/src/remotepaste.rs", import.meta.url), "utf8");
  assert.equal(MAX_IMAGE_BYTES, rustConst(src, "MAX_IMAGE_BYTES"));
  assert.equal(MAX_FILE_BYTES, rustConst(src, "MAX_FILE_BYTES"));
  assert.equal(MAX_DROP_FILES, rustConst(src, "MAX_DROP_FILES"));
  // Control: the reader really parses a product, so equality is not a coincidence of NaN.
  assert.equal(rustConst("pub const X: u64 = 2 * 3 * 1_0;", "X"), 60);
});

test("the cancelled sentence equals the backend's, so a cancel reads the same from either side", () => {
  const src = readFileSync(new URL("../src-tauri/src/remotepaste.rs", import.meta.url), "utf8");
  const m = /pub const CANCELLED: &str = "([^"]*)";/.exec(src);
  assert.ok(m, "CANCELLED not found in remotepaste.rs");
  assert.equal(UPLOAD_CANCELLED, m[1]);
});
