// `hidden` means hidden — the stylesheet invariant (#222).
//
// This is a test about CSS, which is unusual here and deliberate. A view's rules can be CORRECT and
// unit-tested, and its `render()` can set `hidden` exactly as designed, and the surface still shows
// in the real app, because `hidden` doesn't hide anything the stylesheet has given a `display` to.
// Author declarations outrank the UA stylesheet's `[hidden] { display: none }` by ORIGIN, before
// specificity is even consulted. The bug lives in the one place a view's tests can never look.
//
// WHAT GUARANTEES THE FIX, AND WHAT THESE TESTS ACTUALLY CHECK (rev-17 F2). The fix is one
// declaration — `[hidden] { display: none !important }` — and its strength comes from `!important`,
// not from its selector:
//
//   * An IMPORTANT author declaration beats every NORMAL author declaration. Full stop. Specificity
//     and source order are only consulted between declarations of equal importance, so a normal
//     `display` rule cannot defeat the guard no matter how baroque its selector — `#a .b > .c:hover`
//     loses to it exactly as any single class does. That is a proof from the cascade, not an assumption,
//     and it is why the compound-selector model below is allowed to skip complex selectors: what it
//     skips has already lost.
//   * The ONE thing that can defeat the guard is ANOTHER IMPORTANT `display` declaration, which
//     ties on importance and then wins on specificity or source order. Nothing in the cascade stops
//     it, and no model of compound selectors would see it coming if it were written as a descendant.
//
// So the guarantee is split in two, and both halves are tested: `the guard is the only important
// display in the stylesheet` (which needs no cascade model at all — it reads every declaration in
// the file, whatever its selector, and fails loudly on any it cannot rule out), and `hiding an
// element hides it` (which models the cascade over the compound selectors that actually carry
// `display` here, and catches the guard being weakened or deleted).
import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";

// Comments out first — this file's comments are prose ABOUT selectors and declarations, and a
// parser that reads them as either would be reading the argument instead of the code.
const CSS = readFileSync(new URL("../src/styles.css", import.meta.url), "utf8").replace(
  /\/\*[\s\S]*?\*\//g,
  ""
);

interface Rule {
  selector: string;
  display: string;
  important: boolean;
  /** Source order — later wins at equal weight, which is the trap `!important` closes. */
  order: number;
}

/** Every `display` declaration in the stylesheet, whatever its selector.
 *
 *  The `[^{}]*` body cannot cross a brace, so this matches INNERMOST blocks only — which means the
 *  rules nested inside `@media` are read (with their real selectors) and the at-rule header itself
 *  is simply never matched as a rule. Nothing carrying a `display` is skipped. */
function displayRules(css: string): Rule[] {
  const rules: Rule[] = [];
  let order = 0;
  for (const block of css.matchAll(/([^{}]*)\{([^{}]*)\}/g)) {
    const selector = block[1].trim();
    order += 1;
    for (const decl of block[2].split(";")) {
      const m = /^\s*display\s*:\s*([^!]+?)\s*(!\s*important)?\s*$/.exec(decl);
      if (!m) continue;
      rules.push({ selector, display: m[1].trim(), important: !!m[2], order });
    }
  }
  return rules;
}

const RULES = displayRules(CSS);

/** The guard itself: bare `[hidden]`, `display: none`, important. */
const isGuard = (r: Rule): boolean =>
  r.selector === "[hidden]" && r.display === "none" && r.important;

test("the guard exists: `hidden` is enforced with `!important`, not left to source order", () => {
  const guards = RULES.filter(isGuard);
  assert.equal(guards.length, 1, "styles.css must declare `[hidden] { display: none !important }`");
  // Without `!important` this whole file is decoration: an author-origin `[hidden]` ties on
  // specificity with any single class, so the winner would be decided by SOURCE ORDER — i.e. by
  // whether the next person to write `display:` writes it above or below the guard.
});

test("the guard is the ONLY important `display` in the stylesheet — nothing can out-rank it", () => {
  // THE HOLE THIS CLOSES (rev-17 F2). The cascade model below reads compound selectors, so an
  // important `display` hung on a DESCENDANT selector (`.pane .some-surface { display: flex !important }`)
  // would defeat the guard while every other test in this file stayed green. This one cannot miss
  // it: it reads every declaration in the file, whatever the selector, and admits exactly one.
  //
  // It is deliberately absolute rather than clever — any new important `display`, even
  // `display: none`, fails here. That is the point: an important `display` is the only kind of rule
  // that can interact with the guard at all, so it should never be added without someone reading
  // this comment and reasoning it through against a hidden element.
  const offenders = RULES.filter((r) => r.important && !isGuard(r)).map(
    (r) => `${r.selector} { display: ${r.display} !important }`
  );
  assert.deepEqual(
    offenders,
    [],
    `only \`[hidden]\` may declare an important \`display\` — these tie with the guard and can beat ` +
      `it on specificity or source order, so \`el.hidden = true\` would silently stop working: ` +
      offenders.join("; ")
  );
});

// ---------- the cascade, over the selectors that actually carry `display` here ----------

/** A `display` rule whose selector is a SIMPLE COMPOUND (`.a`, `.a.b`, `.a[hidden]`) — the only
 *  shape whose cascade can be modelled honestly without a real CSS engine, and the shape this
 *  stylesheet uses for every `display` it puts on a class.
 *
 *  Skipping the rest is sound, and not a blind spot: everything skipped here is a NORMAL
 *  declaration (the test above admits no other important one), and a normal declaration loses to
 *  the important guard regardless of its selector. What is skipped has already lost. */
interface Compound {
  classes: string[];
  needsHidden: boolean;
  display: string;
  important: boolean;
  order: number;
}

const COMPOUNDS: Compound[] = RULES.flatMap((r) =>
  r.selector
    .split(",")
    .map((s) => s.trim())
    .filter((s) => s && !/[\s>+~:]/.test(s))
    .flatMap((sel) => {
      const classes = [...sel.matchAll(/\.([\w-]+)/g)].map((m) => m[1]);
      const needsHidden = /\[hidden\]/.test(sel);
      if (!classes.length && !needsHidden) return []; // ids and tags — never toggled by class
      return [{ classes, needsHidden, display: r.display, important: r.important, order: r.order }];
    })
);

/** What `display` an element with these classes and `hidden` actually computes to.
 *
 *  The cascade, in the only three steps that matter here: important author declarations beat normal
 *  ones; among equals, higher specificity wins; among THOSE equals, source order does. The UA's
 *  `[hidden] { display: none }` is the floor, and it loses to any author declaration at all — which
 *  is the whole reason this file exists. */
function computedDisplay(classes: string[], hidden: boolean): string {
  const has = new Set(classes);
  const matched = COMPOUNDS.filter(
    (d) => (!d.needsHidden || hidden) && d.classes.every((c) => has.has(c))
  );
  if (!matched.length) return hidden ? "none" : "block"; // UA floor
  const specificity = (d: Compound): number => d.classes.length + (d.needsHidden ? 1 : 0);
  const winner = matched.reduce((best, d) => {
    if (d.important !== best.important) return d.important ? d : best;
    if (specificity(d) !== specificity(best)) return specificity(d) > specificity(best) ? d : best;
    return d.order > best.order ? d : best;
  });
  return winner.display;
}

test("hiding an element hides it — no class rule may out-rank the `hidden` attribute", () => {
  // THE INVARIANT, stated over the whole stylesheet rather than the seven elements that happened to
  // get bitten. Every class that is given a `display` is a class that some future `el.hidden = true`
  // will be quietly ignored on; enumerating today's victims would just mean rediscovering this the
  // next time somebody writes `display: flex`.
  const styled = new Set(
    COMPOUNDS.filter((d) => !d.needsHidden && d.display !== "none").flatMap((d) => d.classes)
  );
  const defiant = [...styled].filter((c) => computedDisplay([c], true) !== "none");
  assert.deepEqual(
    defiant,
    [],
    `these classes stay on screen after \`el.hidden = true\`: ${defiant.slice(0, 8).join(", ")}` +
      `${defiant.length > 8 ? ` (+${defiant.length - 8} more)` : ""}`
  );
});

test("toggled surfaces really disappear when hidden", () => {
  // The rule exists for the surfaces a view shows and hides with `el.hidden`. A class that gives
  // one of them a `display` would keep it on screen, and the code that "hid" it could not tell.
  // The tab strip's ✕ is hidden on a single tab (`never zero tabs`); visible, it was a DEAD
  // control, because `TabBar.requestClose` floors at `count <= 1` and returns.
  assert.equal(computedDisplay(["tab-close"], true), "none");
  assert.equal(computedDisplay(["fileedit-empty"], true), "none");
});

test("a surface that is NOT hidden still lays out as it was designed to", () => {
  // The other half, and the reason the fix is `[hidden]`-scoped rather than dropping the `display`
  // rules: the surfaces are flex containers and must stay flex containers. A guard that fixed the
  // bug by making a layout collapse would be a worse bug wearing a passing test.
  assert.equal(computedDisplay(["tab-close"], false), "inline-flex");
});
