// The Solo pane's model and effort flags (#3919).
//
// A Solo pane shows these two knobs only for a CLI that is not a workflow CLI
// and that names effort levels. Today that is agy alone. A knob the human
// leaves on "CLI default" adds no flag, so the launch line is unchanged.

/** Whether a Solo pane of `program` offers the model and effort knobs. */
export function soloKnobsOffered(
  program: string,
  workflowClis: readonly string[],
  levels: readonly string[]
): boolean {
  return !workflowClis.includes(program) && levels.length > 0;
}

/** A model id a launch line can carry: letters, digits and `._:/-`, starting
 *  with a letter or digit. A picker produces only such ids, so anything else is
 *  refused rather than typed into a shell line. */
const PLAIN_MODEL = /^[A-Za-z0-9][A-Za-z0-9._:/-]*$/;

/** The flags a Solo launch line gains from the two knobs, with a leading space,
 *  or "" when neither is set. Null when the model is not a plain id or the
 *  effort is not one of `levels`. Model before effort, so the order is fixed. */
export function soloKnobFlags(model: string, effort: string, levels: readonly string[]): string | null {
  if (model && !PLAIN_MODEL.test(model)) return null;
  if (effort && !levels.includes(effort)) return null;
  return `${model ? ` --model ${model}` : ""}${effort ? ` --effort ${effort}` : ""}`;
}
