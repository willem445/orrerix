// Unit tests for the issues-view core (src/issuesmodel.ts). Pure helpers only;
// the DOM wiring in issuesview.ts is exercised by hand. Run with `npm test`.
import { test } from "node:test";
import assert from "node:assert/strict";
import {
  AGENT_READY,
  AGENT_INVESTIGATE,
  AGENT_MANAGED,
  DEFAULT_HOLD,
  toggleableLabels,
  isLabeledForAgents,
  matchesQuery,
  filterAndSortIssues,
  labelDelta,
  validateNewIssue,
  validateComment,
} from "../src/issuesmodel.ts";
import type { GhIssue, GhPr } from "../src/issues.ts";

function issue(over: Partial<GhIssue> = {}): GhIssue {
  return {
    number: 1,
    title: "Something is broken",
    labels: [],
    state: "OPEN",
    updated_at: "2026-07-01T00:00:00Z",
    url: "https://github.com/o/r/issues/1",
    ...over,
  };
}

test("label constants match the backend allow-list exactly", () => {
  // gh_issue_set_labels rejects anything outside { agent-ready,
  // agent-investigation, agent-managed } — note "agent-investigation", not the
  // plan text's "agent-investigate". Pin the literals so a rename can't silently
  // start sending a label the backend refuses.
  assert.equal(AGENT_READY, "agent-ready");
  assert.equal(AGENT_INVESTIGATE, "agent-investigation");
  assert.equal(AGENT_MANAGED, "agent-managed");
});

test("the veto label is toggleable from the issues view (#778)", () => {
  // The hold label IS the veto gesture: under full autonomy every open issue is
  // eligible EXCEPT a held one, so the human needs a one-click way to apply it.
  assert.equal(DEFAULT_HOLD, "agent-hold");
  assert.ok(
    toggleableLabels(DEFAULT_HOLD).includes(DEFAULT_HOLD),
    "the veto must be toggleable — it is the veto surface"
  );
  // Display order: the two go-signals first, then the veto.
  assert.deepEqual(toggleableLabels(DEFAULT_HOLD), [AGENT_READY, AGENT_INVESTIGATE, DEFAULT_HOLD]);
});

test("a repo that renamed the veto gets ITS spelling in the toggle row (#778)", () => {
  // The whole point of `intake.labels.hold`: the button must write the label the
  // repo's own poller honors. Hardcoding `agent-hold` here is what made the
  // strike button a no-op on a repo that renamed it — the click reported success
  // and the issue kept arriving as eligible.
  assert.deepEqual(toggleableLabels("do-not-touch"), [
    AGENT_READY,
    AGENT_INVESTIGATE,
    "do-not-touch",
  ]);
  // The built-in spelling is NOT offered alongside it: it means nothing to that
  // repo's poller, so a button writing it would be a veto that does nothing.
  assert.ok(!toggleableLabels("do-not-touch").includes(DEFAULT_HOLD));
});

test("a veto colliding with a go-signal renders one button, not two", () => {
  // Nothing stops a repo declaring `hold: agent-ready` — the parser constrains
  // the alphabet, not collisions. That config is a mistake either way, but two
  // identical buttons fighting each other is a worse way to discover it.
  assert.deepEqual(toggleableLabels(AGENT_READY), [AGENT_READY, AGENT_INVESTIGATE]);
  // An empty/unset spelling likewise never renders a nameless button.
  assert.deepEqual(toggleableLabels(""), [AGENT_READY, AGENT_INVESTIGATE]);
  assert.deepEqual(toggleableLabels("   "), [AGENT_READY, AGENT_INVESTIGATE]);
});

test("the veto is NOT a go-signal — holding an issue never reads as queueing it", () => {
  // The row highlight means "an agent will pull this on". A hold is the
  // opposite instruction, so it must never light that up on its own.
  assert.equal(isLabeledForAgents(issue({ labels: [DEFAULT_HOLD] })), false);
  // Including under a repo's own spelling: the highlight is driven by the go
  // set, which no rename can add to.
  assert.equal(isLabeledForAgents(issue({ labels: ["do-not-touch"] })), false);
});

test("holding an issue that is already agent-ready touches only the hold label", () => {
  // The two labels coexist deliberately: labelDelta only ever moves the label it
  // was asked about, so vetoing an issue can never silently strip the go-signal a
  // human (or an agent) put there — the funnel resolution is contract-side.
  const held = labelDelta([AGENT_READY, AGENT_MANAGED], DEFAULT_HOLD, true);
  assert.deepEqual(held, { add: [DEFAULT_HOLD], remove: [] });
  // Lifting the veto likewise leaves everything else alone.
  const lifted = labelDelta([AGENT_READY, DEFAULT_HOLD], DEFAULT_HOLD, false);
  assert.deepEqual(lifted, { add: [], remove: [DEFAULT_HOLD] });
  // And re-applying a hold that is already there is a no-op (no backend call).
  assert.deepEqual(labelDelta([DEFAULT_HOLD], DEFAULT_HOLD, true), { add: [], remove: [] });
  // The same three properties under a renamed veto — `labelDelta` is spelling-
  // agnostic by construction, and this is what says so.
  assert.deepEqual(labelDelta([AGENT_READY], "do-not-touch", true), {
    add: ["do-not-touch"],
    remove: [],
  });
  assert.deepEqual(labelDelta([AGENT_READY, "do-not-touch"], "do-not-touch", false), {
    add: [],
    remove: ["do-not-touch"],
  });
});

test("isLabeledForAgents is true only for go-signal labels", () => {
  assert.equal(isLabeledForAgents(issue({ labels: [AGENT_READY] })), true);
  assert.equal(isLabeledForAgents(issue({ labels: [AGENT_INVESTIGATE] })), true);
  // agent-managed alone is an agent-owned marker, not a go-signal.
  assert.equal(isLabeledForAgents(issue({ labels: [AGENT_MANAGED] })), false);
  assert.equal(isLabeledForAgents(issue({ labels: ["bug", "docs"] })), false);
  assert.equal(isLabeledForAgents(issue({ labels: [] })), false);
});

test("matchesQuery matches number (with or without #), title, and labels", () => {
  const i = issue({ number: 82, title: "Add GitHub issues view", labels: ["enhancement"] });
  assert.equal(matchesQuery(i, ""), true, "empty query matches all");
  assert.equal(matchesQuery(i, "   "), true, "whitespace query matches all");
  assert.equal(matchesQuery(i, "82"), true, "bare number");
  assert.equal(matchesQuery(i, "#82"), true, "number with leading #");
  assert.equal(matchesQuery(i, "GITHUB"), true, "title is case-insensitive");
  assert.equal(matchesQuery(i, "enhance"), true, "label substring");
  assert.equal(matchesQuery(i, "nonsense"), false);
  assert.equal(matchesQuery(i, "83"), false, "different number");
});

test("filterAndSortIssues filters by query and sorts newest-updated first", () => {
  const issues = [
    issue({ number: 1, title: "old", updated_at: "2026-01-01T00:00:00Z" }),
    issue({ number: 2, title: "new", updated_at: "2026-07-05T00:00:00Z" }),
    issue({ number: 3, title: "mid", updated_at: "2026-04-01T00:00:00Z" }),
  ];
  const sorted = filterAndSortIssues(issues, "");
  assert.deepEqual(sorted.map((i) => i.number), [2, 3, 1]);
  // Filtering narrows the set.
  const onlyNew = filterAndSortIssues(issues, "new");
  assert.deepEqual(onlyNew.map((i) => i.number), [2]);
});

test("filterAndSortIssues does not mutate its input", () => {
  const issues = [
    issue({ number: 1, updated_at: "2026-01-01T00:00:00Z" }),
    issue({ number: 2, updated_at: "2026-07-05T00:00:00Z" }),
  ];
  const before = issues.map((i) => i.number);
  filterAndSortIssues(issues, "");
  assert.deepEqual(issues.map((i) => i.number), before);
});

test("filterAndSortIssues breaks timestamp ties by descending number", () => {
  const ts = "2026-07-05T00:00:00Z";
  const issues = [
    issue({ number: 5, updated_at: ts }),
    issue({ number: 9, updated_at: ts }),
    issue({ number: 7, updated_at: ts }),
  ];
  assert.deepEqual(filterAndSortIssues(issues, "").map((i) => i.number), [9, 7, 5]);
});

test("labelDelta adds a missing label", () => {
  assert.deepEqual(labelDelta([], AGENT_READY, true), { add: [AGENT_READY], remove: [] });
});

test("labelDelta removes a present label", () => {
  assert.deepEqual(labelDelta([AGENT_READY], AGENT_READY, false), {
    add: [],
    remove: [AGENT_READY],
  });
});

test("labelDelta is a no-op when the label is already in the desired state", () => {
  // Desired present, already present.
  assert.deepEqual(labelDelta([AGENT_READY], AGENT_READY, true), { add: [], remove: [] });
  // Desired absent, already absent.
  assert.deepEqual(labelDelta([], AGENT_READY, false), { add: [], remove: [] });
});

test("labelDelta leaves other labels (agent-managed) untouched", () => {
  // Toggling agent-ready ON an issue that already carries agent-managed must
  // only add agent-ready — never disturb agent-managed.
  const delta = labelDelta([AGENT_MANAGED], AGENT_READY, true);
  assert.deepEqual(delta, { add: [AGENT_READY], remove: [] });
  // And toggling it back OFF only removes agent-ready.
  const off = labelDelta([AGENT_MANAGED, AGENT_READY], AGENT_READY, false);
  assert.deepEqual(off, { add: [], remove: [AGENT_READY] });
});

test("validateNewIssue rejects an empty or whitespace-only title", () => {
  assert.deepEqual(validateNewIssue({ title: "", body: "x" }), {
    ok: false,
    error: "A title is required.",
  });
  assert.deepEqual(validateNewIssue({ title: "   ", body: "x" }), {
    ok: false,
    error: "A title is required.",
  });
});

test("validateNewIssue trims a valid title and body", () => {
  assert.deepEqual(validateNewIssue({ title: "  Fix it  ", body: "  details  " }), {
    ok: true,
    title: "Fix it",
    body: "details",
  });
});

test("validateNewIssue allows an empty body", () => {
  assert.deepEqual(validateNewIssue({ title: "Just a title", body: "" }), {
    ok: true,
    title: "Just a title",
    body: "",
  });
});

test("validateComment rejects an empty or whitespace-only body", () => {
  assert.deepEqual(validateComment(""), { ok: false, error: "Write a comment first." });
  assert.deepEqual(validateComment("   \n\t"), {
    ok: false,
    error: "Write a comment first.",
  });
});

test("validateComment keeps a non-empty body verbatim (no trim)", () => {
  // GitHub markdown is whitespace-sensitive (indented code, fences), so the body
  // must reach gh untrimmed — we only gate on emptiness.
  assert.deepEqual(validateComment("  hi  "), { ok: true, body: "  hi  " });
  assert.deepEqual(validateComment("```\n  indented\n```"), {
    ok: true,
    body: "```\n  indented\n```",
  });
});

test("filterAndSortIssues works on PRs too (shared ListItem shape)", () => {
  // The generic filter/sort must serve GhPr unchanged — number/title/labels/
  // updated_at is the whole contract.
  const prs: GhPr[] = [
    {
      number: 128,
      title: "backend commands",
      state: "OPEN",
      labels: ["agent-managed"],
      updated_at: "2026-07-01T00:00:00Z",
      url: "https://github.com/o/r/pull/128",
      head_ref: "feat/backend",
    },
    {
      number: 130,
      title: "umbrella",
      state: "OPEN",
      labels: [],
      updated_at: "2026-07-06T00:00:00Z",
      url: "https://github.com/o/r/pull/130",
      head_ref: "orch/82",
    },
  ];
  // Newest-updated first, and the result is still typed GhPr (head_ref present).
  const sorted = filterAndSortIssues(prs, "");
  assert.deepEqual(sorted.map((p) => p.number), [130, 128]);
  assert.equal(sorted[0].head_ref, "orch/82");
  // Filtering by a PR label narrows the set.
  assert.deepEqual(filterAndSortIssues(prs, "agent-managed").map((p) => p.number), [128]);
  // Filtering by number works with a leading '#'.
  assert.deepEqual(filterAndSortIssues(prs, "#130").map((p) => p.number), [130]);
});
