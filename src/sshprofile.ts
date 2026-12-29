// SSH connection profiles (#887, slice S1) — the pure schema layer for
// `sshprofiles.json`, a sibling of tabs.json/settings.json in the loomux AppData
// root (src-tauri/src/uistate.rs owns the atomic write + corrupt-quarantine, and
// never parses this schema: the blob is opaque to it, exactly as tabs.json and
// settings.json are). Reached through the typed loadSshProfiles/saveSshProfiles
// wrappers in pty.ts (CLAUDE.md constraint 5). DOM-free and unit-tested
// (test/sshprofile.test.ts) like tabstore.ts/settings.ts.
//
// A profile is the *declaration* of an SSH target: where to connect and how the
// remote end should be addressed. It is not a session, not a credential store,
// and not an argv — building the actual ssh command line is sshcommand.ts's job
// (slice S2), which takes flat parameters rather than this type so the two
// modules stay independent.
//
// ## THE INVARIANT: no secrets, ever
//
// loomux holds no SSH credentials. Authentication is deferred entirely to the
// user's own ssh setup — ssh_config, ssh-agent, and interactive prompts, which
// simply render in the pane because the pane IS a terminal. This mirrors gh.rs's
// posture (loomux stores no GitHub token; it shells out to the user's
// authenticated gh) and it is why `sshprofiles.json` is a plain, hand-readable,
// unencrypted file: it is safe to be one, and it must stay safe to be one.
//
// Two structural guards keep that true rather than merely stated:
//
//  1. **Encode and decode are both allowlists.** `normalizeSshProfile` reads only the
//     fields declared in `SshProfile`; `profileToWire` writes only those fields.
//     A password, passphrase or private key hand-added to the file (or attached
//     to a profile object by some future caller) is dropped on the way in and
//     never written on the way out — it cannot survive one load/save cycle.
//  2. **`identityFile` is a PATH and is checked to be one.** It is the one field
//     through which key *material* could enter by the front door — paste a PEM
//     blob into a field labelled "identity file" and a naive store would write
//     the private key straight into the JSON. A value carrying a newline or a
//     PEM armour header is therefore refused (the field degrades to null, and
//     the profile survives without `-i`): storing key material is the failure
//     this whole design exists to prevent, so this fails closed.
//
// The schema is a PUBLIC CONTRACT — a file on the user's disk that older and
// newer builds both read. Its full write-up (fields, forward-compat, the
// argument above) lands in docs/design/ssh-panes.md with the rest of the feature
// (slice S5).

/** Bump when the persisted shape changes in a way decode must branch on.
 *  v1 is the shape below. Decode treats an absent version as v1: every field
 *  is validated on its own merits, so an unversioned hand-written file works. */
export const SSH_PROFILES_SCHEMA_VERSION = 1;

/** Which shell the REMOTE host runs, as a user declaration rather than a guess.
 *  sshcommand.ts (S2) needs it to quote a remote command, and the remote's
 *  default shell is genuinely unknowable from here — probing it would be a
 *  round trip that can be wrong anyway (a forced command, a chsh'd account).
 *  Guessing "posix because most hosts are" would also bake an assumption about
 *  the user's machines into product code (CLAUDE.md constraint 8). So the user
 *  says which it is, and "posix" is merely the DEFAULT for a profile that never
 *  says.
 *
 *  **`"cmd"` means cmd.exe, specifically — not "a Windows host".** The value
 *  names the shell whose QUOTING RULES the remote command is built for, and
 *  those rules are not shared across Windows shells: a PowerShell
 *  `DefaultShell` host expands `$(…)` inside double quotes, so cmd.exe quoting
 *  applied there is a different (and worse) surface than the one it was
 *  written for. A value spelled "windows" would therefore be a promise this
 *  schema cannot keep — it reads as covering every Windows host while the
 *  quoting behind it covers exactly one shell. PowerShell and other Windows
 *  shells are **not supported in v1**; a host running one is reachable as a
 *  plain login shell (no remote command), and naming its own case is what
 *  lets a later slice add it without redefining a value users already have on
 *  disk.
 *
 *  No migration path is owed for the earlier "windows" spelling: this schema
 *  has never been in a release, so no such file exists in the wild. One
 *  hand-written today takes the ordinary unrecognized-value route below and
 *  degrades to the default. */
export type RemoteShell = "posix" | "cmd";

export const REMOTE_SHELLS: readonly RemoteShell[] = ["posix", "cmd"];

/** The default `remoteShell` for a profile that doesn't declare one. */
export const DEFAULT_REMOTE_SHELL: RemoteShell = "posix";

/** Inclusive bound on `keepaliveSeconds`. The lower bound is 1 because ssh reads
 *  `ServerAliveInterval 0` as "disabled" — which is what an ABSENT field already
 *  means here, and spelling one meaning two ways in a hand-edited file is how a
 *  user ends up believing they enabled something they disabled. The upper bound
 *  is a day: past that the option cannot plausibly be doing the job it exists
 *  for, so the value is a typo, not a preference. */
export const MIN_KEEPALIVE_SECONDS = 1;
export const MAX_KEEPALIVE_SECONDS = 86_400;

/** Inclusive bound on `port` — TCP's own range. Exported so the launcher's input
 *  attributes, the refusal the launch seam raises for an out-of-range value, and
 *  the guard that would otherwise drop it all name ONE range. A bound spelled
 *  three times is a bound that ends up meaning three things. */
export const MIN_SSH_PORT = 1;
export const MAX_SSH_PORT = 65_535;

/** One saved SSH target. Every optional field is `null` when unset, and unset
 *  means "loomux passes nothing for this" — the user's own ssh_config then
 *  decides, which is the whole point of the no-credentials posture. */
export interface SshProfile {
  /** Stable identity, minted once when the profile is created (the launcher
   *  uses the webview's `crypto.randomUUID` — Web Crypto, NOT a getrandom crate;
   *  CLAUDE.md constraint 2 is about the Rust dependency graph, and nothing in
   *  this path touches it). A persisted pane records this id, not the profile's
   *  contents, so renaming or re-editing a profile keeps the panes that use it
   *  pointed at it. */
  id: string;
  /** Display label — what the picker shows. Free text; not an identity. */
  name: string;
  /** What is handed to ssh as its destination: `user@host`, a bare `host`, or a
   *  `Host` alias out of the user's ssh_config. ONE field rather than separate
   *  host/user fields, because an alias has neither — splitting them would make
   *  the alias case (the one that carries the user's own carefully configured
   *  ProxyJump, IdentityFile, User, …) unrepresentable. */
  destination: string;
  /** `-p` port, or null to let ssh_config / the default 22 decide. */
  port: number | null;
  /** `-i` identity file — a PATH to a private key, never the key itself. See the
   *  invariant at the top of this file. */
  identityFile: string | null;
  /** `-J` jump hosts: a comma-separated list of hops (`bastion`, `user@bastion:2222`,
   *  `ssh://user@bastion`), or null for a direct connection. A first-class field
   *  because a remote machine behind a bastion is the common case, and the
   *  `extraArgs` escape hatch is a poor home for something the machines dialog
   *  shows and edits. Every hop passes the same guards as `destination` — see
   *  `sshJumpListOrNull`. */
  proxyJump: string | null;
  /** Directory to `cd` into on the REMOTE host before launching the CLI. Null =
   *  the remote login directory. A remote path, so it is never normalized or
   *  validated against the local filesystem here; S2 quotes it for the declared
   *  `remoteShell`. */
  remoteCwd: string | null;
  /** Which agent CLI this profile launches by default (`claude`, `copilot`, …),
   *  or null for a plain remote login shell. Stored as a free string and
   *  validated against the live CLI catalog at launch time (S3) rather than
   *  here: a profile naming a CLI this build doesn't know is a profile to warn
   *  about, not a profile to silently delete on load. */
  defaultCli: string | null;
  /** The remote's shell family — see `RemoteShell`. Always set (defaulted). */
  remoteShell: RemoteShell;
  /** `ServerAliveInterval`, or null to emit nothing at all so the user's own
   *  ssh_config keepalive settings win untouched. */
  keepaliveSeconds: number | null;
  /** Extra ssh flags, as argv words (`["-o", "StrictHostKeyChecking=ask"]`). The user's
   *  escape hatch for anything this schema doesn't model. Deliberately NOT
   *  filtered against a list of "dangerous" options: these are the same flags
   *  the user can already put in their own ssh_config, they reach ssh as argv
   *  (not through a shell), and a filter would be security theatre over a
   *  trusted local file while breaking legitimate flags. Empty when unset. */
  extraArgs: string[];
  /** Power commands (#3952): each an argv, one word per element, run on THIS PC by
   *  the machine runner (`run_machine_command`) — never on the machine. Optional and
   *  OMITTED when empty, so a profile written before this field existed, and a file
   *  an older build reads, carry nothing new. The runner knows no cloud: the words
   *  are what the human typed, or what a preset filled in and the human could edit
   *  (`machinepresets.ts`). Bounded by `powerArgvOrNull`. */
  powerStart?: string[];
  powerStop?: string[];
  /** Prints the machine's state. `machinepowermodel.ts` turns its output into one of
   *  running, stopped, starting, stopping or unknown. */
  powerStatus?: string[];
  /** Prints the machine's current host, for a machine whose address changes when it
   *  starts. The output replaces the HOST part of the destination for one launch and
   *  is never written back here. */
  resolveHost?: string[];
  /** The preset the commands were filled from (`aws`, `azure`, …). Display only: no
   *  code branches on it for behaviour except picking the status keyword table. */
  powerPreset?: string;
  /** Stop the machine this many minutes after its last pane closes. Absent = never. */
  idleStopMinutes?: number;
  /** Keep agents running when the connection drops (#3980): a remote agent launch runs
   *  inside a named tmux session on the machine (`src/tmuxkeep.ts`). Absent means the
   *  default, `KEEP_SESSIONS_DEFAULT`; the Remote machines dialog writes the field only
   *  when the box differs from that default. Only an exact boolean survives decode. */
  keepSessions?: boolean;
}

/** The fields only the Remote machines dialog edits, each one optional: the power fields
 *  (#3952) and the keep switch (#3980). The launcher's SSH form shows none of them, so a save
 *  from it carries them over from the stored machine (`withPowerFrom`). */
export type SshPowerFields = Pick<
  SshProfile,
  "powerStart" | "powerStop" | "powerStatus" | "resolveHost" | "powerPreset" | "idleStopMinutes" | "keepSessions"
>;

export interface SshProfileStore {
  /** The version the file itself declares. An unversioned file decodes as v1,
   *  and encode writes this value back rather than re-stamping it — see
   *  `stampedVersion`. */
  schemaVersion: number;
  profiles: SshProfile[];
}

/** The first-run / post-quarantine seed. A FUNCTION and not an exported constant
 *  (unlike `DEFAULT_SETTINGS`, whose fields are all scalars) because this one
 *  carries a mutable array: a shared constant would let one caller's push land
 *  in every other caller's "empty" store. */
export function emptySshProfileStore(): SshProfileStore {
  return { schemaVersion: SSH_PROFILES_SCHEMA_VERSION, profiles: [] };
}

/** A non-blank string, trimmed — or null. The single "is this field usable at
 *  all" test, so blank-vs-absent-vs-whitespace never diverge between fields. */
function trimmedOrNull(v: unknown): string | null {
  if (typeof v !== "string") return null;
  const t = v.trim();
  return t ? t : null;
}

/** An integer inside `[min, max]`, or null. Rejects `NaN`/`Infinity`/floats and
 *  anything non-numeric, so a hand-edited `"22"` (a string) reads as unset
 *  rather than being coerced into a port. */
function boundedInt(v: unknown, min: number, max: number): number | null {
  if (typeof v !== "number" || !Number.isInteger(v)) return null;
  return v >= min && v <= max ? v : null;
}

/** Bounds on a power command (#3952). The runner enforces its own, wider ones; these are
 *  the ones a hand-edited file is held to. */
export const MAX_POWER_WORDS = 32;
export const MAX_POWER_WORD_LENGTH = 1024;
/** Inclusive bound on `idleStopMinutes`. Five minutes is the shortest limit that is not
 *  a typo for "stop it now" (the Stop button does that); a day is the longest. */
export const MIN_IDLE_STOP_MINUTES = 5;
export const MAX_IDLE_STOP_MINUTES = 1440;

/** The power fields a profile may carry, by name. The one list that decode, encode,
 *  the launcher's carry-over and the dialog all read. */
export const POWER_ARGV_FIELDS = ["powerStart", "powerStop", "powerStatus", "resolveHost"] as const;

/** A power command as stored: 1 to `MAX_POWER_WORDS` words, the first one not blank,
 *  every word a string of at most `MAX_POWER_WORD_LENGTH` characters with no NUL and
 *  no line break. All-or-nothing, like a jump list: a command with one word dropped
 *  would run something the human did not write. Null when absent or refused. */
export function powerArgvOrNull(v: unknown): string[] | null {
  if (!Array.isArray(v) || v.length === 0 || v.length > MAX_POWER_WORDS) return null;
  for (const w of v) {
    if (typeof w !== "string" || w.length > MAX_POWER_WORD_LENGTH || /[\0\r\n]/.test(w)) return null;
  }
  if (!(v[0] as string).trim()) return null;
  return [...(v as string[])];
}

/** A preset id: a short lowercase word. Display only, so the guard is about shape. */
function powerPresetOrNull(v: unknown): string | null {
  return typeof v === "string" && /^[a-z0-9][a-z0-9-]{0,31}$/.test(v) ? v : null;
}

/** The dialog-only fields of `r` (`SshPowerFields`) that survive their guards, and ONLY those: an absent field
 *  is an absent key (not `undefined`), so a profile with no power config deep-equals
 *  one decoded before these fields existed. */
function powerFieldsOf(r: Record<string, unknown>): SshPowerFields {
  const out: SshPowerFields = {};
  for (const key of POWER_ARGV_FIELDS) {
    const argv = powerArgvOrNull(r[key]);
    if (argv) out[key] = argv;
  }
  const preset = powerPresetOrNull(r.powerPreset);
  if (preset) out.powerPreset = preset;
  const idle = boundedInt(r.idleStopMinutes, MIN_IDLE_STOP_MINUTES, MAX_IDLE_STOP_MINUTES);
  if (idle !== null) out.idleStopMinutes = idle;
  // #3980: an exact boolean, or absent. A hand-edited "yes" reads as the default.
  if (typeof r.keepSessions === "boolean") out.keepSessions = r.keepSessions;
  return out;
}

/** Just the power fields of a profile, copied. For a caller that rebuilds a profile
 *  from other text (the launcher form) and must not drop them. */
export function sshPowerFields(p: SshProfile | undefined | null): SshPowerFields {
  return p ? powerFieldsOf(p as unknown as Record<string, unknown>) : {};
}

/** A deep copy: the arrays are copied too, so one holder's edit never lands in
 *  another's. */
export function cloneSshProfile(p: SshProfile): SshProfile {
  return { ...p, extraArgs: [...p.extraArgs], ...sshPowerFields(p) };
}

/** `p` with its dialog-only fields (`SshPowerFields`: power and the keep switch) replaced by
 *  those of `source` (or removed when there is none). A launch from the form saves what the human typed in the SSH fields; the form
 *  has no power fields, so they come from the machine as it is stored NOW and a stale
 *  snapshot cannot revert an edit made in the Remote machines dialog. */
export function withPowerFrom(p: SshProfile, source: SshProfile | undefined | null): SshProfile {
  const rest: Record<string, unknown> = { ...p, extraArgs: [...p.extraArgs] };
  for (const key of [...POWER_ARGV_FIELDS, "powerPreset", "idleStopMinutes", "keepSessions"]) delete rest[key];
  return { ...(rest as unknown as SshProfile), ...sshPowerFields(source) };
}

/** Whether the machine has any power command or an idle limit. */
export function hasPowerConfig(p: SshProfile): boolean {
  return POWER_ARGV_FIELDS.some((k) => (p[k]?.length ?? 0) > 0) || p.idleStopMinutes !== undefined;
}

/** The `identityFile` guard — see guard 2 of the invariant. What it actually
 *  is, stated precisely (#907 review NB3, which found the earlier framing
 *  overstated): **one line-break test, plus an armour test as a belt.** Real
 *  key material is multi-line — every PEM/OpenSSH private key wraps its base64
 *  body — so `/[\r\n]/` is what catches it, and the armour test fires
 *  independently only for the narrow case of a header pasted with its newlines
 *  already stripped. It is kept for exactly that case and matched
 *  case-insensitively, since a hand-mangled paste has no reason to preserve
 *  case either.
 *
 *  What still slips through, said plainly rather than left to be inferred: a
 *  single-line base64 key BODY pasted with no armour at all is indistinguishable
 *  from a path by shape, and this guard passes it. That is not a route by which
 *  loomux itself writes a credential — every realistic paste of a key carries
 *  its newlines — and the value would then be handed to `ssh -i` as a filename
 *  that does not exist, which fails loudly rather than storing anything. The
 *  guard fails closed on everything a key actually looks like; it is not a
 *  content classifier and does not claim to be one.
 *
 *  (A newline would also be nonsense in an argv word, so nothing legitimate is
 *  lost to the line-break test.) */
function identityPathOrNull(v: unknown): string | null {
  const path = trimmedOrNull(v);
  if (path === null) return null;
  if (/[\r\n]/.test(path)) return null;
  if (/^-----BEGIN/i.test(path)) return null;
  return path;
}

/** The `destination` guard. ssh parses argv, and a word starting with `-` is an
 *  OPTION to it, not a host — a profile whose destination begins with a dash is
 *  therefore not a destination at all, however it got there, and letting one
 *  through would hand the user's ssh an arbitrary flag from a stored file.
 *  Internal whitespace is refused for the same class of reason: a destination is
 *  one argv word, and a "host" containing a space is a mangled hand-edit rather
 *  than a target that could ever connect.
 *
 *  A failure here fails the WHOLE ENTRY (see `normalizeSshProfile`) rather than
 *  repairing the value — a destination we won't connect to is not a profile,
 *  and silently stripping the dash would connect the user somewhere they never
 *  asked for. Both directions enforce it: `encodeSshProfiles` runs the same
 *  guard, so such a profile cannot be SAVED either, not merely ignored on
 *  load.
 *
 *  EXPORTED for the launch seam (#887 S3). A profile that reaches ssh does not
 *  always come off disk: the launcher's inline create/edit form builds one out
 *  of text the human just typed, which has never been through the store at all.
 *  That form and `planPaneSetup` therefore run THIS function rather than a
 *  second leading-dash test of their own — one implementation, so the store and
 *  the launcher cannot drift into disagreeing about what a destination is. */
export function sshDestinationOrNull(v: unknown): string | null {
  const dest = trimmedOrNull(v);
  if (dest === null) return null;
  if (dest.startsWith("-")) return null;
  if (/\s/.test(dest)) return null;
  // …and the same check on the HOST, which the whole-word test above does not
  // reach. `user@-oProxyCommand=calc.exe` starts with `u`, so it sails past a
  // leading-dash test on the whole string — but the part after the `@` is the
  // HOST, and a host is not inert data: ssh_config's ProxyCommand/LocalCommand
  // expand `%h` into a command line, so a leading-dash host is option surface at
  // best and local command execution at worst (the shape of OpenSSH's own
  // CVE-2023-51385). ssh splits a destination on its LAST `@`, so this does too
  // — anything else would check a different string than ssh will.
  //
  // The USER half deliberately gets no dash test of its own (#907 review NF1):
  // `user` is `dest.slice(0, at)`, so it shares its FIRST CHARACTER with `dest`,
  // which the whole-word check two lines up has already rejected. A `user`
  // disjunct here could never fire — it was dead code, and dead code in a
  // security guard reads as a live protection that isn't one. A dashed user is
  // still refused; it is refused by the whole-word test.
  const at = dest.lastIndexOf("@");
  if (at !== -1) {
    const user = dest.slice(0, at);
    const host = dest.slice(at + 1);
    // An empty half (`@host`, `user@`) is a mangled hand-edit, not a target.
    if (!user || !host) return null;
    if (host.startsWith("-")) return null;
  }
  return dest;
}

/** The `proxyJump` guard: a comma-separated list of hops, each one a destination.
 *  `ssh -J` takes the list as ONE argv word and splits it itself, so the whole list
 *  is checked here with the one rule a single destination gets
 *  (`sshDestinationOrNull`): no leading `-`, no whitespace inside a hop, no empty
 *  user or host, and no dashed host after the last `@`.
 *
 *  Spaces AROUND a comma are tidied (`a, b` reads as `a,b`) because a human types
 *  them. Any bad hop fails the WHOLE list to null rather than being dropped: a
 *  list with one hop missing would route the connection through a different path
 *  than the one written down, which is worse than no jump host at all — and the
 *  launch seam refuses that difference out loud (`sshDiscardedFieldError`).
 *
 *  EXPORTED for the machines dialog, so its form and the store cannot disagree
 *  about what a jump list is. */
export function sshJumpListOrNull(v: unknown): string | null {
  const list = trimmedOrNull(v);
  if (list === null) return null;
  const hops = list.split(",").map((hop) => sshDestinationOrNull(hop));
  if (hops.some((hop) => hop === null)) return null;
  return hops.join(",");
}

function isRemoteShell(v: unknown): v is RemoteShell {
  return typeof v === "string" && (REMOTE_SHELLS as readonly string[]).includes(v);
}

/** Validate one profile, returning null on any malformation so the caller can
 *  drop THAT ENTRY and keep the rest (tabstore.ts's docked-pane tolerance, for
 *  the same reason: losing one profile beats losing the list). Only `id`, `name`
 *  and `destination` can fail an entry — without any one of them there is
 *  nothing to show, nothing to point a pane at, or nothing to connect to. Every
 *  other field degrades to null/default on its own.
 *
 *  EXPORTED for the launch seam (#887 S3), where it is a NORMALIZER rather than
 *  a decoder: the launcher's inline editor hands it an object built from raw
 *  form text, and gets back exactly what this store would have kept. That is
 *  what makes the profile a pane LAUNCHES and the profile that is SAVED the same
 *  object — without it, an identity file carrying key material (dropped on save)
 *  or an out-of-range port (dropped on save) would still have reached ssh on the
 *  command line, and the file would then disagree with the pane it started. */
export function normalizeSshProfile(v: unknown): SshProfile | null {
  if (!v || typeof v !== "object") return null;
  const r = v as Record<string, unknown>;
  const id = trimmedOrNull(r.id);
  const name = trimmedOrNull(r.name);
  const destination = sshDestinationOrNull(r.destination);
  if (!id || !name || !destination) return null;
  return {
    id,
    name,
    destination,
    port: boundedInt(r.port, MIN_SSH_PORT, MAX_SSH_PORT),
    identityFile: identityPathOrNull(r.identityFile),
    proxyJump: sshJumpListOrNull(r.proxyJump),
    remoteCwd: trimmedOrNull(r.remoteCwd),
    defaultCli: trimmedOrNull(r.defaultCli),
    remoteShell: isRemoteShell(r.remoteShell) ? r.remoteShell : DEFAULT_REMOTE_SHELL,
    keepaliveSeconds: boundedInt(r.keepaliveSeconds, MIN_KEEPALIVE_SECONDS, MAX_KEEPALIVE_SECONDS),
    extraArgs: Array.isArray(r.extraArgs)
      ? r.extraArgs.filter((a): a is string => typeof a === "string")
      : [],
    ...powerFieldsOf(r),
  };
}

/** One VALIDATED profile as it is written. An explicit key-by-key projection —
 *  the encode-side half of the allowlist, so a property some caller hung on the
 *  object (a `password` it thought it needed, a stray field from a future
 *  build) is never serialized. Optional fields are OMITTED when unset rather
 *  than written as `null`: this file is hand-editable, and an absent key is how
 *  "loomux passes nothing, your ssh_config decides" should look when read.
 *
 *  Takes an already-`normalizeSshProfile`d value, which is what makes the two
 *  directions provably agree: there is ONE implementation of every field guard,
 *  not a write-side copy that can drift from the read-side one. */
function profileToWire(p: SshProfile): Record<string, unknown> {
  return {
    id: p.id,
    name: p.name,
    destination: p.destination,
    remoteShell: p.remoteShell,
    ...(p.port !== null ? { port: p.port } : {}),
    ...(p.identityFile !== null ? { identityFile: p.identityFile } : {}),
    ...(p.proxyJump !== null ? { proxyJump: p.proxyJump } : {}),
    ...(p.remoteCwd !== null ? { remoteCwd: p.remoteCwd } : {}),
    ...(p.defaultCli !== null ? { defaultCli: p.defaultCli } : {}),
    ...(p.keepaliveSeconds !== null ? { keepaliveSeconds: p.keepaliveSeconds } : {}),
    ...(p.extraArgs.length ? { extraArgs: p.extraArgs } : {}),
    ...powerFieldsOf(p as unknown as Record<string, unknown>),
  };
}

/** Serialize the profile store for `saveSshProfiles`. Pretty-printed like
 *  settings.ts (this is a file a user may reasonably open and edit by hand),
 *  and it runs the SAME per-field guards decode does — a store assembled in
 *  memory gets no weaker validation than one read off disk, which is what makes
 *  the no-secrets invariant hold in both directions.
 *
 *  Entries that could not be a profile at all (no id / name / destination) are
 *  dropped rather than written, so a save can never introduce a row the next
 *  load would silently discard. */
export function encodeSshProfiles(store: SshProfileStore): string {
  const validated = (store.profiles ?? [])
    .map(normalizeSshProfile)
    .filter((p): p is SshProfile => p !== null);
  return JSON.stringify(
    { schemaVersion: stampedVersion(store.schemaVersion), profiles: dedupeById(validated).map(profileToWire) },
    null,
    2
  );
}

/** The `schemaVersion` a save writes: the store's OWN, carried through rather
 *  than re-stamped with this build's (#907 review NB2).
 *
 *  Decode already carries the file's version into the store, so an encode that
 *  discarded it made the round trip lossy in the one field whose entire job is
 *  to describe the file — an asymmetry decided by omission, in a module whose
 *  argument for routing encode through decode is that the two directions
 *  provably agree. The concrete case: a future v2 build stamps `2`; the user
 *  rolls back to a build like this one; adding a single profile would otherwise
 *  drop the v2-only fields (the allowlist — deliberate) AND rewrite the file's
 *  identity to `1`, so an unrelated edit silently re-labels the file. This
 *  build has no basis for that claim: the version it read is data, not a fact it
 *  gets to invent. Carrying it is also strictly non-destructive in the only
 *  direction that matters — a build can never RAISE a version it doesn't
 *  understand, because it only ever writes back what it read.
 *
 *  What this does NOT do, so the comment doesn't overclaim: it does not record
 *  that an older build edited a newer file. Nothing in the v1 shape can express
 *  that (it would take a separate "last written by" marker), and this is not
 *  one. It only stops a save from rewriting a version it knows nothing about.
 *
 *  Non-integer / absent / nonsensical values fall back to this build's version:
 *  that is the same reading `decodeSshProfiles` gives them, so a hand-mangled
 *  header lands on one answer rather than two. */
function stampedVersion(v: unknown): number {
  return typeof v === "number" && Number.isInteger(v) && v >= 1 ? v : SSH_PROFILES_SCHEMA_VERSION;
}

/** First occurrence of each id wins. Ids are what a persisted pane stores to
 *  find its profile again, so a duplicated id (a hand-copied entry, most
 *  likely) makes that lookup ambiguous; resolving it here — once, at the
 *  boundary — means no consumer has to. */
function dedupeById<T extends { id: string }>(items: T[]): T[] {
  const seen = new Set<string>();
  const out: T[] = [];
  for (const item of items) {
    if (!item || seen.has(item.id)) continue;
    seen.add(item.id);
    out.push(item);
  }
  return out;
}

/** Parse the persisted profile store, tolerating anything malformed by
 *  returning null (the caller then seeds `emptySshProfileStore()`), and
 *  tolerating a malformed ENTRY by dropping just that entry. Never throws: this
 *  runs at boot on a file the user is invited to hand-edit. */
export function decodeSshProfiles(raw: string | null): SshProfileStore | null {
  if (!raw) return null;
  let v: unknown;
  try {
    v = JSON.parse(raw);
  } catch {
    return null;
  }
  if (!v || typeof v !== "object") return null;
  const obj = v as { profiles?: unknown; schemaVersion?: unknown };
  // A file without a `profiles` array is not this file — degrade to defaults
  // rather than inventing an empty store over whatever it actually is.
  if (!Array.isArray(obj.profiles)) return null;
  const profiles = dedupeById(
    obj.profiles.map(normalizeSshProfile).filter((p): p is SshProfile => p !== null)
  );
  const schemaVersion =
    typeof obj.schemaVersion === "number" && Number.isInteger(obj.schemaVersion)
      ? obj.schemaVersion
      : SSH_PROFILES_SCHEMA_VERSION;
  return { schemaVersion, profiles };
}

// ---------------------------------------------------------------------------
// The one ordering rule the schema cannot express (#1332)
// ---------------------------------------------------------------------------

/** The two IPC calls the store needs, injected so the ordering below is
 *  exercisable without a backend (`src/pty.ts` supplies the real pair). */
export interface SshProfileIo {
  load: () => Promise<string | null>;
  save: (contents: string) => Promise<void>;
}

/** Whether a launch from the form should save its connection back (#3950).
 *
 *  A launch used to write the whole profile every time. The form's picker is a
 *  snapshot, and the Remote machines dialog (opened from the top bar, or from
 *  another welcome form) can edit or delete the same machine under it — so a
 *  later launch from the stale form would revert the edit, or re-create a machine
 *  the human deleted. The rule keeps the human's own typing and refuses the rest:
 *
 *  - `stored === null`: the file could not be read. Say `"write"` and let the
 *    store decline it (`declined-unread`); "I could not look" is not "it is gone".
 *  - `seen` unset: a connection this form created. Write it.
 *  - the id is no longer stored: it was deleted elsewhere. Never re-create it.
 *  - the form says what `seen` says: nothing was typed, so nothing is saved, and a
 *    newer stored copy is not overwritten with the snapshot.
 *  - otherwise the human edited it: write their version.
 *
 *  `seen` is the profile as this form last read or wrote it. Compared through the
 *  store's own normalizer and encoder, so the comparison and the file agree on
 *  what a field is. */
export function shouldPersistProfile(
  form: SshProfile,
  seen: SshProfile | undefined,
  stored: readonly SshProfile[] | null
): boolean {
  if (stored === null || !seen) return true;
  if (!stored.some((p) => p.id === form.id)) return false;
  const wire = (p: SshProfile): string | null => {
    const kept = normalizeSshProfile(p);
    return kept ? encodeSshProfiles({ schemaVersion: SSH_PROFILES_SCHEMA_VERSION, profiles: [kept] }) : null;
  };
  const typed = wire(form);
  return typed === null || typed !== wire(seen);
}

/** What a `write` did. `declined-unread` is the interesting one: the store
 *  refused to publish because it has never successfully read the file, so it
 *  does not know what it would be overwriting. */
export type SshProfileWrite = "saved" | "declined-unread" | "failed";

/** Reads and writes the whole `sshprofiles.json` blob, holding the invariant
 *  that makes one shared file safe for a form that edits one connection.
 *
 *  **A save publishes the WHOLE file, so it must never run against a store
 *  nobody has read.** The launcher starts with an empty profile list and fills
 *  it when the load resolves; a save that beats that — the human picking SSH,
 *  typing a destination and hitting Create while the read is still in flight,
 *  or any launch at all after a read that REJECTED — would serialize the empty
 *  list plus the one new connection as the entire file and silently destroy
 *  every saved connection. No error anywhere, because every individual step
 *  succeeded, and `persistSshProfile` is best-effort so even a thrown save is
 *  swallowed by design.
 *
 *  So every `write` awaits the read first, and a read that FAILED declines the
 *  write outright rather than treating "I could not look" as "there was nothing
 *  there" — the same distinction `restoreSshCard` (`src/main.ts`) already makes
 *  on the read side, where an unreadable store names itself instead of
 *  reporting the connection gone. The failure is not latched: the next write
 *  retries the read, so one transient IPC rejection does not disable
 *  persistence for the life of the form.
 *
 *  A load that RESOLVES is a complete answer even when there is nothing usable
 *  in it. An absent file is first run; a blob `decodeSshProfiles` refuses is a
 *  file that is not this file, which `uistate.rs` has already renamed aside to
 *  `sshprofiles.corrupt.json` before it could get here (docs/features/ssh-panes.md).
 *  Both seed an empty store and both may be published over — that is the
 *  designed first-run path, not the accident above.
 *
 *  `write` takes ONE profile and nothing else, which is what makes the defect
 *  unrepresentable rather than merely fixed (the `GroupBoardEdit` argument in
 *  `boardprefs.ts`): the caller cannot hand over a profile LIST at all, so it
 *  cannot hand over an empty one, and it cannot hand over a `schemaVersion`
 *  either — the store carries that off the record it just re-read, so a future
 *  v2 file cannot be re-stamped v1 by a form that never saw it (`stampedVersion`,
 *  #907 NB2).
 *
 *  This is a class with injected IO rather than a pure function because the
 *  invariant IS an ordering between two async calls — there is nothing to
 *  assert about a single value. Precedent: `BoardPrefsStore` (`boardprefs.ts`),
 *  which fixed this same defect class on `boardprefs.json` (#1270 review B1).
 *  Keeping it out of `launcher.ts` is what makes it testable at all: DOM wiring
 *  is validated by hand here, and this is the part with a race in it. */
export class SshProfilesStore {
  private store: SshProfileStore = emptySshProfileStore();
  /** The blob has been read back at least once — including "the file is not
   *  there", which is a complete answer (an empty store), not a gap. */
  private loaded = false;
  /** The read in flight, shared by every concurrent caller so a burst of
   *  gestures cannot start several. Cleared on failure so a later call retries. */
  private reading: Promise<boolean> | null = null;
  /** The tail of the write queue — see `write`. Starts resolved, so the first
   *  write costs one microtask and nothing else. */
  private writing: Promise<unknown> = Promise.resolve();
  /** Told after a write that saved. */
  private readonly listeners = new Set<() => void>();
  /** An explicit field, not a constructor parameter property: node's
   *  strip-only TypeScript (what `npm test` runs) rejects those outright, so
   *  the terser form would make this module untestable in this repo. */
  private readonly io: SshProfileIo;

  constructor(io: SshProfileIo) {
    this.io = io;
  }

  /** Whether the store now reflects the file. Never throws. */
  private ensureLoaded(): Promise<boolean> {
    if (this.loaded) return Promise.resolve(true);
    if (!this.reading) {
      this.reading = this.io.load().then(
        (raw) => {
          this.store = decodeSshProfiles(raw) ?? emptySshProfileStore();
          this.loaded = true;
          this.reading = null;
          return true;
        },
        () => {
          this.reading = null;
          return false;
        }
      );
    }
    return this.reading;
  }

  /** Call `cb` after each write that saved, so a view that names a connection can read
   *  it again. Returns the unsubscribe. */
  onChange(cb: () => void): () => void {
    this.listeners.add(cb);
    return () => this.listeners.delete(cb);
  }

  /** Every saved connection, or `null` if the file could not be read — which a
   *  caller must NOT collapse into `emptySshProfileStore()`. "I could not look"
   *  is not "you have no saved connections", and a picker that says the second
   *  when the first is true invites the human to recreate a connection that
   *  already exists.
   *
   *  Returns a DEEP copy: the store is long-lived and handing out its interior
   *  would let a caller's edit to a profile land in the file at the next write
   *  without ever going through `write`. */
  async read(): Promise<SshProfileStore | null> {
    if (!(await this.ensureLoaded())) return null;
    return {
      schemaVersion: this.store.schemaVersion,
      profiles: this.store.profiles.map(cloneSshProfile),
    };
  }

  /** Create or update one connection and publish the whole file.
   *
   *  **Writes serialize.** Each one waits for the previous to have LANDED before
   *  it publishes, because two overlapping writes each publish a whole blob and
   *  the backend applies them in completion order, not call order — so a blob
   *  computed first but landing second silently drops whatever the other one
   *  added. That is the same lost-update this class exists to prevent, one level
   *  up: the read-before-publish rule stops a save built from a list nobody
   *  read, and this stops a save built from a list that was correct when it was
   *  computed and stale by the time it landed.
   *
   *  Serialized HERE rather than left to the caller (#1358 review N2). Today the
   *  only caller is `persistSshProfile`, behind `SubmitLatch` — `submit` takes
   *  `latch.begin()` before any await, so a second concurrent submit cannot
   *  start and the interleaving is unreachable. But this class's whole argument
   *  is that an ordering nobody enforces is not an ordering, and a doc-comment
   *  asking the next caller to be single-flight is exactly that. The invariant
   *  is cheaper to keep than to document.
   *
   *  `BoardPrefsStore` (`boardprefs.ts`), the precedent this class is modelled
   *  on, does NOT serialize. That divergence is deliberate and is *not* a claim
   *  about whether its own caller is safe — it is a different feature's module
   *  and widening this diff into it would make the review worse. Flagged, not
   *  changed.
   *
   *  Keeps position on an edit and appends on a create — a picker that reorders
   *  itself under the human every time they launch is its own small bug. */
  write(profile: SshProfile): Promise<SshProfileWrite> {
    return this.enqueue(() => this.publish(profile));
  }

  /** Delete one connection by id and publish the whole file.
   *
   *  The same rules as `write`, because it is the same hazard: it shares the
   *  write queue, so a remove cannot land before an earlier write has, and it
   *  awaits the read first, so a store nobody has read declines
   *  (`declined-unread`) instead of publishing a list it never saw.
   *
   *  Takes an id and nothing else — no list, no version — for the reason `write`
   *  takes one profile: a caller that cannot name a list cannot name an empty one.
   *
   *  An id the file does not hold is a SUCCESS that publishes nothing: the end
   *  state the caller asked for already holds, and rewriting an unchanged file
   *  would only make a second writer's lost-update window wider. A pane that
   *  persisted this id keeps it; its Reconnect card reports the connection gone,
   *  which is the honest reading of a deleted machine. */
  remove(id: string): Promise<SshProfileWrite> {
    return this.enqueue(() => this.unpublish(id));
  }

  /** Append one read-modify-publish step to the write queue.
   *
   *  The chain's tail never rejects: every step resolves a `SshProfileWrite` on
   *  every path, and the handlers below discharge anything a future edit might
   *  throw, so one failure cannot wedge every later write behind a rejected
   *  promise. */
  private enqueue(step: () => Promise<SshProfileWrite>): Promise<SshProfileWrite> {
    const mine = this.writing.then(step).then((done) => {
      if (done === "saved") for (const cb of this.listeners) cb();
      return done;
    });
    this.writing = mine.then(
      () => undefined,
      () => undefined
    );
    return mine;
  }

  /** One remove's read-modify-publish. Never called directly — `remove` owns
   *  the queueing. */
  private async unpublish(id: string): Promise<SshProfileWrite> {
    if (!(await this.ensureLoaded())) return "declined-unread";
    if (!this.store.profiles.some((p) => p.id === id)) return "saved";
    this.store = {
      schemaVersion: this.store.schemaVersion,
      profiles: this.store.profiles.filter((p) => p.id !== id),
    };
    try {
      await this.io.save(encodeSshProfiles(this.store));
      return "saved";
    } catch {
      return "failed";
    }
  }

  /** One write's read-modify-publish. Never called directly — `write` owns the
   *  queueing, so there is no way to reach this and skip it. */
  private async publish(profile: SshProfile): Promise<SshProfileWrite> {
    if (!(await this.ensureLoaded())) return "declined-unread";
    // Copied on the way IN, the mirror of `read`'s copy on the way out: the
    // store outlives the call, so keeping the caller's object would let an edit
    // made after this returns ride into the NEXT write's blob without ever
    // being handed over. Symmetric, so neither direction is the weak one.
    const taken: SshProfile = cloneSshProfile(profile);
    const existing = this.store.profiles.some((p) => p.id === taken.id);
    this.store = {
      // The FILE's version, off the record just re-read — never the caller's.
      schemaVersion: this.store.schemaVersion,
      profiles: existing
        ? this.store.profiles.map((p) => (p.id === taken.id ? taken : p))
        : [...this.store.profiles, taken],
    };
    try {
      await this.io.save(encodeSshProfiles(this.store));
      return "saved";
    } catch {
      // Best-effort, the `persistTabs` contract: a connection that started is
      // worth more than the record of it. The in-memory store keeps the newer
      // value, so the next launch re-offers it.
      return "failed";
    }
  }
}
