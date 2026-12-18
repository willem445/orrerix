// The power presets (#3952) — machinepresets.ts. Data, so the tests pin the properties the
// rest of the feature leans on: every placeholder is declared and fillable, every command
// fits the profile's bounds, a command that will run through cmd.exe holds no word cmd
// refuses, and each preset's commands survive the dialog's text round trip.
import { test } from "node:test";
import assert from "node:assert/strict";
import { CUSTOM_PRESET_ID, MACHINE_PRESETS, PLACEHOLDER_NAMES, presetById, statusWordsFor } from "../src/machinepresets.ts";
import { argvToText, fillPlaceholders, placeholdersIn, textToArgv, unfilledPlaceholders } from "../src/machinepowermodel.ts";
import { normalizeSshProfile, powerArgvOrNull } from "../src/sshprofile.ts";

/** The characters src-tauri/src/machinecmd.rs refuses in a `.cmd` shim's words. */
const CMD_UNSAFE = /["%^&|<>\r\n]/;

const VALUES = Object.fromEntries(PLACEHOLDER_NAMES.map((n) => [n, `${n}-value`]));

function commandsOf(p: (typeof MACHINE_PRESETS)[number]): [string, readonly string[]][] {
  const list: [string, readonly string[]][] = [
    ["start", p.start],
    ["stop", p.stop],
    ["status", p.status],
  ];
  if (p.resolveHost) list.push(["resolveHost", p.resolveHost]);
  return list;
}

test("the five presets the issue names are there, with unique ids", () => {
  assert.deepEqual(
    MACHINE_PRESETS.map((p) => p.id),
    ["aws", "azure", "gcp", "hyperv"],
    "custom is the absence of a preset, so it has no row"
  );
  assert.equal(new Set(MACHINE_PRESETS.map((p) => p.id)).size, MACHINE_PRESETS.length);
  assert.equal(presetById(CUSTOM_PRESET_ID), null);
  assert.equal(presetById("nope"), null);
  assert.equal(statusWordsFor(CUSTOM_PRESET_ID), null);
  assert.notEqual(statusWordsFor("aws"), null);
});

test("each preset declares exactly the placeholders its commands use", () => {
  for (const p of MACHINE_PRESETS) {
    const used = placeholdersIn(p.start, p.stop, p.status, p.resolveHost);
    assert.deepEqual([...used].sort(), [...p.placeholders].sort(), p.id);
    assert.ok(p.placeholders.length > 0, `${p.id} asks for something`);
  }
});

test("filling every declared placeholder leaves nothing unfilled, and the result is a storable command", () => {
  for (const p of MACHINE_PRESETS) {
    for (const [role, argv] of commandsOf(p)) {
      const filled = fillPlaceholders(argv, VALUES);
      assert.deepEqual(unfilledPlaceholders(filled), [], `${p.id} ${role}`);
      assert.notEqual(powerArgvOrNull(filled), null, `${p.id} ${role} fits the profile bounds`);
      assert.ok(filled.some((w) => w.includes("-value")), `${p.id} ${role}: a value really landed`);
    }
    // Positive control for the check above: the unfilled template is NOT clean.
    assert.notDeepEqual(unfilledPlaceholders(p.status), [], `${p.id} template still has placeholders`);
  }
});

test("a preset's commands pass through the dialog's text form unchanged", () => {
  for (const p of MACHINE_PRESETS) {
    for (const [role, argv] of commandsOf(p)) {
      const filled = fillPlaceholders(argv, VALUES);
      const parsed = textToArgv(argvToText(filled));
      assert.deepEqual(parsed.ok && parsed.argv, filled, `${p.id} ${role}`);
    }
  }
});

test("a command that can run through cmd.exe holds no word cmd.exe would refuse", () => {
  let checked = 0;
  for (const p of MACHINE_PRESETS) {
    for (const [role, argv] of commandsOf(p)) {
      // PowerShell is an .exe: no cmd.exe reads its words, so its script may use `|`.
      if (argv[0] === "powershell") continue;
      checked += 1;
      for (const w of fillPlaceholders(argv, VALUES)) assert.equal(CMD_UNSAFE.test(w), false, `${p.id} ${role}: ${w}`);
    }
  }
  assert.ok(checked >= 9, `the scan reached the cloud presets (${checked})`);
  // Positive controls: the check does flag what it is for, and the PowerShell preset does
  // use a character the check refuses — which is why it is excluded by program, not skipped blindly.
  assert.equal(CMD_UNSAFE.test("a|b"), true);
  assert.equal(CMD_UNSAFE.test("100%"), true);
  assert.ok(MACHINE_PRESETS.some((p) => p.resolveHost?.some((w) => CMD_UNSAFE.test(w))));
});

test("every preset id is one the profile accepts, and no preset names a secret", () => {
  for (const p of MACHINE_PRESETS) {
    const kept = normalizeSshProfile({ id: "i", name: "n", destination: "h", powerPreset: p.id });
    assert.equal(kept?.powerPreset, p.id);
    for (const [role, argv] of commandsOf(p)) {
      for (const w of argv) assert.doesNotMatch(w, /secret|password|token|passphrase|--key\b/i, `${p.id} ${role}`);
    }
  }
});

test("each preset's status table covers all four states, with no word in two states", () => {
  for (const p of MACHINE_PRESETS) {
    const all = [p.statusWords.starting, p.statusWords.stopping, p.statusWords.running, p.statusWords.stopped];
    for (const words of all) assert.ok(words.length > 0, p.id);
    const flat = all.flat();
    assert.equal(new Set(flat).size, flat.length, `${p.id}: a word names one state`);
    for (const w of flat) assert.equal(w, w.toLowerCase(), `${p.id}: words are lowercase`);
  }
});
