// The Antigravity plugin's files (#3919): the manifest, the hook group and the
// two events the record needs. Every hook command is a relative, shell-free
// command line, because agy's hook shell is not documented
// (https://antigravity.google/docs/hooks/), and cwd is the plugin root
// (https://antigravity.google/docs/build-plugins/).
import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";

const DIR = fileURLToPath(new URL("../src-tauri/agy-plugin/", import.meta.url));
const read = (name: string): string => readFileSync(DIR + name, "utf8");

test("the plugin manifest names the plugin orrerix and carries no absolute path (#3919)", () => {
  const manifest = JSON.parse(read("plugin.json"));
  assert.equal(manifest.name, "orrerix");
  assert.doesNotMatch(read("plugin.json"), /[A-Za-z]:[\\/]/, "no drive-letter path");
});

test("the hook group runs SessionStart and Stop as relative, shell-free command lines (#3919)", () => {
  const hooks = JSON.parse(read("hooks.json"));
  const group = hooks.orrerix;
  assert.ok(group, "the hook group is named orrerix");
  for (const event of ["SessionStart", "Stop"]) {
    const handlers = group[event];
    assert.ok(Array.isArray(handlers) && handlers.length === 1, `${event} has one handler`);
    assert.equal(handlers[0].type, "command", "the handler type is command");
    // The documented form is a relative path, e.g. `node ./scripts/policy.mjs`
    // (https://antigravity.google/docs/build-plugins/).
    assert.equal(handlers[0].command, `node ./record-conversation.cjs ${event}`);
  }
  // Controls: no plugin-root placeholder, no absolute path, and no shell operator in any command.
  const raw = read("hooks.json");
  assert.doesNotMatch(raw, /\$\{PLUGIN_ROOT\}/);
  assert.doesNotMatch(raw, /[A-Za-z]:[\\/]/);
  assert.doesNotMatch(raw, /[|&;<>`]/);
});

test("the hook script reads the two identity variables that Orrerix sets (#3919)", () => {
  const script = read("record-conversation.cjs");
  assert.match(script, /ORRERIX_AGY_HOOK_DIR/);
  assert.match(script, /ORRERIX_AGY_HOOK_KEY/);
});
