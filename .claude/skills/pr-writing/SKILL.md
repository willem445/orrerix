---
name: pr-writing
description: How to write what you post on GitHub or on the board — a PR or issue body, a comment, a board row, code comments and docs. Human layer first, receipts in the collapsed agent layer, STE-100 style, when to open an issue, and the one-line AI tail. Use before you open or edit any PR, issue or comment.
---

# Writing what you post

Everything you post is read by a human first — a PR or issue body, a comment, a board
row — and usually in under a minute. Write for that reader.

- **A body opens with the human layer.** Give a short summary of what changed (or what is
  wrong) and why. Say what to review: the files, the behaviour or the decision to look at,
  and anything the human has to decide. Say how it was tested in a line or two: the check
  that went red then green, the CI run, or the reason no new test exists. Receipts go in
  the collapsed agent layer, or nowhere. Receipts are commands and their output, run ids,
  hashes, mutation tables and sweep results. A decision, a deviation from the brief, a
  residual or an open question never goes below the fold.
- **The agent layer is one fold.** It opens with `<!-- agent-layer -->` and then
  `<details><summary>Agent context — evidence, receipts, instruments</summary>`.
  `scripts/pr-body-check.cjs` and the `pr-body-check` CI job read it. The squash message is
  cut at the marker line, so the human layer is what reaches `git log`. CLAUDE.md and the
  `ci-validate` skill carry the rules for the numbers inside it.
- **A comment is a few readable lines.** Short supporting detail is fine. Anything long
  goes in a fold, as in a body.
- **Board text is one or two plain sentences** — a task's description and each note. The
  issue or PR it links carries the rest.
- **Code comments and documentation use STE-100 style.** Use Simplified Technical
  English: short, active-voice sentences, plain words with one clear meaning, and no
  filler. Write for a general future human reader. State lasting intent, constraints and
  contracts. Leave out agent-session notes, review-round narration and temporary context.
- **Open an issue only for work that must be tracked:** a feature, or a real defect. A
  review nit deferred from a PR is a line in that PR's disposition comment and a line to the
  human, never a new issue. When small follow-ups pile up in one area, add them as lines on
  that area's one rolling follow-up issue.
- **Everything you post on GitHub ends with one line** that says who wrote it:
  `— Written by AI (<your agent id>, <your model>) on behalf of the human`. It is the last
  line, below the agent layer, so the squash message never carries it. No URL, no session
  id, no tool footer. Commit messages do not carry it.
