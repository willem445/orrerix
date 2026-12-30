// The launcher's curated model suggestions (#722 opencode, #1020 copilot, #2126 pi).
//
// What these defend is not "the list has N rows" but the ways a curated
// suggestion list can cost a human a failed launch or a model they never chose:
//
//   1. A SILENT PIN. On a CLI with no vendor-neutral alias, any id loomux picks
//      silently overrides the model the human already configured. That is why the
//      backend's `default_model("opencode", _)` is empty, and the launcher has to
//      agree with it or the form advertises an inheritance it then overrides.
//   2. AN ID THE LAUNCHER CANNOT PROBE. The launcher probes the CLI *id* as a
//      program name, so a row whose id is not a launchable program's command warns
//      about the wrong thing — or never warns at all, and the pane fails at spawn.

import { test } from "node:test";
import assert from "node:assert/strict";
import { CURATED_CLIS, INHERIT_MODEL } from "../src/curatedmodels.ts";
import { curatedModels } from "../src/modelcatalog.ts";
import { AGENTS } from "../src/agents.ts";

const row = (id: string) => {
  const r = CURATED_CLIS.find((c) => c.id === id);
  assert.ok(r, `no curated row for ${id}`);
  return r;
};

test("opencode offers an inherit row first and keeps its provider prefix, `/` intact (#722)", () => {
  const oc = row("opencode");
  // The inherit entry is a real, FIRST menu row, not an absence: an untouched
  // form has to be able to send "no --model", and `setOptions` selects the first
  // entry when the default is empty.
  assert.equal(oc.models[0], INHERIT_MODEL, "the inherit entry must be the one an untouched form lands on");
  // The free Zen model, exactly as the vendor spells it — provider key `opencode`,
  // not `zen`. Dropping the `/` yields a model that does not exist.
  assert.ok(
    oc.models.includes("opencode/deepseek-v4-flash-free"),
    `the curated list must offer the docs-verified Zen id: ${oc.models.join(", ")}`
  );
  for (const m of oc.models) {
    if (m === INHERIT_MODEL) continue;
    assert.match(m, /^[a-z0-9][a-z0-9._-]*\/[^/\s]+$/, `an opencode model id is provider_id/model_id: ${m}`);
  }
});

test("codex and pi curate only the inherit row — their ids are the human's own to choose (#2515, #2126)", () => {
  // Something on the machine answers for these CLIs (`mergeModelOptions` puts the
  // CLI's own reply in front of the list), so a curated shortcut could only ever
  // be a staler copy of a live one (#329).
  assert.deepEqual(row("codex").models, [INHERIT_MODEL]);
  assert.deepEqual(row("pi").models, [INHERIT_MODEL]);
  // The control: a row that DOES curate real ids, so the two lines above assert a
  // decision rather than a property every row shares.
  assert.ok(row("claude").models.includes("sonnet"));
});

test("an unknown CLI has no curated row and gets nothing, never a fallback row", () => {
  assert.deepEqual(curatedModels("nope-not-a-cli"), []);
  assert.deepEqual(curatedModels("gemini"), []);
  assert.ok(curatedModels("claude").length > 0, "control: a known CLI answers");
});

test("every curated CLI id is a program the launcher can probe on PATH", () => {
  // The launcher passes the CLI id straight to `probe_agent_cli` as the program
  // name. A row whose id is not some AGENTS entry's command would make that check
  // probe a program name nothing launches.
  assert.ok(CURATED_CLIS.length >= 5, "the population must be non-empty for the loop below to mean anything");
  for (const cli of CURATED_CLIS) {
    const agent = AGENTS.find((a) => a.command.split(/\s+/)[0] === cli.id);
    assert.ok(agent, `no launchable agent runs "${cli.id}" — the PATH probe would look for the wrong program`);
  }
});

// ── copilot's row is a catalog, not a shortcut (#1020) ──────────────────────
//
// Copilot is the one CLI nothing on the machine will answer for: no `ENUMERATORS`
// row, no `PROTOCOLS` row, and a `--help` that no longer enumerates models under
// `--model`, so the merge has nothing to put in front of these. The curated list
// IS the menu, which makes two ways of getting it wrong worth pinning — and
// neither is "the list has 28 rows", because the human may re-issue that list at
// any time.

/** The vendor family an id belongs to — the leading alphabetic run, so
 *  `gpt-5.6-sol`, `claude-opus-4.8-fast` and `kimi-k3` collapse to `gpt`,
 *  `claude` and `kimi`. Deliberately derived rather than listed: a test carrying
 *  its own copy of the families would just be the model table again. */
const familyOf = (id: string): string => /^[a-z]+/.exec(id)?.[0] ?? "";

test("copilot's menu spans the vendors it resells, not one account's entitlements (#1020)", () => {
  const cp = row("copilot");
  const families = new Set(cp.models.filter((m) => m !== "auto").map(familyOf));
  families.delete("");
  // Discriminates against BOTH failures this row exists to prevent. A five-id
  // shortcut reaches two families; the per-account "Supported models" set copilot
  // also reports reaches one — and embedding THAT would bake one machine's plan
  // into product code, which constraint 8 forbids.
  assert.ok(
    families.size >= 5,
    `copilot's curated menu covers only ${[...families].join(", ")} — that is a subset, not copilot's catalog`
  );
  for (const id of ["gemini-3.7-flash", "grok-4.5", "kimi-k3"]) {
    assert.ok(cp.models.includes(id), `copilot resells ${familyOf(id)}, but the menu offers no ${id}`);
  }
});

test("copilot opens on `auto`, and offers no blank row (#1020)", () => {
  const cp = row("copilot");
  // `auto` is copilot's own pick-for-me, so it has to be the row an untouched form
  // lands on: `setOptions` selects the first entry when nothing else is chosen.
  assert.equal(cp.models[0], "auto", "copilot's pick-for-me must lead its own menu");
  for (const m of cp.models) {
    // No INHERIT_MODEL row, unlike opencode: `default_model("copilot", _)` is
    // `auto`, not empty, so a blank row would advertise a false inheritance.
    assert.notEqual(m, INHERIT_MODEL, "copilot has a real default, so a blank row would advertise a false inheritance");
    // Copilot ids are bare vendor ids. A `/` is opencode's provider prefix and a
    // space would be a mis-pasted catalog line; either reaches `--model` verbatim
    // and fails at spawn.
    assert.match(m, /^[a-z0-9][a-z0-9.-]*$/, `not a copilot model id: ${JSON.stringify(m)}`);
  }
  assert.equal(new Set(cp.models).size, cp.models.length, "a duplicated id is a duplicated dropdown row");
});
