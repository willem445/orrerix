// The hook script (#3919) runs as a child process with a fabricated environment
// and stdin, as agy would run it. It writes one file, named by Orrerix's key,
// inside the directory Orrerix named, and only when Orrerix launched the session.
import { test } from "node:test";
import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { existsSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";

const SCRIPT = fileURLToPath(new URL("../src-tauri/agy-plugin/record-conversation.cjs", import.meta.url));
const RECORD = JSON.stringify({ conversationId: "conv-9", workspacePaths: ["C:/w"], modelName: "m" });

/** Run the hook as agy would: `node <script> <Event>`, with the given environment
 *  only (nothing inherited from this test process) and the given stdin. */
function runHook(event: string, env: Record<string, string>, stdin: string, cwd?: string) {
  return spawnSync(process.execPath, [SCRIPT, event], {
    input: stdin,
    cwd,
    env: { PATH: process.env.PATH ?? "", ...env },
    encoding: "utf8",
  });
}

/** A fresh sandbox with a hook directory inside it. The sandbox is removed after. */
function sandbox(fn: (root: string, hookDir: string) => void): void {
  const root = mkdtempSync(path.join(tmpdir(), "orrerix-agyhook-"));
  const hookDir = path.join(root, "agy-hooks");
  mkdirSync(hookDir);
  try {
    fn(root, hookDir);
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
}

test("no identity variable, no write: the hook exits quietly and touches nothing (#3919)", () => {
  sandbox((root) => {
    const r = runHook("SessionStart", {}, RECORD, root);
    assert.equal(r.status, 0, r.stderr);
    assert.deepEqual(readdirSync(root), ["agy-hooks"], "nothing new appeared in the sandbox");
  });
});

test("a session Orrerix launched records its conversation id against its key, for the event it ran on (#3919)", () => {
  sandbox((_root, hookDir) => {
    const r = runHook("SessionStart", { ORRERIX_AGY_HOOK_DIR: hookDir, ORRERIX_AGY_HOOK_KEY: "k-1" }, RECORD);
    assert.equal(r.status, 0, r.stderr);
    const written = JSON.parse(readFileSync(path.join(hookDir, "k-1.json"), "utf8"));
    assert.equal(written.conversationId, "conv-9");
    assert.equal(written.event, "SessionStart");
    assert.deepEqual(written, { conversationId: "conv-9", event: "SessionStart" }, "the record holds the id and the event, and nothing else");
  });
});

test("the Stop event records its own name, so a later record can be told from the first (#3919)", () => {
  sandbox((_root, hookDir) => {
    const r = runHook("Stop", { ORRERIX_AGY_HOOK_DIR: hookDir, ORRERIX_AGY_HOOK_KEY: "k-2" }, RECORD);
    assert.equal(r.status, 0, r.stderr);
    assert.equal(JSON.parse(readFileSync(path.join(hookDir, "k-2.json"), "utf8")).event, "Stop");
  });
});

test("a key that is not one plain name is refused, so the write cannot leave the directory (#3919)", () => {
  sandbox((root, hookDir) => {
    const r = runHook("SessionStart", { ORRERIX_AGY_HOOK_DIR: hookDir, ORRERIX_AGY_HOOK_KEY: "../escape" }, RECORD, root);
    assert.equal(r.status, 0, r.stderr);
    assert.equal(existsSync(path.join(root, "escape.json")), false, "nothing was written beside the directory");
    assert.deepEqual(readdirSync(hookDir), [], "nothing was written inside the directory either");
  });
});

test("a directory that is not absolute is refused, so the write goes nowhere (#3919)", () => {
  sandbox((root) => {
    const r = runHook("SessionStart", { ORRERIX_AGY_HOOK_DIR: "agy-hooks", ORRERIX_AGY_HOOK_KEY: "k-3" }, RECORD, root);
    assert.equal(r.status, 0, r.stderr);
    assert.equal(existsSync(path.join(root, "k-3.json")), false);
    assert.equal(existsSync(path.join(root, "agy-hooks", "k-3.json")), false);
  });
});

test("input that is not a conversation record writes nothing (#3919)", () => {
  sandbox((_root, hookDir) => {
    const env = { ORRERIX_AGY_HOOK_DIR: hookDir, ORRERIX_AGY_HOOK_KEY: "k-4" };
    assert.equal(runHook("SessionStart", env, "not json").status, 0);
    assert.equal(runHook("SessionStart", env, JSON.stringify({ workspacePaths: [] })).status, 0);
    assert.deepEqual(readdirSync(hookDir), [], "neither input left a file");
  });
});

test("the hook answers on stdout with a JSON object in every case, as the documented contract asks (#3919)", () => {
  sandbox((root, hookDir) => {
    const env = { ORRERIX_AGY_HOOK_DIR: hookDir, ORRERIX_AGY_HOOK_KEY: "k-5" };
    // A session Orrerix launched, one it did not, and input that is not a record.
    assert.deepEqual(JSON.parse(runHook("SessionStart", env, RECORD).stdout), {});
    assert.deepEqual(JSON.parse(runHook("SessionStart", {}, RECORD, root).stdout), {});
    assert.deepEqual(JSON.parse(runHook("Stop", env, "not json").stdout), {});
  });
});

test("a key that names a Windows device is refused, so no file named CON.json is written (#3919)", () => {
  sandbox((_root, hookDir) => {
    const r = runHook("SessionStart", { ORRERIX_AGY_HOOK_DIR: hookDir, ORRERIX_AGY_HOOK_KEY: "CON" }, RECORD);
    assert.equal(r.status, 0, r.stderr);
    assert.deepEqual(readdirSync(hookDir), [], "Windows opens CON as a device, so the name is refused");
  });
});

test("an id one character past the 64-character limit is not recorded, and one at the limit is (#3919)", () => {
  sandbox((_root, hookDir) => {
    const env = { ORRERIX_AGY_HOOK_DIR: hookDir, ORRERIX_AGY_HOOK_KEY: "k-7" };
    runHook("SessionStart", env, JSON.stringify({ conversationId: "a".repeat(65) }));
    assert.deepEqual(readdirSync(hookDir), [], "a 65-character id is refused");
    runHook("SessionStart", env, JSON.stringify({ conversationId: "a".repeat(64) }));
    assert.equal(JSON.parse(readFileSync(path.join(hookDir, "k-7.json"), "utf8")).conversationId, "a".repeat(64));
  });
});

test("the user's last prompt and the transcript path are not written, and a payload field cannot rename the event (#3919)", () => {
  sandbox((_root, hookDir) => {
    // A payload that carries the user's last prompt, and a field that tries to rename the event.
    const payload = JSON.stringify({
      conversationId: "conv-10",
      lastUserInput: "my token is SECRET123",
      transcriptPath: "C:/x/t.jsonl",
      event: "spoofed",
    });
    const r = runHook("SessionStart", { ORRERIX_AGY_HOOK_DIR: hookDir, ORRERIX_AGY_HOOK_KEY: "k-8" }, payload);
    assert.equal(r.status, 0, r.stderr);
    const text = readFileSync(path.join(hookDir, "k-8.json"), "utf8");
    assert.doesNotMatch(text, /SECRET123|transcriptPath/, "nothing from the prompt or the paths is on disk");
    assert.deepEqual(JSON.parse(text), { conversationId: "conv-10", event: "SessionStart" });
  });
});
