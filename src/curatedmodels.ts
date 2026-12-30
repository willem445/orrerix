// The launcher's curated model suggestions: for each agent CLI, the model ids its
// model picker offers before anything the CLI itself reports.
//
// DOM-free and I/O-free so `test/curatedmodels.test.ts` can pin it directly.
//
// **This is a SUGGESTION list, not a capability claim.** What a CLI can *do* is the
// backend's to state (`agent_cli_knobs` for the knobs). The model lists are shortcuts
// for the ids this repo's issues actually target — the picker merges whatever the
// CLI's own `--help` reports and always keeps a `custom…` entry, so a missing id
// costs a human one line of typing, and a stale id in a hardcoded table would cost
// them a failed spawn (#329).
//
// That "shortcut" sizing holds for every row whose CLI can be asked something.
// It does NOT hold for copilot, whose row is a full catalog because nothing on
// the machine will answer for it — see the row itself for why, and for what
// retires it (#1020).
//
// Every id here is the program name the launcher probes on PATH, which is why
// `curatedmodels.test.ts` pins it against `AGENTS`.

/** The curated-list entry that means **no `--model` at all**: the pane runs on
 *  whatever model the human's own CLI config selects.
 *
 *  Only offered where the CLI has no vendor-neutral alias to default to
 *  (opencode — see its row), because there it is the only honest default: any id
 *  loomux picked would silently override a human who had already chosen one, and
 *  the backend's `default_model("opencode", _)` returns exactly this for the same
 *  reason (#722). It is a real, selectable option rather than an absence, so the
 *  form can *say* "inherit" instead of leaving a role looking unset. */
export const INHERIT_MODEL = "";

export interface CuratedCli {
  /** The CLI id AND the program name the launcher probes on PATH. */
  id: string;
  /** Curated model ids to suggest, in menu order. */
  models: string[];
}

export const CURATED_CLIS: CuratedCli[] = [
  {
    id: "claude",
    models: ["sonnet", "opus", "haiku", "fable"],
  },
  {
    // The one row that carries a FULL vendor catalog rather than a shortcut, and
    // it is deliberate — human-directed (#1020), not a conclusion an agent may
    // re-derive or extend to another CLI.
    //
    // Every other row stays short because something on the machine will answer
    // for it: the picker puts the CLI's own reply in front of these suggestions
    // (`mergeModelOptions`), so a curated list only has to cover the defaults.
    // **Nothing answers for copilot.** It has no `ENUMERATORS` row (cliprobe.rs)
    // and no `PROTOCOLS` row (modelwire.rs), so its only live source is
    // `parse_models_from_help`, and copilot's `--help` no longer enumerates
    // models under `--model` — the parse comes back empty. The merge then has
    // nothing to lead with and this list IS the menu, which is why five ids left
    // a human retyping two dozen others from memory.
    //
    // The order is copilot's own, not sorted, and `auto` stays FIRST: it is
    // copilot's pick-for-me value and the default on every role.
    //
    // **INTERIM.** A static catalog standing in for a live answer ages exactly
    // the way #329 warns, and this one is meant to be retired rather than
    // maintained: when copilot gains a *supported* way to enumerate its models,
    // give it the `ENUMERATORS`/`PROTOCOLS` row and cut this back to the handful
    // the defaults need. No change here is required for that — the machine's
    // answer already sorts in front of these. (Today's `copilot … model list` is
    // rejected as unsupported and only spills a catalog on its ERROR path, which
    // is not a contract loomux may parse.)
    //
    // **What this list is NOT: an entitlement claim.** Copilot also reports a
    // much shorter per-account "Supported models" set, which varies by plan and
    // subscription. That is a fact about one machine, and baking it in is the
    // host special-casing constraint 8 forbids — these are the models copilot
    // offers as a product, and hiding one here would make loomux wrong for
    // everyone whose plan differs from the one that produced the list.
    //
    // So this list and any given account's DIVERGE BOTH WAYS, and neither
    // direction is fixable from here. It offers ids a plan may not cover — those
    // are refused at spawn, a truthful failure. It also OMITS ids a plan may
    // cover: the capture behind this row named `claude-opus-4.6` and
    // `claude-opus-4.5` as supported, and neither is in copilot's Available
    // catalog. `custom…` is what answers both, which is why the user docs sell
    // it as more than an escape from staleness.
    id: "copilot",
    models: [
      "auto",
      "gpt-5.6-sol",
      "gpt-5.6-terra",
      "gpt-5.6-luna",
      "gpt-5.5",
      "gpt-5.4",
      "gpt-5.4-mini",
      "gpt-5.3-codex",
      "gpt-5-mini",
      "claude-sonnet-5",
      "claude-fable-5",
      "claude-opus-5",
      "claude-opus-4.8",
      "claude-opus-4.8-fast",
      "claude-opus-4.7",
      "claude-sonnet-4.6",
      "claude-sonnet-4.5",
      "claude-haiku-4.5",
      "mai-code-1-flash-picker",
      "gemini-3.7-flash",
      "gemini-3.6-flash",
      "gemini-3.5-flash",
      "gemini-3.1-pro-preview",
      "grok-4.5",
      "kimi-k3",
      "kimi-k2.7-code",
      "grok-4.6",
      "mai-code-1.1-flash",
    ],
  },
  {
    // #722. Model ids here are `provider_id/model_id` — the `/` is part of the
    // id, and the backend's `sanitize_model` was widened to stop dropping it
    // (it silently turned `opencode/deepseek-v4-flash-free` into a model that
    // does not exist). Nothing on this path may re-mangle it: the picker's
    // option VALUE is the raw id, and only the label is prettified.
    //
    // The curated ids, and where each one comes from:
    //   opencode/deepseek-v4-flash-free  the free Zen model #722 exists for
    //                                    ("DeepSeek V4 Flash Free", Zen docs;
    //                                    provider key `opencode`, not `zen`,
    //                                    confirmed against the CLI's own model
    //                                    parser in the #722 verification memo)
    //   opencode/deepseek-v4-flash       its paid sibling, same memo
    //   opencode/gpt-5.1-codex           the models reference's own example id
    // The Zen free tier is broader than this, and deliberately not enumerated:
    // each extra row is another line of hardcoded model table to go stale
    // (#329), against a `custom…` entry that already accepts any id.
    id: "opencode",
    models: [INHERIT_MODEL, "opencode/deepseek-v4-flash-free", "opencode/deepseek-v4-flash", "opencode/gpt-5.1-codex"],
  },
  {
    // #2126. Model ids here are `provider/id` with an optional `:<thinking>`
    // suffix, and the curated list is EMPTY apart from the inherit row — the
    // same answer opencode's row gives, for the same two reasons and one more.
    //
    //   1. pi has no vendor-neutral alias (no `sonnet`, no `auto`, no `pro`):
    //      its catalog spans every provider the human has authed, so any id
    //      loomux picked would be a hardcoded model table (#329) AND a silent
    //      override of the `defaultModel` they already chose in
    //      ~/.pi/agent/settings.json.
    //   2. The backend's `default_model("pi", _)` returns the same nothing, and
    //      the launcher and the spawn path have to agree or the form advertises
    //      an inheritance it then overrides.
    //   3. Unlike copilot, something on the machine DOES answer for pi:
    //      `pi --list-models` prints only the models whose auth is configured,
    //      which is exactly the "this machine and this account" answer the
    //      picker wants. `mergeModelOptions` puts that reply in front of this
    //      list, so a curated shortcut here would only ever be a staler copy of
    //      a live one.
    id: "pi",
    models: [INHERIT_MODEL],
  },
  {
    // #3983. omp, like pi, spans every provider the human has set up, and
    // `omp models --json` answers what this machine can use, so a curated id
    // would only be a staler copy of the live list.
    id: "omp",
    models: [INHERIT_MODEL],
  },
  {
    // #2515 C1. Inherit-only, like opencode's and pi's rows, and here it is not
    // an absence of a good default but the presence of one loomux did not
    // choose: `model` in the human's own `~/.codex/config.toml` is where they
    // already picked, and the profile loomux layers on top deliberately names
    // no model, so an unpinned block inherits it. Emitting an id would override
    // that silently. The backend's `default_model("codex", _)` returns the same
    // nothing — the launcher and the spawn path have to agree, or the form
    // advertises an inheritance it then overrides.
    //
    // The curated list is bare for the #329 reason too: codex's ids track
    // OpenAI's current lineup, `mergeModelOptions` puts whatever
    // `codex --help` reports in front of this list, and a hardcoded shortcut
    // here could only ever be a staler copy of a live answer.
    //
    //
    id: "codex",
    models: [INHERIT_MODEL],
  },
];
