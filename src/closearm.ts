// The two-click close used by every tab ✕ and pane ✕ (header and dock chip).
//
// The first click ARMS the close and repaints the button as "✕?". A second
// click inside the confirm window closes. A second click that comes too soon
// after the first is ignored, so a fast accidental double-click (or a
// mouse that bounces) cannot close anything: the human must see the armed
// button before the next click counts. The button stays armed after an
// ignored click, so a deliberate third click still closes.
//
// Pure and DOM-free so the timing rule has one definition and a test
// (`test/closearm.test.ts`). The callers own the timer and the repaint.

/** A second click sooner than this after the arm is ignored. Long enough to
 *  swallow an OS double-click (typically 200–500 ms apart), short enough that a
 *  deliberate confirm does not feel blocked. */
export const CLOSE_ARM_MIN_MS = 400;

/** The armed state ends after this. Matches the arm window that the group
 *  view's "End orchestration" button uses. */
export const CLOSE_ARM_WINDOW_MS = 4000;

/** What one close click does.
 *  - `arm`: nothing is armed (or the window ran out) — arm now.
 *  - `ignore`: armed, but too soon after the arm — do nothing, stay armed.
 *  - `close`: armed, and inside the window — close now. */
export type CloseClickStep = "arm" | "ignore" | "close";

/** Decide one close click. `armedAt` is the time of the arming click, or null
 *  when nothing is armed. Both times are in milliseconds on one clock. */
export function closeClickStep(armedAt: number | null, now: number): CloseClickStep {
  if (armedAt === null) return "arm";
  const elapsed = now - armedAt;
  // A clock that went backwards reads as "not armed", never as a confirm.
  if (elapsed < 0 || elapsed >= CLOSE_ARM_WINDOW_MS) return "arm";
  return elapsed < CLOSE_ARM_MIN_MS ? "ignore" : "close";
}
