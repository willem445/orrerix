// A machine power command as text, and the preset placeholders (#3952). Pure and
// DOM-free (test/machinepowermodel.test.ts). Split from `machinepowermodel.ts` so that
// `machinesmodel.ts`, which the launch flow imports, can read a command without an
// import cycle; `machinepowermodel.ts` re-exports all of it.

import { PLACEHOLDER_NAMES, type PlaceholderName } from "./machinepresets.ts";

/** One word as the text field shows it: bare when it can be, otherwise quoted. The
 *  parser below reads exactly this, so a saved command round-trips. */
function quoteWord(word: string): string {
  if (word !== "" && !/[\s"']/.test(word)) return word;
  if (!word.includes("'")) return `'${word}'`;
  return `"${word.replace(/(["\\])/g, "\\$1")}"`;
}

/** A command as one line of text: words separated by spaces, a word with a space or a
 *  quote wrapped in quotes. */
export function argvToText(argv: readonly string[]): string {
  return argv.map(quoteWord).join(" ");
}

export type ArgvParse = { ok: true; argv: string[] } | { ok: false; error: string };

/** Read one line of text as a command's words.
 *
 *  Words are separated by whitespace. `'…'` keeps everything inside literally.
 *  `"…"` keeps everything inside too, except that `\"` and `\\` are an escaped quote
 *  and an escaped backslash. A backslash anywhere else is an ordinary character, so a
 *  Windows path needs no doubling. Quotes may sit inside a word (`--x='a b'`). No
 *  variable or command expansion exists: the words reach the program as written. */
export function textToArgv(text: string): ArgvParse {
  const argv: string[] = [];
  let word = "";
  let inWord = false;
  let i = 0;
  while (i < text.length) {
    const c = text[i];
    if (/\s/.test(c)) {
      if (inWord) argv.push(word);
      word = "";
      inWord = false;
      i += 1;
    } else if (c === "'") {
      const end = text.indexOf("'", i + 1);
      if (end < 0) return { ok: false, error: "A single quote is not closed." };
      word += text.slice(i + 1, end);
      inWord = true;
      i = end + 1;
    } else if (c === '"') {
      let j = i + 1;
      let closed = false;
      while (j < text.length) {
        const d = text[j];
        if (d === "\\" && (text[j + 1] === '"' || text[j + 1] === "\\")) {
          word += text[j + 1];
          j += 2;
        } else if (d === '"') {
          closed = true;
          break;
        } else {
          word += d;
          j += 1;
        }
      }
      if (!closed) return { ok: false, error: "A double quote is not closed." };
      inWord = true;
      i = j + 1;
    } else {
      word += c;
      inWord = true;
      i += 1;
    }
  }
  if (inWord) argv.push(word);
  return { ok: true, argv };
}

const PLACEHOLDER_RE = new RegExp(`\\{(${PLACEHOLDER_NAMES.join("|")})\\}`, "g");

/** The placeholders a set of commands uses, in the canonical order. */
export function placeholdersIn(...argvs: readonly (readonly string[] | null | undefined)[]): PlaceholderName[] {
  const used = new Set<string>();
  for (const argv of argvs) {
    for (const word of argv ?? []) for (const m of word.matchAll(PLACEHOLDER_RE)) used.add(m[1]);
  }
  return PLACEHOLDER_NAMES.filter((n) => used.has(n));
}

/** Why a typed placeholder value is not acceptable, or null. It becomes part of one
 *  argv word, so a line break or NUL is refused, and so is an empty value. */
export function placeholderValueError(value: string): string | null {
  if (!value.trim()) return "Fill in every value the preset asks for.";
  if (/[\0\r\n]/.test(value) || value.length > 256) return "A value must be one line of at most 256 characters.";
  return null;
}

/** `argv` with each `{name}` replaced by its value. One pass, so a value that holds
 *  `{region}` is not expanded again. A name with no value stays as written. */
export function fillPlaceholders(
  argv: readonly string[],
  values: Partial<Record<PlaceholderName, string>>
): string[] {
  return argv.map((word) => word.replace(PLACEHOLDER_RE, (m, name: PlaceholderName) => values[name] ?? m));
}

/** The placeholders still written in `argv`. A command with one cannot be saved. */
export function unfilledPlaceholders(argv: readonly string[]): PlaceholderName[] {
  return placeholdersIn(argv);
}

