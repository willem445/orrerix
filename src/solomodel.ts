// The Solo pane's model and thinking flags (#3919).
//
// A Solo pane offers these two knobs only for a CLI that names its own spelling of
// them in SOLO_KNOB_FLAGS. Whether a CLI takes worker blocks does not decide it, so
// a CLI that gains worker blocks keeps its Solo knobs.

/** The knob flags each CLI takes on a Solo launch, from that CLI's own reference.
 *  agy: https://antigravity.google/docs/cli/reference/ names `--model` and `--effort`. */
export const SOLO_KNOB_FLAGS: Readonly<Record<string, { model: string; effort: string }>> = {
  agy: { model: "--model", effort: "--effort" },
};

const hasKnobFlags = (program: string): boolean => Object.prototype.hasOwnProperty.call(SOLO_KNOB_FLAGS, program);

/** Whether a Solo pane of `program` offers the model and thinking knobs. */
export function soloKnobsOffered(program: string, levels: readonly string[]): boolean {
  return hasKnobFlags(program) && levels.length > 0;
}

/** A model id a launch line can carry: letters, digits and `._:/-`, starting with a
 *  letter or digit. A picker produces only such ids, so anything else is refused
 *  rather than typed into a shell line. */
const PLAIN_MODEL = /^[A-Za-z0-9][A-Za-z0-9._:/-]*$/;

/** The flags a Solo launch line gains from the two knobs, with a leading space, or
 *  "" when neither is set. Null when a value is set for a CLI with no knob flags,
 *  when the model is not a plain id, or when the effort is not one of `levels`.
 *  Model before effort, so the order is fixed. */
export function soloKnobFlags(
  program: string,
  model: string,
  effort: string,
  levels: readonly string[]
): string | null {
  if (!model && !effort) return "";
  if (!hasKnobFlags(program)) return null;
  if (model && !PLAIN_MODEL.test(model)) return null;
  if (effort && !levels.includes(effort)) return null;
  const flags = SOLO_KNOB_FLAGS[program];
  return `${model ? ` ${flags.model} ${model}` : ""}${effort ? ` ${flags.effort} ${effort}` : ""}`;
}
