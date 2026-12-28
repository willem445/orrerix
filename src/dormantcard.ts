// The dormant restore card and its buttons (#479, #887 S4), moved out of main.ts so the
// restore wiring there stays within its file budget. A card is a small surface over a pane:
// a title, one line of explanation and one action, driven by `restorecard.ts`'s pure state
// machine. DOM glue, validated by hand; the state machine is tested in
// test/restorecard.test.ts.

import { showToast } from "./toast";
import { IDLE_RESTORE_CARD_STATE, nextRestoreCardState, type RestoreCardState } from "./restorecard";

/** What a dormant card's action resolves to: success (the caller almost
 *  always tears the whole card down right after, replacing it with a live
 *  pane) or a failure with the diagnostic to show. Every call site below
 *  catches its OWN known failure points into this shape, and `dormantCard`'s
 *  own click handler ALSO has a rejection handler on `onClick` itself (#479
 *  review finding 1) as a structural backstop — so a restore failure lands on
 *  the card's error state whether or not a given call site remembered to
 *  catch it locally, not only when it did. This type/contract covers every
 *  `dormantCard`'s primary action; the separate #440 D2 "Resume last
 *  session" secondary button (`addDormantCardAction`) is NOT wired through
 *  it — that action predates this state machine and still falls back to the
 *  pre-#479 behavior (an uncaught rejection reaching the global error
 *  banner) on failure, same as before this PR, not silently worse and not
 *  newly better either. */
export type RestoreCardResult = { ok: true } | { ok: false; message: string };

/** Options for `dormantCard` (#479 rework): the same small card a dormant
 *  restore placeholder renders — title, one-line explanation, single action —
 *  now driven by `restorecard.ts`'s pure state machine instead of a bare
 *  disable/re-enable, so BOTH halves of #479 are one component:
 *   (A) the click is acknowledged immediately (pending: spinner, disabled,
 *       "click did nothing" is no longer a real possibility to worry about);
 *   (B) a failure lands on a persistent, visually distinct error card — red
 *       accent, warning icon, a heading that says so — carrying the
 *       diagnostic `message` (never traded away for a cleaner-looking card,
 *       #440) and a retry of the same action, never a spinner that just
 *       quietly reverts to looking like nothing happened.
 *  `initial` lets a card that already KNOWS at mount time it has nothing to
 *  resume (the dormant-agent "no resumable session" card) start directly in
 *  the error visual — no click needed to discover that. */
export function dormantCard(opts: {
  action: string;
  title: string;
  body: string;
  onClick: () => Promise<RestoreCardResult>;
  initial?: RestoreCardState;
  /** Heading shown while in the error state; defaults to `title`. */
  errorTitle?: string;
  /** Button label while pending; defaults to `action`. */
  pendingLabel?: string;
  /** A second action driven by THIS SAME state machine (#887 S4 / PR #926
   *  review round 2 B1). Distinct from `addDormantCardAction` below, which
   *  appends a button that runs OUTSIDE it: that is right for #440's
   *  asynchronously-discovered "Resume last session" (it races a local agent
   *  start — visible, killable, cheap), and wrong for the SSH card, where the
   *  two actions race a REMOTE one. Sharing the machine means a click on either
   *  puts BOTH into pending: no button stays live looking clickable while a
   *  connection is being made, and the fresh path gets the same "Connecting…"
   *  acknowledgement the primary has always had. */
  secondary?: { action: string; tooltip: string; onClick: () => Promise<RestoreCardResult> };
  /** Hands the caller this card's own action runner (#3980), so an AUTOMATIC attempt goes
   *  through the same state machine as a click: it shows "Connecting…", disables both
   *  buttons, and a click while it runs is ignored rather than starting a second one. */
  onReady?: (run: (action: () => Promise<RestoreCardResult>) => void) => void;
}): HTMLElement {
  let state = opts.initial ?? IDLE_RESTORE_CARD_STATE;

  const wrap = document.createElement("div");
  wrap.className = "dormant-card";
  const icon = document.createElement("div");
  icon.className = "dormant-icon";
  icon.textContent = "⚠"; // warning triangle — CSS shows it only in the error tone
  icon.setAttribute("aria-hidden", "true");
  const h = document.createElement("div");
  h.className = "dormant-title";
  const p = document.createElement("div");
  p.className = "dormant-body";
  const btn = document.createElement("button");
  btn.className = "dormant-btn";
  btn.type = "button";
  const spinner = document.createElement("span");
  spinner.className = "dormant-spinner";
  spinner.setAttribute("aria-hidden", "true");
  const label = document.createElement("span");
  label.className = "dormant-btn-label";
  btn.append(spinner, label);
  // The optional second action (see `opts.secondary`). Quiet tone: it sits
  // beside a primary that IS the recommended click, so it must not compete with
  // it the way `dormant-btn-secondary`'s green accent would.
  const secondBtn = opts.secondary ? document.createElement("button") : null;
  if (secondBtn && opts.secondary) {
    secondBtn.className = "dormant-btn dormant-btn-quiet";
    secondBtn.type = "button";
    secondBtn.textContent = opts.secondary.action;
    secondBtn.title = opts.secondary.tooltip;
  }

  const render = (): void => {
    // #479 review finding 2: a failure can arrive after the caller has
    // already torn this card's element out of the document (the dormant-
    // agent Start card removes its placeholder before `onClick`'s own
    // work finishes — panelifecycle.ts's `startFromDormant` awaits the spawn before
    // tearing down as of this same fix, but a future teardown-then-fail
    // ordering elsewhere is exactly the class of bug that closes over, not
    // just the two named instances). Rendering an error into a detached
    // element is invisible — worse than the pre-PR uncaught rejection,
    // which at least reached the global banner. A toast is the fallback
    // surface so a caught failure is never silently swallowed by its own
    // element being gone.
    if (state.status === "error" && !wrap.isConnected) {
      showToast(`${opts.errorTitle ?? opts.title}: ${state.message ?? ""}`, "error");
      return;
    }
    wrap.classList.toggle("dormant-card-error", state.status === "error");
    h.textContent = state.status === "error" ? (opts.errorTitle ?? opts.title) : opts.title;
    // The diagnostic detail (#440) IS the error message once one exists;
    // outside "error" this is just the card's normal one-line explanation.
    p.textContent = state.status === "error" && state.message ? state.message : opts.body;
    btn.disabled = state.status === "pending";
    // Round 2 B1: the SECOND action is gated by the same state, in both
    // directions. A button left live during another action's spawn is exactly
    // how two ssh clients got started against one pane.
    if (secondBtn) secondBtn.disabled = state.status === "pending";
    label.textContent =
      state.status === "pending" ? (opts.pendingLabel ?? opts.action) : opts.action;
  };
  render();

  /** One click, whichever button it came from: the pending transition, the
   *  render, and the settle/fail handling are identical — only which action
   *  runs differs. */
  const runAction = (action: () => Promise<RestoreCardResult>): void => {
    const next = nextRestoreCardState(state, { type: "click" });
    if (next === state) return; // already pending — ignore the re-entrant click (#194 P4 MED-3)
    state = next;
    render();
    // #479 review finding 1: `.then` with no rejection handler left the
    // card stuck at "pending" forever on any throw outside onClick's own
    // internal catches — the DoD's named anti-goal ("never a stuck
    // spinner"). The second callback below is the structural fix: every
    // path out of `onClick` — resolve ok, resolve not-ok, or reject —
    // reaches a `nextRestoreCardState` transition and a `render()`, so
    // "pending" can never be a terminal state by omission. Wrapping the
    // CALL itself in `Promise.resolve().then(...)` (not just chaining off
    // its result) means even a synchronous throw from a future non-async
    // `onClick` becomes a rejection this handles too, not an uncaught
    // exception escaping the click handler.
    void Promise.resolve()
      .then(action)
      .then(
        (result) => {
          state = result.ok
            ? nextRestoreCardState(state, { type: "settle" })
            : nextRestoreCardState(state, { type: "fail", message: result.message });
          render();
        },
        (err) => {
          state = nextRestoreCardState(state, { type: "fail", message: String(err) });
          render();
        }
      );
  };

  btn.addEventListener("click", () => runAction(() => opts.onClick()));
  opts.onReady?.(runAction);
  if (secondBtn && opts.secondary) {
    const secondary = opts.secondary;
    secondBtn.addEventListener("click", () => runAction(() => secondary.onClick()));
  }

  wrap.append(icon, h, p, btn);
  if (secondBtn) wrap.appendChild(secondBtn);
  return wrap;
}

/** Append a second action button to an ALREADY-RENDERED dormant card (#440
 *  D2) — the resume-candidate lookup this feeds resolves asynchronously,
 *  off the background session prefetch, strictly after `dormantCard` above
 *  has already built and returned the card (never blocking the pane's own
 *  open on it — #342). Styled distinctly (`dormant-btn-secondary`) so the
 *  smarter "we found your last session" option reads as the recommended
 *  one next to plain Start, without demoting Start to a smaller button
 *  (each still spawns nothing until clicked). `tooltip` carries the
 *  identifying detail (CLI · title · age · folder) the button label itself
 *  has no room for. */
export function addDormantCardAction(
  card: HTMLElement,
  label: string,
  tooltip: string,
  onClick: (btn: HTMLButtonElement) => void
): void {
  const btn = document.createElement("button");
  btn.className = "dormant-btn dormant-btn-secondary";
  btn.type = "button";
  btn.textContent = label;
  btn.title = tooltip;
  btn.addEventListener("click", () => onClick(btn));
  card.appendChild(btn);
}

/** A secondary card button that is NOT a recommendation. `addDormantCardAction`
 *  is the #440 "we found your last session" button and carries its green
 *  recommended-action accent; Dismiss and "Reconnect fresh" both sit beside a
 *  primary Reconnect that IS the recommended click, so they get a quiet tone
 *  instead of competing with it. */
export function quietCardButton(label: string, tooltip: string): HTMLButtonElement {
  const btn = document.createElement("button");
  btn.className = "dormant-btn dormant-btn-quiet";
  btn.type = "button";
  btn.textContent = label;
  btn.title = tooltip;
  return btn;
}
