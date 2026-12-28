// The pure model behind the Remote machines dialog (#3950, step 1 of #3949).
//
// A "remote machine" IS a saved SSH profile (`sshprofile.ts`): no second store, no
// migration. This module is everything about that dialog that is not DOM — the
// form's draft shape, "is this draft untouched", turning typed text into a
// profile through the store's OWN normalizer, the draft book, the wording for a
// save that did not land, and the classifier that turns the connection test's raw
// result into one sentence. DOM-free and unit-tested (test/machinesmodel.test.ts);
// `machinesdialog.ts` is the thin wiring over it.
//
// THE UNSUBMITTED DRAFT LIVES IN THE VIEW, NEVER IN ITS DOM. The same rule
// `notesmodel.ts` and `TasksView.linkDrafts` follow: the form's inputs are a VIEW
// of a draft held in `MachineDrafts`, written on every `input`, pruned when it
// goes pristine, and cleared on a successful save from the ONE path both the
// button and the Enter key take. "Is this draft untouched" is one predicate
// (`machineDraftIsPristine`) that reads EVERY field the form has, so the seed the
// renderer fills the inputs from and the default the predicate compares against
// are one question asked once.

import { argvToText, textToArgv, unfilledPlaceholders } from "./machinepowertext.ts";
import { CUSTOM_PRESET_ID } from "./machinepresets.ts";
import { sshDiscardedFieldError, sshLaunchParams, SSH_NO_CLIENT } from "./panesetup.ts";
import { sshTestArgv } from "./sshcommand.ts";
import { KEEPALIVE_HINT, KEEP_SESSIONS_DEFAULT, keepSessionsOn } from "./tmuxkeep.ts";
import {
  DEFAULT_REMOTE_SHELL,
  MAX_IDLE_STOP_MINUTES,
  MAX_POWER_WORDS,
  MAX_POWER_WORD_LENGTH,
  MIN_IDLE_STOP_MINUTES,
  POWER_ARGV_FIELDS,
  REMOTE_SHELLS,
  normalizeSshProfile,
  sshDestinationOrNull,
  type RemoteShell,
  type SshProfile,
  type SshProfileWrite,
} from "./sshprofile.ts";

/** The form's fields, as the TEXT the human typed. Numbers stay strings here so a
 *  value the store would discard (`99999`) is still visible to the refusal that
 *  names it, instead of being clamped away before anything could notice. */
export interface MachineDraft {
  name: string;
  destination: string;
  port: string;
  identityFile: string;
  proxyJump: string;
  remoteShell: RemoteShell;
  keepaliveSeconds: string;
  /** Whitespace-separated argv words, exactly as the launcher's field takes them. */
  extraArgs: string;
  remoteCwd: string;
  /** A CLI id, or "" for a plain login shell. */
  defaultCli: string;
  /** Machine power (#3952). The four commands are one line of text each, as
   *  `textToArgv` reads it. A blank line means the machine has no such command. */
  powerPreset: string;
  powerStart: string;
  powerStop: string;
  powerStatus: string;
  resolveHost: string;
  /** Minutes, as typed. Blank = never stop it on idle. */
  idleStopMinutes: string;
  /** Keep agents running when the connection drops (#3980): the checkbox, as shown. */
  keepSessions: boolean;
}

/** The draft fields the form shows as text inputs or selects. */
export type MachineTextField = Exclude<keyof MachineDraft, "keepSessions">;

/** Every key of `MachineDraft`, in form order. The pristine predicate and the
 *  tests iterate THIS list, and a test pins it equal to the keys of an empty
 *  draft — so a field added to the draft but not to the predicate cannot slip by. */
export const MACHINE_DRAFT_FIELDS: readonly (keyof MachineDraft)[] = [
  "name",
  "destination",
  "port",
  "identityFile",
  "proxyJump",
  "remoteShell",
  "keepaliveSeconds",
  "extraArgs",
  "remoteCwd",
  "defaultCli",
  "powerPreset",
  "powerStart",
  "powerStop",
  "powerStatus",
  "resolveHost",
  "idleStopMinutes",
  "keepSessions",
];

/** The fields of `MACHINE_DRAFT_FIELDS` that are text: every one but the checkbox. */
export const MACHINE_TEXT_FIELDS: readonly MachineTextField[] = MACHINE_DRAFT_FIELDS.filter(
  (k): k is MachineTextField => k !== "keepSessions"
);

/** The draft of a machine that does not exist yet. */
export function emptyMachineDraft(): MachineDraft {
  return {
    name: "",
    destination: "",
    port: "",
    identityFile: "",
    proxyJump: "",
    remoteShell: DEFAULT_REMOTE_SHELL,
    keepaliveSeconds: "",
    extraArgs: "",
    remoteCwd: "",
    defaultCli: "",
    powerPreset: "",
    powerStart: "",
    powerStop: "",
    powerStatus: "",
    resolveHost: "",
    idleStopMinutes: "",
    keepSessions: KEEP_SESSIONS_DEFAULT,
  };
}

/** The draft that shows a saved machine unchanged. */
export function machineDraftFromProfile(p: SshProfile): MachineDraft {
  return {
    name: p.name,
    destination: p.destination,
    port: p.port === null ? "" : String(p.port),
    identityFile: p.identityFile ?? "",
    proxyJump: p.proxyJump ?? "",
    remoteShell: p.remoteShell,
    keepaliveSeconds: p.keepaliveSeconds === null ? "" : String(p.keepaliveSeconds),
    extraArgs: p.extraArgs.join(" "),
    remoteCwd: p.remoteCwd ?? "",
    defaultCli: p.defaultCli ?? "",
    powerPreset: p.powerPreset ?? "",
    powerStart: argvToText(p.powerStart ?? []),
    powerStop: argvToText(p.powerStop ?? []),
    powerStatus: argvToText(p.powerStatus ?? []),
    resolveHost: argvToText(p.resolveHost ?? []),
    idleStopMinutes: p.idleStopMinutes === undefined ? "" : String(p.idleStopMinutes),
    keepSessions: keepSessionsOn(p),
  };
}

/** The keepalive hint for the form, or "" (#3980). Shown when the keep switch is on, the
 *  machine is POSIX and no keepalive is set: a dropped link is noticed by ssh's own
 *  keepalive, and the profile adds nothing to the command line the human did not set. */
export function keepaliveHint(draft: MachineDraft): string {
  return draft.keepSessions && draft.remoteShell === "posix" && draft.keepaliveSeconds.trim() === "" ? KEEPALIVE_HINT : "";
}

/** Whether `draft` says what `seed` says, in every field. Compared as typed:
 *  a trailing space IS an edit, because the human made it, and treating it as
 *  none would drop a draft they are still holding. */
export function machineDraftIsPristine(draft: MachineDraft, seed: MachineDraft): boolean {
  return MACHINE_DRAFT_FIELDS.every((k) => draft[k] === seed[k]);
}

/** The key under which a draft is held: a saved machine's id, or one shared key
 *  for the machine being added. One "new" slot, not one per click, so a bounce
 *  and a retry edit the same draft. */
export const NEW_MACHINE_KEY = "__new";

/** The unsubmitted drafts, one per machine being edited. A book and not a single
 *  value because the human can start an edit, go back to the list, and start
 *  another; each keeps what they typed. */
export class MachineDrafts {
  private readonly book = new Map<string, MachineDraft>();

  /** The draft for `key`, or a copy of `seed` when nothing is held. Always a
   *  copy: the caller edits it, and an edit must reach the book only through
   *  `set`. */
  get(key: string, seed: MachineDraft): MachineDraft {
    return { ...(this.book.get(key) ?? seed) };
  }

  /** Whether the book holds an edit for `key`. */
  has(key: string): boolean {
    return this.book.has(key);
  }

  /** Record the draft — or forget it when it says what the seed says, so a
   *  list never marks a machine "unsaved" over text the human typed back out. */
  set(key: string, draft: MachineDraft, seed: MachineDraft): void {
    if (machineDraftIsPristine(draft, seed)) this.book.delete(key);
    else this.book.set(key, { ...draft });
  }

  clear(key: string): void {
    this.book.delete(key);
  }

  /** Drop the drafts of machines that no longer exist — the same moment
   *  `selected` and `collapsed` are pruned elsewhere. The "new" slot always
   *  survives: it names no machine. */
  prune(liveIds: readonly string[]): void {
    const live = new Set(liveIds);
    for (const key of [...this.book.keys()]) {
      if (key !== NEW_MACHINE_KEY && !live.has(key)) this.book.delete(key);
    }
  }

  /** How many drafts are held. For tests and for nothing else. */
  get size(): number {
    return this.book.size;
  }
}

/** One field's text as the number it means: blank is unset, anything else is
 *  carried through EXACTLY as typed so the refusal below can name it. Mirrors
 *  `optionalNumber` in `launcher.ts` — the two forms must read a number the same
 *  way, and a non-number becomes `NaN`, which the store's bounds then discard. */
function optionalNumber(text: string): number | null {
  const raw = text.trim();
  return raw ? Number(raw) : null;
}

export type MachineFromDraft =
  | { ok: true; profile: SshProfile }
  | { ok: false; error: string; field: keyof MachineDraft };

/** The role of each power field, for the sentence that names it. */
const POWER_FIELD_NAMES: Record<(typeof POWER_ARGV_FIELDS)[number], string> = {
  powerStart: "start",
  powerStop: "stop",
  powerStatus: "status",
  resolveHost: "resolve-host",
};

type PowerFromDraft =
  | { ok: true; fields: Partial<Record<(typeof POWER_ARGV_FIELDS)[number], string[]>> }
  | { ok: false; error: string; field: keyof MachineDraft };

/** The four commands the human typed, as argv. A blank line is no command. A line that
 *  cannot be read (an unclosed quote), that still holds a preset placeholder, or that
 *  is over the bounds is refused BY NAME rather than saved as something else. */
function powerFromDraft(draft: MachineDraft): PowerFromDraft {
  const fields: Partial<Record<(typeof POWER_ARGV_FIELDS)[number], string[]>> = {};
  for (const key of POWER_ARGV_FIELDS) {
    const text = draft[key].trim();
    if (!text) continue;
    const role = POWER_FIELD_NAMES[key];
    const parsed = textToArgv(text);
    if (!parsed.ok) return { ok: false, error: `The ${role} command: ${parsed.error}`, field: key };
    const argv = parsed.argv;
    const open = unfilledPlaceholders(argv);
    if (open.length) {
      return {
        ok: false,
        error: `The ${role} command still holds {${open[0]}}. Fill in the preset values, or replace it with the real one.`,
        field: key,
      };
    }
    if (
      argv.length === 0 ||
      argv.length > MAX_POWER_WORDS ||
      argv.some((w) => w.length > MAX_POWER_WORD_LENGTH) ||
      !argv[0].trim()
    ) {
      return {
        ok: false,
        error: `The ${role} command must be a program and at most ${MAX_POWER_WORDS} words, each under ${MAX_POWER_WORD_LENGTH} characters.`,
        field: key,
      };
    }
    fields[key] = argv;
  }
  return { ok: true, fields };
}

/** What the human typed, as the profile this dialog would save — or the one
 *  refusal that says why not.
 *
 *  The store's own normalizer decides, so the machine this dialog SAVES is the
 *  machine a pane LAUNCHES: one set of field rules (`sshprofile.ts`), not a copy
 *  here. A value that normalizes AWAY (a port of 99999, an identity "file" that
 *  is a pasted key, a jump list with a dashed hop) is refused by name through
 *  `sshDiscardedFieldError` rather than saved as something the human did not type. */
export function machineFromDraft(id: string, draft: MachineDraft): MachineFromDraft {
  const name = draft.name.trim();
  if (!name) return { ok: false, error: "Give the machine a name.", field: "name" };
  const destination = draft.destination.trim();
  if (!destination) {
    return { ok: false, error: "Enter where to connect: user@host, a host, or an ssh_config alias.", field: "destination" };
  }
  if (sshDestinationOrNull(destination) === null) {
    return {
      ok: false,
      error:
        "That is not a host ssh can use. A destination is one word, with no spaces, " +
        "and it must not start with a dash.",
      field: "destination",
    };
  }
  const power = powerFromDraft(draft);
  if (!power.ok) return power;
  const idleStop = optionalNumber(draft.idleStopMinutes);
  if (idleStop !== null) {
    if (!Number.isInteger(idleStop) || idleStop < MIN_IDLE_STOP_MINUTES || idleStop > MAX_IDLE_STOP_MINUTES) {
      return {
        ok: false,
        error: `The idle limit must be a whole number of minutes between ${MIN_IDLE_STOP_MINUTES} and ${MAX_IDLE_STOP_MINUTES}. Leave it blank to never stop the machine on idle.`,
        field: "idleStopMinutes",
      };
    }
    if (!power.fields.powerStop) {
      return { ok: false, error: "An idle limit needs a stop command to run. Add one, or clear the limit.", field: "powerStop" };
    }
  }
  const preset = draft.powerPreset.trim();
  const raw: SshProfile = {
    id,
    name,
    destination,
    port: optionalNumber(draft.port),
    identityFile: draft.identityFile.trim() || null,
    proxyJump: draft.proxyJump.trim() || null,
    remoteCwd: draft.remoteCwd.trim() || null,
    defaultCli: draft.defaultCli.trim() || null,
    remoteShell: (REMOTE_SHELLS as readonly string[]).includes(draft.remoteShell)
      ? draft.remoteShell
      : DEFAULT_REMOTE_SHELL,
    keepaliveSeconds: optionalNumber(draft.keepaliveSeconds),
    extraArgs: draft.extraArgs.trim().split(/\s+/).filter(Boolean),
    ...power.fields,
    ...(preset && preset !== CUSTOM_PRESET_ID && Object.keys(power.fields).length ? { powerPreset: preset } : {}),
    ...(idleStop !== null ? { idleStopMinutes: idleStop } : {}),
    // #3980: written only when the box differs from the default, so a machine whose owner
    // never changed it follows a change of default.
    ...(draft.keepSessions !== KEEP_SESSIONS_DEFAULT ? { keepSessions: draft.keepSessions } : {}),
  };
  const kept = normalizeSshProfile(raw);
  if (!kept) return { ok: false, error: "That machine could not be saved. Check the name and destination.", field: "name" };
  const discarded = sshDiscardedFieldError(raw, kept);
  if (discarded) return { ok: false, error: discarded, field: discardedField(raw, kept) };
  return { ok: true, profile: kept };
}

/** Which field `sshDiscardedFieldError` was talking about, so the dialog can put
 *  focus there. Reads the same raw-vs-kept difference that function does. */
function discardedField(raw: SshProfile, kept: SshProfile): keyof MachineDraft {
  if (raw.port !== null && kept.port === null) return "port";
  if (raw.keepaliveSeconds !== null && kept.keepaliveSeconds === null) return "keepaliveSeconds";
  if (raw.identityFile !== null && kept.identityFile === null) return "identityFile";
  if (raw.proxyJump !== null && kept.proxyJump === null) return "proxyJump";
  return "name";
}

/** The second line of a machine's list row: where it connects, and through what. */
export function machineSubtitle(p: SshProfile): string {
  const parts = [p.destination];
  if (p.port !== null) parts[0] += `:${p.port}`;
  if (p.proxyJump) parts.push(`via ${p.proxyJump}`);
  if (p.remoteShell === "cmd") parts.push("Windows (cmd.exe)");
  return parts.join(" · ");
}

/** What the human is told when a save or delete did not land. `null` for the
 *  one outcome that needs no words. Both failures say what the human can DO. */
export function machineWriteFeedback(outcome: SshProfileWrite | "threw"): string | null {
  switch (outcome) {
    case "saved":
      return null;
    case "declined-unread":
      return (
        "Could not read your saved machines, so nothing was changed — saving now would risk " +
        "overwriting them. Try again in a moment."
      );
    case "failed":
    case "threw":
      return "Could not write sshprofiles.json. Your change is kept in this window; try again.";
  }
}

/** The ssh arguments (everything AFTER the program) of a connection test for
 *  `profile`: the host options a pane would use, the non-interactive test options,
 *  and the remote command `exit 0`. Built with the SAME pure builder a pane uses,
 *  so the test exercises the argv a launch would. The backend resolves ssh itself
 *  and takes no program from here. */
export function machineTestArgs(profile: SshProfile): string[] {
  return sshTestArgv("ssh", sshLaunchParams(profile, null)).slice(1);
}

// ---------------------------------------------------------------------------
// The connection test's verdict
// ---------------------------------------------------------------------------

/** What `ssh_test_connection` returns — the wire shape, mirrored from
 *  `src-tauri/src/sshtest.rs`. Tagged as `{kind, …}` like `SshAddOutcome`. */
export type SshTestResult =
  | { kind: "exited"; code: number | null; stderrTail: string }
  | { kind: "timedOut" }
  | { kind: "noSsh" }
  | { kind: "failed"; detail: string };

export type SshTestVerdictKind =
  | "ok"
  | "auth"
  | "host-key-unknown"
  | "host-key-changed"
  | "unreachable"
  | "timeout"
  | "no-ssh"
  | "error";

export interface SshTestVerdict {
  kind: SshTestVerdictKind;
  ok: boolean;
  /** One paragraph for the human, with what to do next. */
  message: string;
}

/** The last non-blank line — ssh puts its reason last, and a banner can come first. */
function lastLine(text: string): string {
  const lines = text
    .split(/\r?\n/)
    .map((l) => l.trim())
    .filter(Boolean);
  return lines.length ? lines[lines.length - 1] : "";
}

/** Turn the raw result of one connection test into a verdict.
 *
 *  Classified by what OpenSSH prints, because the exit code alone cannot tell
 *  these apart: every connection failure is `255`. The patterns are OpenSSH's own
 *  stable wording (`ssh.c`, `sshconnect.c`, `sshconnect2.c`). Order matters — a
 *  CHANGED host key also ends in "Host key verification failed.", so it is tested
 *  before the unknown-key line that shares that ending.
 *
 *  An unmatched failure is not guessed at: it says what ssh said, last line
 *  first, so the human is never told a reason this code invented. */
export function classifySshTest(result: SshTestResult): SshTestVerdict {
  switch (result.kind) {
    case "noSsh":
      return { kind: "no-ssh", ok: false, message: SSH_NO_CLIENT };
    case "timedOut":
      return {
        kind: "timeout",
        ok: false,
        message:
          "No answer in time. The host may be down, or a firewall may be dropping the connection. " +
          "If this machine has a jump host, that host may be unreachable or unknown to ssh " +
          "(a prompt there cannot be answered): connect to it once in a terminal. Check the " +
          "address, the port and the jump host.",
      };
    case "failed":
      return {
        kind: "error",
        ok: false,
        message: `Could not run ssh: ${result.detail || "unknown error"}`,
      };
    case "exited":
      break;
  }
  const { code, stderrTail } = result;
  if (code === 0) {
    return { kind: "ok", ok: true, message: "Connected. ssh logged in and ran a command without a prompt." };
  }
  const text = stderrTail;
  if (/REMOTE HOST IDENTIFICATION HAS CHANGED|Offending .* key in|Host key for .* has changed/i.test(text)) {
    return {
      kind: "host-key-changed",
      ok: false,
      message:
        "The host key has CHANGED since you last connected. ssh refuses to continue. If you did " +
        "not expect this, stop — it can mean someone is intercepting the connection. If the machine " +
        "was rebuilt, remove the old key from your known_hosts file and connect once in a terminal.",
    };
  }
  if (/Host key verification failed|No .* host key is known|host key is not known/i.test(text)) {
    return {
      kind: "host-key-unknown",
      ok: false,
      message:
        "ssh does not know this host yet, and the test cannot answer the question. Connect once in a terminal " +
        "(ssh <destination>), check the fingerprint, and accept it. Then test again.",
    };
  }
  if (/Permission denied|Too many authentication failures|no supported authentication methods/i.test(text)) {
    return {
      kind: "auth",
      ok: false,
      message:
        "The machine answered, but no login method was accepted. Check the user name and the " +
        "identity file. If the key has a passphrase, load it into your ssh-agent with ssh-add: " +
        "the test cannot type a password or a passphrase.",
    };
  }
  if (/Could not resolve hostname|Name or service not known|nodename nor servname|Temporary failure in name resolution/i.test(text)) {
    return {
      kind: "unreachable",
      ok: false,
      message: "That host name does not resolve. Check the spelling, your network and your VPN.",
    };
  }
  if (
    /Connection timed out|Operation timed out|Connection refused|No route to host|Network is unreachable|Connection reset|Connection closed|Connection to .* timed out/i.test(
      text
    )
  ) {
    return {
      kind: "unreachable",
      ok: false,
      message:
        `Could not reach the machine (${lastLine(text)}). Check the address, the port, ` +
        "the jump host, and that sshd is running there.",
    };
  }
  const said = lastLine(text);
  if (code === 255 || code === null) {
    return {
      kind: "error",
      ok: false,
      message: said ? `ssh failed: ${said}` : "ssh failed and said nothing. Run the same command in a terminal to see why.",
    };
  }
  return {
    kind: "error",
    ok: false,
    message:
      `Connected, but the test command did not run cleanly (exit code ${code})` +
      (said ? `: ${said}` : ".") +
      " Check the remote shell setting.",
  };
}
