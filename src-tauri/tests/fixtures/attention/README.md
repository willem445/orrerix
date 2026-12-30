# Attention fixtures

Real pane tails used by the attention and question-hold tests in
`src-tauri/tests/orchestration/` (`attention.rs`, `boxscan.rs`, `composer.rs`).
Each file is a captured screen of an agent CLI, kept byte-for-byte so a test
can pin what the scan reads off it. The `fp-*` files are false-positive
controls: output that must NOT read as a prompt or a question. The rest are
positives: a real dialog, a question, or an idle input box that must be
recognised.

A fixture is a claim about how a CLI prints a screen today. When the CLI
changes its rendering, re-capture the screen and update the file together with
the test that reads it, rather than editing the fixture back by hand.
