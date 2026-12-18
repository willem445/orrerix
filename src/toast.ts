// A small, transient, app-level toast — for non-fatal notices (e.g. "no
// editor configured", "failed to launch editor") that don't warrant the
// full-screen fatal banner in main.ts. Auto-dismisses; click to dismiss early.
//
// ONE ACTION, AND IT IS OPTIONAL (#3263 S5). A reminder and an undo are both
// "here is a thing that happened, and here is the one gesture you want next",
// so the toast grew a single trailing button rather than a second surface.
// Deliberately ONE: a toast with a choice in it is a dialog, and a dialog that
// dismisses itself after five seconds is a trap.

let toastEl: HTMLElement | null = null;
let toastBody: HTMLElement | null = null;
let toastBtn: HTMLButtonElement | null = null;
let toastTimer: number | undefined;
let toastOwner: string | null = null;

/** Optional behaviour for one toast. */
export interface ToastOptions {
  /** How long the toast stays up, in milliseconds. The default is five seconds. */
  durationMs?: number;
  /** Let a long message wrap onto more lines, instead of ending in an ellipsis. */
  wrap?: boolean;
  /** Who owns this toast. `hideToast(owner)` and `toastShowing(owner)` then answer for it
   *  alone, so a caller never hides, or mistakes, another caller's toast. */
  owner?: string;
}

/** The one gesture a toast may offer. `label` is the button's text; `run` is
 *  called on click, and the toast dismisses itself either way. */
export interface ToastAction {
  label: string;
  run: () => void;
}

function hide(): void {
  toastEl?.classList.remove("visible");
}

/** Dismiss the current toast now. For a toast that outlives its reason (a progress
 *  line whose work has ended). */
export function hideToast(owner?: string): void {
  if (owner !== undefined && owner !== toastOwner) return;
  clearTimeout(toastTimer);
  hide();
}

/** Whether `owner`'s toast is the one on screen now. */
export function toastShowing(owner: string): boolean {
  return toastOwner === owner && !!toastEl?.classList.contains("visible");
}

/**
 * Show a transient toast. `kind` tints it: "error" (red) or "info" (neutral).
 *
 * `options.durationMs` replaces the five-second dismissal, and `options.wrap` lets a long
 * message wrap. Both are for a notice that asks the human to act.
 *
 * `action`, when given, adds one trailing button. The button is REBUILT on
 * every call rather than reconfigured, and the handler is held in a closure
 * over this call's `action` — so a second toast can never fire the first one's
 * gesture, which is the failure mode a reused element invites when the two
 * arrive a second apart.
 */
export function showToast(
  message: string,
  kind: "error" | "info" = "error",
  action?: ToastAction,
  options: ToastOptions = {}
): void {
  if (!toastEl) {
    toastEl = document.createElement("div");
    toastEl.className = "app-toast";
    toastBody = document.createElement("span");
    toastBody.className = "app-toast-text";
    toastEl.append(toastBody);
    // Clicking the toast BODY dismisses, as it always has. The action button
    // stops the event so its own click is not also a dismiss-by-background.
    toastEl.addEventListener("click", hide);
    document.body.appendChild(toastEl);
  }
  toastBody!.textContent = message;
  toastOwner = options.owner ?? null;
  toastBtn?.remove();
  toastBtn = null;
  if (action) {
    const btn = document.createElement("button");
    btn.type = "button";
    btn.className = "app-toast-action";
    btn.textContent = action.label;
    btn.addEventListener("click", (ev) => {
      ev.stopPropagation();
      hide();
      action.run();
    });
    toastEl.append(btn);
    toastBtn = btn;
  }
  toastEl.classList.toggle("info", kind === "info");
  toastEl.classList.toggle("wrap", options.wrap === true);
  toastEl.classList.add("visible");
  clearTimeout(toastTimer);
  toastTimer = window.setTimeout(hide, options.durationMs ?? 5000);
}
