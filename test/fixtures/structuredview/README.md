# `structuredview` fixtures

**Only the backend reads these.** The structured pane and its frontend model are gone.
`crates/loomux-engine/src/harness/transcript.rs` still includes both files with `include_str!`, so
do not delete or move them without moving that reader.

- `session.harness.jsonl` is one line per `HarnessEvent` **as it serializes**.
  `loomux_engine::harness::HarnessEvent` is `#[serde(tag = "kind", rename_all = "snake_case")]`
  with transparent newtype ids, so a line is `{"kind":"tool_call","turn":1,"id":"t1",…}`. One line
  is `delivery`, which is Orrerix narrating its own action rather than anything a harness
  reported. The `note` line is a real `HarnessEvent` variant (#2850).
- `parity.json` is the record that the transcript reader checks the log against.

The log is synthesized. No agent CLI ran to produce it (`CLAUDE.md` constraint 3 forbids that).
The wire-shape captures live in `crates/loomux-engine/tests/fixtures/harness/`.

**Line endings.** No `.gitattributes` row covers this path, so it is CRLF on disk under this
project's `core.autocrlf=true` baseline and LF in the blob. The reader splits on `\n` and strips a
trailing `\r`, which is pi's own framing rule. The checkout artefact is load-bearing here.
