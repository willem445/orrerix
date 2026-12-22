// Bindings to the Rust `gh` backend (src-tauri/src/gh.rs) for the per-pane
// issues view. Everything shells out to the authenticated `gh` CLI — loomux
// stores no token; `gh` inherits the user's existing `gh auth login`.
//
// Per hard constraint 5, view code never touches Tauri IPC directly: it goes
// through these thin, typed wrappers (the src/git.ts precedent). `repo` must be
// the repository ROOT — resolve it once with gitRepoRoot (from ./git), exactly
// as the git view does.

import { invoke } from "./transport.ts";

/** A GitHub issue, as returned by `gh issue list --json`. `labels` is the flat
 *  list of label names (matched client-side — see issuesmodel.ts — because
 *  `gh`'s server-side `--label` filter has returned
 *  empty results for issues that carry the label). */
export interface GhIssue {
  number: number;
  title: string;
  labels: string[];
  /** "OPEN" | "CLOSED" (v1 only ever lists open). */
  state: string;
  /** ISO-8601 timestamp of the last update. */
  updated_at: string;
  url: string;
}

/** A pull request, as returned by `gh pr list --json`. Mirrors GhIssue (same
 *  filter/sort mechanics) plus `head_ref` (the source branch). Read-only in the
 *  view: PRs can be listed, opened, and commented on — never labelled/merged. */
export interface GhPr {
  number: number;
  title: string;
  /** "OPEN" | "CLOSED" | "MERGED" (v1 only lists open). */
  state: string;
  labels: string[];
  updated_at: string;
  url: string;
  /** The PR's source (head) branch name. */
  head_ref: string;
}

/** One comment on an issue or PR (`comments` field of `gh {issue,pr} view`).
 *  Every field is GitHub-authored text — render with textContent ONLY (the #129
 *  no-innerHTML-on-GitHub-data XSS boundary), never innerHTML. */
export interface GhComment {
  /** Commenter login, or null for a deleted/ghost account. */
  author: string | null;
  created_at: string;
  body: string;
}

/** Full detail for an issue or PR (`gh {issue,pr} view --json`). One shape backs
 *  both detail panes. `body` is the markdown description verbatim (also
 *  GitHub-authored — textContent only). */
export interface GhDetail {
  title: string;
  body: string;
  labels: string[];
  state: string;
  author: string | null;
  comments: GhComment[];
}

/** Result of `gh auth status` — drives the empty-state. `login` is the
 *  authenticated account when known. */
export interface GhAuth {
  installed: boolean;
  authenticated: boolean;
  login: string | null;
}

/** The new issue's identity, returned by a create. */
export interface GhCreated {
  number: number;
  url: string;
}

/** Is `gh` installed and is the user authenticated? Runs `gh auth status`.
 *  Never rejects for the "not installed / not logged in" case — those are
 *  reported in the returned struct so the view can render a clear empty-state
 *  rather than a toast. */
export const ghAuthStatus = (): Promise<GhAuth> => invoke("gh_auth_status");

/** Open issues for `repo` (first page, ~50), newest-updated first. */
export const ghIssueList = (repo: string): Promise<GhIssue[]> =>
  invoke("gh_issue_list", { repo });

/** Create an issue from a title + body; resolves to its number and URL. */
export const ghIssueCreate = (
  repo: string,
  title: string,
  body: string
): Promise<GhCreated> => invoke("gh_issue_create", { repo, title, body });

/** The label vocabulary this repo's issues view may write (#778). `ready` and
 *  `investigate` are the built-in go-signals; `hold` is the veto, resolved from
 *  the repo's own workflow file — ask, never assume, because a repo can
 *  rename it and a guessed spelling is a veto that silently does nothing. */
export interface GhLabelVocabulary {
  ready: string;
  investigate: string;
  hold: string;
}

/** Resolve the writable label vocabulary for `repo`, scoped to `group` when
 *  the calling pane has one (#2663). Spawns no `gh`, so it is cheap enough to
 *  call on every repo change.
 *
 *  `group` is the pane's own board group id, or null for a plain pane.
 *  A group's veto spelling is the one IT is running (`guardrails.intake.hold`,
 *  what its poller watches), which can differ from what the repo's default
 *  workflow file declares once the group has applied a named workflow. Null is
 *  the repo resolution, unchanged. */
export const ghLabelVocabulary = (
  repo: string,
  group: string | null
): Promise<GhLabelVocabulary> => invoke("gh_label_vocabulary", { repo, group });

/** Add and/or remove labels on issue `number`. The backend validates every
 *  label against the allow-list it resolves for this repo and `group` — the
 *  three fixed signals (agent-ready / agent-investigation / agent-managed) plus
 *  the resolved `hold` spelling — and rejects anything else, so a malformed
 *  call fails loudly rather than attaching an arbitrary label. The veto (#778)
 *  is writable from here because applying it IS the veto gesture; pass the
 *  spelling `ghLabelVocabulary` returned, not a literal.
 *
 *  `group` must be the SAME value the `ghLabelVocabulary` call used (#2663):
 *  the button and the allow-list are one resolution only while both are asked
 *  the same question. */
export const ghIssueSetLabels = (
  repo: string,
  group: string | null,
  number: number,
  add: string[],
  remove: string[]
): Promise<void> =>
  invoke("gh_issue_set_labels", { repo, group, number, add, remove });

/** Full detail (description + comments) for one issue — backs the detail pane. */
export const ghIssueView = (repo: string, number: number): Promise<GhDetail> =>
  invoke("gh_issue_view", { repo, number });

/** Post a comment on an issue. The backend passes `body` as the value of
 *  `--body`, so its content (leading `-`, newlines) is data, not a flag; an
 *  empty/whitespace body is rejected there. */
export const ghIssueComment = (
  repo: string,
  number: number,
  body: string
): Promise<void> => invoke("gh_issue_comment", { repo, number, body });

/** Open pull requests for `repo` (first page, ~50). Read-only in the view. */
export const ghPrList = (repo: string): Promise<GhPr[]> =>
  invoke("gh_pr_list", { repo });

/** Full detail (description + comments) for one PR — same detail pane as issues. */
export const ghPrView = (repo: string, number: number): Promise<GhDetail> =>
  invoke("gh_pr_view", { repo, number });

/** Post a comment on a PR (the one write read-only PR mode allows). Same
 *  discrete-`--body` safety and empty-body guard as ghIssueComment. */
export const ghPrComment = (
  repo: string,
  number: number,
  body: string
): Promise<void> => invoke("gh_pr_comment", { repo, number, body });

