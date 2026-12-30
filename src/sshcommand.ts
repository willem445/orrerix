// Pure, DOM-free ssh argv builder for SSH panes (#887 plan part 4/6-a, slice
// S2). No Tauri or DOM imports — unit-testable under `node --test` (mirrors
// spawnexpiry.ts / layout.ts). Independent of S1 (src/sshprofile.ts): this
// module takes flat primitive params, never the profile type, so S1 and S2
// can land from parallel worktrees with no shared surface.
//
// The pane spawns via the existing spawnPty argv path with zero backend
// changes (ssh.exe rides pty.rs's direct-native-exe spawn) — this module's
// only job is producing that argv. `program` is a plain parameter rather
// than a hardcoded "ssh" literal so a test (or hand-validation) can
// substitute a local fake-ssh stub, the same seam src-tauri/tests/ uses for
// fake agent CLIs.

import { KEEP_ARGV0, KEEP_SCRIPT, keepScriptArgs, type KeepLaunch } from "./tmuxkeep.ts";

/** The remote's default shell, as the user DECLARES it — never detected.
 *  Detecting a remote shell from here would mean probing the remote host
 *  before we can even build the connect command; the field exists so the
 *  quoting choice is the user's explicit, documented call.
 *
 *  `"cmd"` means the remote sshd's `DefaultShell` is `cmd.exe` — the OpenSSH-
 *  for-Windows default. A remote configured with a PowerShell `DefaultShell`
 *  is NOT covered by either scheme and is unsupported in v1: PowerShell's
 *  quoting rules differ from cmd.exe's (`$(...)` expands even inside double
 *  quotes, which is strictly worse than any gap documented below), so
 *  declaring `"cmd"` against a PowerShell remote is a user error, not
 *  something this module can quote its way around. `buildSshArgv` refuses
 *  any `remoteShell` value outside `"posix"` / `"cmd"` rather than guessing. */
export type RemoteShell = "posix" | "cmd";

export interface SshCommandParams {
  /** `user@host`, or an ssh-config `Host` alias — opaque to this module. */
  destination: string;
  port?: number;
  /** Path to a private key, passed as `-i` (a path, never key material). */
  identityFile?: string;
  /** Jump hosts, one comma-separated list, passed as `-J <list>`. Each hop is
   *  checked the way `destination` is (see the backstop in `buildSshArgv`). */
  proxyJump?: string;
  /** Emits `ServerAliveInterval=<n>` only when set. Unset means nothing is
   *  passed, so the user's own ssh config always wins — same posture as the
   *  rest of the profile (no credential handling, no silent overriding). */
  keepaliveSeconds?: number;
  /** Extra raw ssh option tokens, passed through verbatim and in order. */
  extraArgs?: string[];
  remoteShell: RemoteShell;
  /** Remote working directory to `cd` into before the remote command. */
  remoteCwd?: string;
  /** argv of the program to run on the remote host. Absent/empty means a
   *  plain login shell: ssh allocates its own tty, no `-t`, no trailing
   *  `--`/command. */
  remoteCommand?: string[];
  /** A kept launch (#3980): the remote command runs inside the named tmux session (see
   *  `src/tmuxkeep.ts`). Read by the POSIX builder only, and only with a remote command.
   *  Absent means the command line is byte-for-byte what it was before this field. */
  keep?: KeepLaunch;
}

/** Escapes one token for a POSIX remote shell: wrap in single quotes, and
 *  end-quote/escaped-quote/re-open-quote any embedded single quote. This is
 *  the standard, provably-safe POSIX quoting scheme — nothing inside single
 *  quotes is special except `'` itself. */
function posixQuote(token: string): string {
  return `'${token.replace(/'/g, `'\\''`)}'`;
}

/** Escapes one token for a `cmd.exe` remote shell: wrap in double quotes,
 *  double any embedded double quote (the convention `cmd.exe`'s own quoted-
 *  run parsing honors — confirmed against a real `cmd.exe` in
 *  test/sshcommand.test.ts).
 *
 *  Refuses rather than silently mangling in two cases a real `cmd.exe` gets
 *  wrong no matter how the token is quoted:
 *  - a newline: `cmd.exe` only ever reads the first line of a `/C` command
 *    line, so a token carrying one doesn't get quoted wrong, it gets
 *    *truncated* — the rest of the command silently never runs.
 *  - a trailing backslash: the receiving program's own argv parser (the
 *    `CommandLineToArgvW` convention) treats a run of backslashes
 *    immediately before a quote as escaping that quote, so a token ending in
 *    `\` merges with whatever quoted text follows instead of closing.
 *
 *  Unlike POSIX single-quoting, this is still NOT a fully injection-proof
 *  scheme even after both of the above: `cmd.exe` expands `%VAR%` even
 *  inside double quotes, a known, unclosable `cmd.exe` hazard. That gap is
 *  why `remoteShell` is documented as a declaration, not a security
 *  boundary: the caller chose "cmd" and accepts cmd.exe's own quoting
 *  limits, the same way choosing "posix" accepts whatever the remote's
 *  actual shell turns out to be. */
function cmdQuote(token: string): string {
  if (token.includes("\n") || token.includes("\r")) {
    throw new Error(
      `cmd.exe quoting: refusing a remote-command token containing a newline — cmd.exe /C reads only ` +
        `the first line and silently drops the rest: ${JSON.stringify(token)}`,
    );
  }
  if (token.endsWith("\\")) {
    throw new Error(
      `cmd.exe quoting: refusing a token ending in '\\' — a trailing backslash immediately before the ` +
        `closing quote escapes it instead of ending the argument, merging it with the next token: ${JSON.stringify(token)}`,
    );
  }
  if (token === "") return '""';
  return `"${token.replace(/"/g, '""')}"`;
}

/** Escapes `remoteCwd` for the `cd /d` prefix. Same double-quote-doubling
 *  convention as `cmdQuote`, but does NOT refuse a trailing backslash: `cd`
 *  is one of cmd.exe's own INTERNAL commands, never spawned as a separate
 *  process, so its argument is parsed entirely by cmd.exe's own tokenizer —
 *  not by a spawned program's `CommandLineToArgvW` convention, which is the
 *  thing a trailing backslash before a quote actually confuses (see
 *  `cmdQuote`). Confirmed against a real `cmd.exe`: `cd /d
 *  "C:\Windows\System32\"` (trailing backslash) changes to that directory
 *  correctly. Still refuses a newline — that truncates the whole `/C`
 *  command line regardless of which command consumes the truncated
 *  remainder, cd included. */
function cmdQuoteCwd(token: string): string {
  if (token.includes("\n") || token.includes("\r")) {
    throw new Error(
      `cmd.exe quoting: refusing a remoteCwd containing a newline — cmd.exe /C reads only the first ` +
        `line and silently drops the rest: ${JSON.stringify(token)}`,
    );
  }
  if (token === "") return '""';
  return `"${token.replace(/"/g, '""')}"`;
}

/** Builds the POSIX-targeted remote command string.
 *
 *  The `cd`-then-`exec` core is wrapped in `exec "$SHELL" -l -i -c <core>`
 *  (#2395), and that wrap is the whole fix for "bash: exec: copilot: not
 *  found" on a host where `copilot` is installed and an interactive login
 *  finds it. sshd runs a remote command through the account's shell with `-c`
 *  — sshd(8): "the client either requests an interactive shell or execution of
 *  a non-interactive command, which sshd will execute via the user's shell
 *  using its -c option" — which is neither a login shell nor an interactive
 *  one, so it reads neither the login files (`/etc/profile`, `~/.profile`,
 *  `~/.zprofile`) nor the interactive ones (`~/.bashrc`, `~/.zshrc`). Those
 *  are where a user-installed CLI gets onto `PATH`: nvm's export,
 *  `~/.local/bin`, `~/.npm-global/bin`, the pnpm/volta/bun shims. A CLI in
 *  `/usr/bin` works; the ones agents actually install do not. Re-entering the
 *  account's own shell as a login+interactive one gets the same `PATH` the
 *  human sees at a prompt.
 *
 *  Both flags are load-bearing, and neither alone fixes it:
 *  - `-l` alone misses nvm on Ubuntu, because that export lives in `~/.bashrc`
 *    past its `case $- in *i*) ;; *) return;; esac` early return, which a
 *    non-interactive shell takes.
 *  - `-i` alone misses `~/.profile` — bash reads it for a LOGIN shell, and an
 *    interactive non-login shell goes to `~/.bashrc` instead — which is where
 *    `~/.local/bin` and `~/.npm-global/bin` are usually added.
 *
 *  `"$SHELL"` rather than a literal `bash`: the account's shell may be zsh or
 *  fish, and `bash -lic` would then source the wrong files entirely — the same
 *  class of guess `remoteShell` exists to refuse. `$SHELL` is not a guess, it
 *  is read from the environment sshd itself set up: openssh-portable's
 *  `session.c` does `child_set_env(&env, &envsize, "SHELL", shell)` over
 *  `shell = (pw->pw_shell[0] == '\0') ? _PATH_BSHELL : pw->pw_shell`, so on
 *  this path it is always set and always non-empty. It is double-quoted so a
 *  shell path containing a space is one word.
 *
 *  Not a `PATH=`-prefix: that would mean naming the directories a CLI might be
 *  installed in, which is the machine-specific guess CLAUDE.md constraint 8
 *  forbids baking into product code.
 *
 *  The core is `posixQuote`d ONCE more, so the whole of it arrives as a single
 *  `-c` argument no matter what is in `remoteCwd` or the command tokens — the
 *  outer shell sees one single-quoted word. Both `exec`s are kept: the outer
 *  replaces sshd's shell with the login shell, the inner replaces the login
 *  shell with the CLI, so the wrap costs no extra process at the far end.
 *
 *  The cost, accepted because `-t` is already forced and a TUI is expected: an
 *  interactive login shell can print MOTD/banner/rc chatter before the TUI
 *  paints. Documented in docs/features/ssh-panes.md. */
function buildPosixRemoteCommand(remoteCwd: string | undefined, remoteCommand: string[], keep?: KeepLaunch): string {
  const cmd = remoteCommand.map(posixQuote).join(" ");
  const core = keep
    ? keptCore(remoteCwd, remoteCommand, keep)
    : remoteCwd
      ? `cd ${posixQuote(remoteCwd)} && exec ${cmd}`
      : `exec ${cmd}`;
  return `exec "$SHELL" -l -i -c ${posixQuote(core)}`;
}

/** The core of a kept launch (#3980): `exec sh -c '<KEEP_SCRIPT>' orrerix-keep <args…>`.
 *
 *  The login shell above still supplies `PATH` (for `tmux` and for the CLI), and `sh`
 *  runs the script, so the account's own shell (zsh, fish) parses only this one line of
 *  quoted words and never the script. `KEEP_SCRIPT` is a constant with no single quote,
 *  and every value — the session id, the folder, the mode and each CLI word — is a
 *  positional parameter quoted by `posixQuote`. The `cd` moves into the script, which
 *  does it on every path that runs the CLI. */
function keptCore(remoteCwd: string | undefined, remoteCommand: string[], keep: KeepLaunch): string {
  const args = keepScriptArgs(keep, remoteCwd || undefined, remoteCommand).map(posixQuote).join(" ");
  return `exec sh -c ${posixQuote(KEEP_SCRIPT)} ${KEEP_ARGV0} ${args}`;
}

/** Builds the cmd.exe-targeted remote command string.
 *
 *  Deliberately UNCHANGED by #2395's login-shell wrap, and not by oversight:
 *  cmd.exe has no login/non-login distinction and no per-user rc file that
 *  sshd's `-c` invocation skips, so there is no lost `PATH` for a wrap to
 *  recover — and `"$SHELL"` would reach cmd.exe as that literal text, not an
 *  expansion (cmd.exe's own variable syntax is `%VAR%`). A test pins this path
 *  byte-for-byte against its pre-#2395 shape.
 *
 *  ALWAYS prefixes with `cd /d <quoted-cwd-or-".">` — even when the caller
 *  passed no `remoteCwd` — so the emitted string can never begin with a `"`
 *  character. That leading character matters because of how `cmd.exe`
 *  itself parses a `/C` (or `/K`) command line (`cmd /?`): unless the whole
 *  line is exactly two quote characters wrapping a bare executable name (it
 *  never is here — this scheme always emits at least four), old behavior
 *  applies: "if the first character is a quote character, strip the leading
 *  character and remove the last quote character on the command line". That
 *  strip inverts the quote state of the ENTIRE string — every run this
 *  scheme intended as quoted becomes unquoted, and `&`/`|`/`>` in a token
 *  parse as command separators regardless of how carefully that token was
 *  quoted. A string that does not start with `"` never triggers that strip,
 *  so `cmd.exe` tokenizes it normally and the per-token quoting above holds.
 *  Confirmed against a real `cmd.exe` in test/sshcommand.test.ts (this was
 *  the mechanism of the injection this module used to be vulnerable to). */
function buildCmdRemoteCommand(remoteCwd: string | undefined, remoteCommand: string[]): string {
  // `|| "."`, not `?? "."`: an empty-string remoteCwd is treated as absent,
  // matching buildPosixRemoteCommand's `remoteCwd ? ... : ...` truthiness
  // check. Nullish coalescing alone would quote `""` into `cd /d "" && ...`,
  // which cmd.exe rejects outright — the `&&` short-circuits and the actual
  // remote command never runs, while the posix path silently treats the
  // same input as "no cwd" and proceeds. Same input, same meaning, on both
  // shells.
  const cwd = remoteCwd || ".";
  const cmd = remoteCommand.map(cmdQuote).join(" ");
  return `cd /d ${cmdQuoteCwd(cwd)} && ${cmd}`;
}

function buildRemoteCommand(
  remoteShell: RemoteShell,
  remoteCwd: string | undefined,
  remoteCommand: string[],
  keep?: KeepLaunch
): string {
  switch (remoteShell) {
    case "posix":
      return buildPosixRemoteCommand(remoteCwd, remoteCommand, keep);
    case "cmd":
      // `keep` is ignored: a cmd.exe machine has no tmux (#3980).
      return buildCmdRemoteCommand(remoteCwd, remoteCommand);
    default: {
      // remoteShell is typed as RemoteShell (two members) but this value can
      // arrive from persisted/parsed data (an SSH profile loaded from disk)
      // that bypasses the type system at runtime — refuse rather than
      // silently mis-quoting under a scheme we don't recognize. See the
      // RemoteShell doc comment for why a PowerShell-DefaultShell remote is
      // the case most likely to land here, and why it's unsupported in v1.
      const unsupported: string = remoteShell as string;
      throw new Error(`buildSshArgv: unsupported remoteShell ${JSON.stringify(unsupported)} — declare "posix" or "cmd"`);
    }
  }
}

/** Builds the ssh argv for one pane. With no `remoteCommand`, the result is
 *  just the program plus any options plus the destination — a login shell,
 *  ssh allocates its own tty. With a `remoteCommand`, `-t` (force pty
 *  allocation — required for a remote TUI) precedes the option flags, and
 *  the destination is followed by the end-of-options separator `--` and
 *  ONE quoted remote-command string, so a hostile remote command can never
 *  be reinterpreted as more ssh options or more argv elements. */
export function buildSshArgv(program: string, params: SshCommandParams): string[] {
  // Cheap defensive refusal, in depth: `destination` sits before `--`, so
  // it's still raw ssh option surface, and a leading `-` would be parsed by
  // ssh as an option (e.g. `-oProxyCommand=<cmd>` runs `<cmd>` locally).
  // Today `destination` is always user-typed (agents don't reach SSH
  // profiles), so this isn't a live hole; full destination validation is
  // S1/S3's, this is just the one-line backstop if it ever does.
  if (params.destination.startsWith("-")) {
    throw new Error(
      `buildSshArgv: refusing a destination starting with '-' (${JSON.stringify(params.destination)}) — ` +
        `ssh would parse it as an option, not a target`,
    );
  }

  // The same backstop for every jump hop: `-J` takes the list as ONE word and
  // splits it itself, and a hop that starts with `-` is option surface again.
  if (params.proxyJump !== undefined) {
    for (const hop of params.proxyJump.split(",")) {
      if (hop.trim().startsWith("-")) {
        throw new Error(
          `buildSshArgv: refusing a jump host starting with '-' (${JSON.stringify(hop)}) — ` +
            `ssh would parse it as an option, not a target`,
        );
      }
    }
  }

  const hasRemoteCommand = !!params.remoteCommand && params.remoteCommand.length > 0;
  const argv: string[] = [program];

  if (hasRemoteCommand) argv.push("-t");

  if (params.port !== undefined) argv.push("-p", String(params.port));
  if (params.identityFile) argv.push("-i", params.identityFile);
  if (params.proxyJump) argv.push("-J", params.proxyJump);
  if (params.keepaliveSeconds !== undefined) {
    argv.push("-o", `ServerAliveInterval=${params.keepaliveSeconds}`);
  }
  if (params.extraArgs) argv.push(...params.extraArgs);

  argv.push(params.destination);

  if (hasRemoteCommand) {
    argv.push("--");
    argv.push(buildRemoteCommand(params.remoteShell, params.remoteCwd, params.remoteCommand!, params.keep));
  }

  return argv;
}

/** The options that make a connection test unable to hang or ask on the TARGET: `-T`
 *  (no tty), `BatchMode=yes` (no prompt for a password, passphrase or host-key answer —
 *  an unknown key fails instead), and a ten-second `ConnectTimeout`. A `-J` hop
 *  does not inherit command-line `-o` options, so a jump host can still wait at a
 *  prompt; the backend deadline covers that. They go
 *  FIRST, ahead of every profile option, because ssh keeps the first value it
 *  reads for an option: a profile's own `extraArgs` cannot switch them off. */
export const SSH_TEST_OPTIONS: readonly string[] = ["-T", "-o", "BatchMode=yes", "-o", "ConnectTimeout=10"];

/** The ssh argv of a connection test (`program` first, like every builder here):
 *  the same host options a pane would use — port, identity, jump hosts,
 *  keepalive, extra flags, destination — plus `SSH_TEST_OPTIONS`, and the remote
 *  command `exit 0`.
 *
 *  `exit 0` is one word that both a POSIX shell and cmd.exe run the same way, so
 *  the test needs no `remoteShell` quoting, and it never starts the agent CLI or
 *  a login shell: it proves the network path, the host key and the login, and
 *  nothing else. `remoteCwd` and `remoteCommand` are ignored for that reason. */
export function sshTestArgv(program: string, params: SshCommandParams): string[] {
  const argv = buildSshArgv(program, { ...params, remoteCwd: undefined, remoteCommand: undefined, keep: undefined });
  return [argv[0], ...SSH_TEST_OPTIONS, ...argv.slice(1), "--", "exit 0"];
}

/** The ssh arguments that reach a machine and nothing more, for the background session of
 *  the remote reads (#3953): `buildSshArgv` with no remote command and no folder, the
 *  program word dropped. The backend puts the options that make the session unable to
 *  prompt in front, and `--` plus its own fixed command after, so this list holds no
 *  `-t`, no `--` and no command. `remoteShell` does not matter here: nothing is quoted. */
export function sshProbeArgs(params: SshCommandParams): string[] {
  return buildSshArgv("ssh", { ...params, remoteCwd: undefined, remoteCommand: undefined, keep: undefined }).slice(1);
}

/** Whether a remote command line is being freshly minted or resumed —
 *  the loomux-minted session id is the same either way, only the flag
 *  changes (mirrors the local pre-mint mechanism launcher.ts already uses:
 *  `--session-id <id>` to create, `--resume <id>` to reattach). */
export type ClaudeSessionMode = "fresh" | "resume";

/** The CLIs whose session id is a value orrerix puts ON THE COMMAND LINE, and the
 *  flag each one uses to create and to reattach. The set is the answer to "does
 *  orrerix mint a session id for a CLI it launches on a remote machine": a CLI
 *  whose id is only discovered afterwards, in a store on the machine orrerix runs
 *  on, is not here, because that store is not on the remote host.
 *
 *  pi reattaches with the same flag it creates with: `--session-id <id>` opens
 *  the named session, or creates it with that id. omp's `--session-id` is the
 *  same. */
const SESSION_FLAGS: Readonly<Record<string, Readonly<Record<ClaudeSessionMode, string>>>> = {
  claude: { fresh: "--session-id", resume: "--resume" },
  pi: { fresh: "--session-id", resume: "--session-id" },
  omp: { fresh: "--session-id", resume: "--session-id" },
};

/** Whether `cli` takes a session id on its command line (see `SESSION_FLAGS`). */
export function remoteCliTakesSessionId(cli: string | null): boolean {
  return cli !== null && Object.prototype.hasOwnProperty.call(SESSION_FLAGS, cli);
}

/** The session flag and id for `cli` in `mode`, or `[]` for a CLI with no
 *  command-line session id. */
export function remoteSessionArgs(cli: string, sessionId: string, mode: ClaudeSessionMode): string[] {
  return remoteCliTakesSessionId(cli) ? [SESSION_FLAGS[cli][mode], sessionId] : [];
}

/** The claude session-identity flag pair for `mode`, space form (matches
 *  the flag shape claude itself documents; loomux's local launch path uses
 *  the same space-form convention). */
export function claudeSessionArgs(sessionId: string, mode: ClaudeSessionMode): string[] {
  return remoteSessionArgs("claude", sessionId, mode);
}

/** Rewrites a claude remote command's argv from its fresh shape to its
 *  resume shape: inserts `--resume <sessionId>` right after the program
 *  name. Only understands the space form (`--session-id <id>` / `--resume
 *  <id>`) — the same form `claudeSessionArgs` emits and the only form the
 *  local launch path ever produces — so it does NOT recognize an `=` form
 *  (`--resume=abc` survives untouched, alongside the newly-inserted
 *  `--resume <sessionId>`). The match is also purely by token identity, not
 *  position: ANY token that equals `--session-id` or `--resume` is stripped
 *  together with the token right after it, even if that token is actually
 *  another flag's value rather than a session flag. Pure token surgery —
 *  never inspects `sessionId` beyond using it as the resume value, so it
 *  works whether the original command was minted fresh moments ago or
 *  restored from a persisted pane. */
export function rewriteClaudeCommandForResume(remoteCommand: string[], sessionId: string): string[] {
  return rewriteCommandForResume(remoteCommand, sessionId, "claude");
}

/** The same rewrite for any CLI in `SESSION_FLAGS`: the session flag pair is
 *  stripped, and the CLI's own resume pair goes right after the program name. For
 *  a CLI with no command-line session id the pair is empty, so the command comes
 *  back with its session flags removed and nothing added. */
export function rewriteCommandForResume(remoteCommand: string[], sessionId: string, cli: string): string[] {
  const kept: string[] = [];
  for (let i = 0; i < remoteCommand.length; i++) {
    const token = remoteCommand[i];
    if (token === "--session-id" || token === "--resume") {
      i++; // also drop the id token that follows the flag
      continue;
    }
    kept.push(token);
  }
  const [program, ...rest] = kept;
  return program === undefined ? kept : [program, ...remoteSessionArgs(cli, sessionId, "resume"), ...rest];
}

/** The reconnect-time rewrite: rebuilds a full ssh argv in resume form from
 *  the same params a fresh connect used, given the session id that fresh
 *  connect recorded. This is what a dormant-pane Reconnect action (or a
 *  post-disconnect exit-banner Reconnect) calls — no reason to instead
 *  express it as a plain `buildSshArgv` at that call site, and the
 *  once-implemented rewrite gets the same adversarial quoting coverage as
 *  the fresh builder. */
export function sshResumeArgv(
  program: string,
  params: SshCommandParams,
  sessionId: string,
  cli: string = "claude"
): string[] {
  if (!params.remoteCommand || params.remoteCommand.length === 0) {
    throw new Error("sshResumeArgv requires a remoteCommand to rewrite into resume form");
  }
  return buildSshArgv(program, {
    ...params,
    remoteCommand: rewriteCommandForResume(params.remoteCommand, sessionId, cli),
  });
}
