// The in-pane welcome / pane-setup surface (#194). Shown on a fresh start, a new
// tab, and a pane split: the user picks what the pane becomes —
//   Agent        — one or N coding-agent CLI panes (a worktree name fans out to
//                  name-1 … name-N so every agent gets an isolated worktree)
//   Terminal     — a plain shell; the shell-kind picker spawns PowerShell, cmd,
//                  or Git Bash (#194 P2). Git Bash is enabled only when a
//                  Git-for-Windows install is discovered (else disabled, with a
//                  reason surfaced on the option).
//   File explorer— a PTY-less pane hosting a native-style file MANAGER rooted at a
//                  folder (#214): browse, open a file in the OS default app for its
//                  extension, new folder / rename / delete, jump-to-file by name.
//   File editor  — a PTY-less pane hosting the #174 file tree + code editor + #207
//                  search, rooted at a folder (#217). The Alt+F overlay, as a pane.
//   Git          — a PTY-less pane hosting the git view over a repo (#217): graph,
//                  status, diffs, staging, #208 worktree switching. The Alt+G
//                  overlay, as a pane.
//
// The CONTENT kinds take exactly one input — the folder / repo — and it is
// validated for REAL before the pane is made (does the directory exist? is it a git
// work tree?), so a typo'd path shows an inline error instead of a broken pane.
//
// This replaces the old modal launcher AND the global "agent mode" toggle: there
// is no global mode anymore, every pane declares its kind here at creation. The
// form is DOM; the kind-selection + validation core is the pure `panesetup.ts`
// (unit-tested). The form owns worktree creation so a failure surfaces inline and
// the user can fix the name and retry instead of losing their input.

import { invoke, pickDirectory } from "./transport.ts";
import { soloKnobFlags, soloKnobsOffered } from "./solomodel.ts";
import { gitWorktreeAdd, gitRepoRoot } from "./git";
import type { PaneKind, PaneSetupInput, ShellKind, ShellKindAvailability } from "./panesetup";
import {
  planPaneSetup,
  worktreeNameFor,
  SubmitLatch,
  shellKindOptions,
  resolveShellKind,
  isContentKind,
  sshRemoteCliWarning,
  sshRemoteCwdWarning,
  SSH_NO_CLIENT,
} from "./panesetup";
import {
  REMOTE_SHELLS,
  DEFAULT_REMOTE_SHELL,
  MAX_KEEPALIVE_SECONDS,
  MAX_SSH_PORT,
  MIN_KEEPALIVE_SECONDS,
  MIN_SSH_PORT,
  shouldPersistProfile,
  cloneSshProfile,
  sshPowerFields,
  withPowerFrom,
  type RemoteShell,
  type SshProfile,
} from "./sshprofile";
import { sshProfilesStore } from "./sshstore";
import { prepareMachineForLaunch } from "./machinepower";
import { launchRemoteAgent, launchSshPane, type RemoteAgentHost, type SshWelcomeResult } from "./launchssh";
import { RunOnSection } from "./launcherrunon";
import { runOnFormState, type RunOnLocalControl } from "./remoteagent";
import { manageMachinesButton } from "./machinesdialog";
import {
  agentCliKnobs,
  discoverGitBash,
  discoverSsh,
  sshAddIdentity,
} from "./pty";
import { type CliProbe, blockModelOptions } from "./modelcatalog";
import { modelCatalog } from "./modelprobe";
import { ModelPicker, seedPicker } from "./modelpicker";
import { ICON_SETUP_PREVIEW_PX, setupPreviewMark } from "./setuppreview";
import { admitRoot, ftRootIsDir } from "./fileapi";
import {
  AGENTS,
  addRecentRepo,
  getAutopilot,
  getChannelTools,
  getCustomCommand,
  getDefaultAgent,
  getRecentRepos,
  setAutopilot,
  setChannelTools,
  setCustomCommand,
  setDefaultAgent,
} from "./agents";
import { soloPrepare } from "./solo";
import { isSoloMcpCli } from "./panerestore";

export interface AgentLaunchSpec {
  name: string;
  /** Repo, worktree, or plain folder; undefined = home directory. */
  cwd?: string;
  command: string;
  /** Recorded resumable session id (#194 P4): minted here for a session-capable
   *  CLI (Claude) and passed to the pane so its layout snapshot can `--resume`
   *  the exact session on restore. Absent for best-effort CLIs / custom commands. */
  sessionId?: string;
  /** #271 W3 addendum, part A2: this pane's channel-scoped identity, minted
   *  BEFORE spawn via `orch_solo_prepare` — eagerly, but ONLY for claude/copilot
   *  (the CLIs with an MCP config seam; `command` above already carries the
   *  appended flags). Absent for every other CLI: those stay lazy, adopted only
   *  on the pane's first Connect gesture (`orch_solo_adopt`), so a codex/gemini/
   *  custom launch incurs no `__solo__` identity nobody asked for. Also absent
   *  if the mint itself failed — best-effort, never blocks the launch. */
  channelAgent?: { agentId: string; canSend: boolean; group: string };
  /** #364: true when this pane is a copilot agent launched with `--autopilot`
   *  (the Autopilot checkbox was on). Copilot opens its blocking "Enable
   *  autopilot mode" dialog on the pane's first message submit — for a solo
   *  pane that's the HUMAN's own first Enter, not a loomux kickoff, so nothing
   *  would otherwise answer it. Independent of `channelAgent`/channel tools:
   *  the dialog must be answered regardless of whether channel tools are on. */
  watchCopilotAutopilot?: boolean;
  /** #456: present (either `true` or `false`) whenever this pane is a
   *  non-custom copilot solo launch — the Autopilot toggle's actual state,
   *  recorded so a LATER Sessions-tab resume of a session from this cwd can
   *  re-derive the posture instead of guessing (`sessions.rs::scan_copilot`).
   *  Recorded for the OFF state too, not just ON: a later restore must be
   *  able to tell "explicitly launched without autopilot" from "no record at
   *  all", and disagreement between an ON and OFF record for the same folder
   *  always resolves to no flags (never the most recent one — see that
   *  module's ambiguity rule). `undefined` for every other CLI/kind — there's
   *  nothing to record, and `undefined` (not `false`) is how the caller tells
   *  "not a copilot launch" apart from "copilot launch, toggle off". */
  copilotAutopilotPosture?: boolean;
  /** #457: claude's counterpart to `copilotAutopilotPosture` — present
   *  (either `true` or `false`) whenever this pane is a non-custom claude
   *  solo launch, so a LATER Sessions-tab resume of the session THIS launch
   *  mints (keyed by `sessionId`, not a cwd — see `sessions.rs`'s
   *  `IntentKey::Session`) can re-derive the posture instead of the pre-#457
   *  unconditional bare `claude --resume <id>`. Same "record OFF too, not
   *  just ON" reasoning as the copilot field, though unlike copilot a
   *  claude session key can never become ambiguous (a minted session id
   *  never collides with another launch's). `undefined` for every other
   *  CLI/kind, same meaning as `copilotAutopilotPosture`'s `undefined`. */
  claudeAutopilotPosture?: boolean;
}

/** What a submitted welcome form resolves to — the caller (main.ts) spawns the
 *  chosen kind: a terminal converts the setup pane in place, agent panes fan out
 *  from it. */
export type WelcomeResult =
  | { kind: "terminal"; name: string; cwd?: string; shellKind: ShellKind }
  | { kind: "panes"; specs: AgentLaunchSpec[] }
  /** A file-explorer pane (#214): `root` is a directory this form has already
   *  confirmed exists, so the caller converts the setup pane in place. */
  | { kind: "files"; name: string; root: string }
  /** A file-editor pane (#217): same contract, same confirmed-directory `root`. */
  | { kind: "editor"; name: string; root: string }
  /** A git pane (#217): `root` is a directory this form has already confirmed is
   *  inside a git work tree (`gitRepoRoot`), so the pane can't open on a non-repo. */
  | { kind: "git"; name: string; root: string }
  /** A TO-DO pane (#3263 S4): the human's task list, which agents also write.
   *  `root` is the project whose per-workspace list the scope switch offers, and
   *  it is the one content root that may be BLANK — a rootless to-do pane is not
   *  broken, it is the global list. So this kind is the one the form does not
   *  probe: there is no directory it opens, and a vanished one costs the
   *  workspace half of a switch rather than the pane. */
  | { kind: "todo"; name: string; root: string }
  /** An SSH pane (#887 S3), or an Agent pane run on a remote machine (#3951). */
  | SshWelcomeResult;

const basename = (p: string): string => p.split(/[\\/]/).filter(Boolean).pop() ?? "";

/** Labeled form field wrapper. `hint` renders subdued after the label. */
function field(label: string, control: HTMLElement, hint?: string): HTMLElement {
  const wrap = document.createElement("div");
  wrap.className = "dlg-field";
  const lab = document.createElement("div");
  lab.className = "dlg-label";
  lab.textContent = label;
  if (hint) {
    const h = document.createElement("span");
    h.className = "opt";
    h.textContent = ` — ${hint}`;
    lab.appendChild(h);
  }
  wrap.append(lab, control);
  return wrap;
}

function select(options: [string, string][], value?: string): HTMLSelectElement {
  const sel = document.createElement("select");
  sel.className = "dlg-select";
  for (const [val, label] of options) {
    const opt = document.createElement("option");
    opt.value = val;
    opt.textContent = label;
    sel.appendChild(opt);
  }
  if (value) sel.value = value;
  return sel;
}

/** A plain text input with a placeholder — the shape every SSH field takes
 *  (#887 S3), where "unset" is a blank box and not a zero. */
function textInput(placeholder: string): HTMLInputElement {
  const input = document.createElement("input");
  input.className = "dlg-input";
  input.placeholder = placeholder;
  input.spellcheck = false;
  return input;
}

/** The SSH picker's "not a saved connection yet" option value. A sentinel rather
 *  than the empty string so it can never collide with a profile id. */
const SSH_NEW = "__new";

/** The number in an optional numeric field, or null when it is blank.
 *
 *  Deliberately does NOT clamp, round, or reject: a value that is out of range or
 *  not a whole number is carried through EXACTLY as typed, so the launch seam can
 *  see that the human typed something and refuse it by name
 *  (`sshDiscardedFieldError`). Sanitizing here would turn `99999` into "no port"
 *  before anything could notice a port had been asked for — which is precisely
 *  the silent discard this shape exists to avoid. A blank field is the one case
 *  that really does mean "unset". */
function optionalNumber(el: HTMLInputElement): number | null {
  const raw = el.value.trim();
  return raw ? Number(raw) : null;
}

function numberInput(value: number, min: number, max: number): HTMLInputElement {
  const input = document.createElement("input");
  input.className = "dlg-input dlg-num";
  input.type = "number";
  input.min = String(min);
  input.max = String(max);
  input.value = String(value);
  return input;
}

const intVal = (el: HTMLInputElement, fallback: number): number => {
  const n = parseInt(el.value, 10);
  return Number.isFinite(n) ? n : fallback;
};

export class WelcomeForm {
  /** The form root — mounted INSIDE a setup-state pane (not an overlay). */
  readonly el: HTMLElement;
  /** Called once with the chosen result; the caller spawns the kind. */
  onSubmit: ((result: WelcomeResult) => void) | null = null;

  private kindSel: HTMLSelectElement;
  private agentSel: HTMLSelectElement;
  private agentField: HTMLElement;
  private customField: HTMLElement;
  private customInput: HTMLInputElement;
  private countField: HTMLElement;
  private countInput: HTMLInputElement;
  private shellField: HTMLElement;
  private shellSel: HTMLSelectElement;
  /** Discovered shell-kind availability (#194 P2). Git Bash starts unavailable
   *  and is enabled once backend discovery resolves; PowerShell/cmd are always
   *  available on Windows. */
  private shellAvail: ShellKindAvailability = { gitBashPath: null };
  // ── SSH pane (#887 S3) ────────────────────────────────────────────────────
  // ONE section that is both the picker and the editor: choosing a saved
  // connection fills the fields, and submitting saves whatever they say and
  // launches it. Deliberately not a separate "edit" mode — there is no Settings
  // UI in this app to put one in (settings.ts is config-file-only), and a form
  // whose fields are what you launch cannot show you one connection while
  // starting another.
  private sshField: HTMLElement;
  private sshProfileSel: HTMLSelectElement;
  private sshNameInput: HTMLInputElement;
  private sshDestInput: HTMLInputElement;
  private sshPortInput: HTMLInputElement;
  private sshIdentityInput: HTMLInputElement;
  private sshJumpInput: HTMLInputElement;
  /** **Key passphrase** (#2368 slice A). Used ONCE, to run `ssh-add` on the
   *  identity above so the user's own agent holds the key — never saved, never
   *  put on a profile, never handed to a pane. Read into a local in `submit`
   *  and cleared in the same statement; see the ssh arm below. */
  private sshPassphraseInput: HTMLInputElement;
  /** The row `sshPassphraseInput` lives in, hidden while there is no identity
   *  file to load: a passphrase with no key path names nothing. */
  private sshPassphraseField: HTMLElement;
  private sshRemoteShellSel: HTMLSelectElement;
  private sshKeepaliveInput: HTMLInputElement;
  private sshExtraInput: HTMLInputElement;
  private sshCliSel: HTMLSelectElement;
  /** Run on (#3951): the machine picker of the Agent kind. */
  private readonly runOn: RunOnSection;
  private sshRemoteCwdInput: HTMLInputElement;
  /** Inline warnings for the SSH section: no local ssh client, or a profile
   *  naming a remote CLI this build doesn't know. Never a blocker on its own —
   *  the missing-client case is refused at submit, where it can say so once. */
  private sshWarn: HTMLElement;
  /** Owns `sshprofiles.json`: the read-once lifecycle, and the rule that a save
   *  never publishes a list nobody has read (#1332). The form hands it ONE
   *  profile and gets back what happened — it cannot reach the list or the
   *  `schemaVersion`, which is what makes the save-before-load defect
   *  unrepresentable here rather than merely absent. The window's ONE store
   *  (`sshstore.ts`): the Remote machines dialog edits the same file (#3950). */
  private readonly sshProfiles = sshProfilesStore;
  /** The saved connections as last read, for the picker and the field editor.
   *  A DISPLAY snapshot and never the source of a save — `sshProfiles` owns
   *  what reaches disk. */
  private sshKnown: SshProfile[] = [];
  /** The id a NEW connection will be saved under. Minted once when the human
   *  switches the picker to "new" rather than per submit, so a validation bounce
   *  and its retry save one profile, not two. */
  private sshNewId: string | null = null;
  /** The resolved local `ssh.exe`, or null when this machine has none / the
   *  probe hasn't landed yet. Resolved once per form. */
  private sshProgram: Promise<string | null> | null = null;
  private repoField: HTMLElement;
  /** The repo field's caption. The same control is the Agent
   *  "Repository" and the File-explorer "Folder" (#214) — one path input, two
   *  names, so the label follows the kind rather than lying about one of them. */
  private repoLabel: HTMLElement;
  /** The repo field: the ModelPicker control (#2010) — a dropdown of the recent
   *  directories plus the free-text escape, in place of the `<datalist>` whose
   *  suggestions browsers filter by the input's pre-filled text (the same
   *  defect the model field was rewritten to escape; modelpicker.ts:9-12). */
  private repoPicker: ModelPicker;
  private worktreeField: HTMLElement;
  private worktreeInput: HTMLInputElement;
  private nameField: HTMLElement;
  private nameInput: HTMLInputElement;
  // Autopilot toggle (agent kind): launch with the CLI's unattended "allow all"
  // flags. Default ON, persisted (#101).
  private autopilotField: HTMLElement;
  private autopilotInput: HTMLInputElement;
  /** #3919: a Solo pane's model and thinking level (`src/solomodel.ts`). */
  private soloKnobsField: HTMLElement;
  private soloModel: ModelPicker;
  private soloEffort: HTMLSelectElement;
  // Channel tools toggle (agent kind, claude/copilot only): eagerly mint a
  // channel-scoped MCP identity at launch. Default ON, persisted (#271 W3
  // addendum / PR #289 review round 2, N1).
  private channelToolsField: HTMLElement;
  private channelToolsInput: HTMLInputElement;
  private agentWarn: HTMLElement;
  /** The shared model catalog (#935): one probe per program for an answer worth
   *  keeping, and the one merge of curated suggestions with what the CLI
   *  reported. It is the app-wide instance (`modelprobe.ts`), so every form
   *  shares one memo.
   *
   *  A probe that found nothing is NOT kept (`worthKeeping`), so this form asking
   *  again — which it does on every CLI change — is what reaches a CLI installed
   *  since the app started. */
  private catalog = modelCatalog;
  /** Autopilot flags per program, memoized. Empty string = the CLI has no
   *  unattended flag surface, so the toggle is hidden/inert for it (#101). */
  private autopilotFlags = new Map<string, Promise<string>>();

  /** The card-header CLI preview (#1020 item 4) — the mark for whatever this form is
   *  currently describing, or hidden when it describes no agent at all. */
  private previewEl: HTMLElement;

  private errorEl: HTMLElement;
  private submitBtn: HTMLButtonElement;
  /** True once the user hand-edits the pane name; stops auto-fill. */
  private nameDirty = false;
  /** One-shot re-entrancy guard across submit's async gaps (rev-74 HIGH-1): a
   *  double-click / Enter-repeat can't spawn a duplicate group or double-start a
   *  pane. Released on a validation error (retry allowed), finished once the
   *  result fires (the pane is being converted/retired). */
  private latch = new SubmitLatch();

  /** `defaultFolder` seeds the path field: the working directory of the pane this
   *  one is splitting from (or the tab's active pane), so a file explorer opened
   *  beside an agent defaults to THAT agent's worktree rather than to whatever repo
   *  was last used app-wide (#214). Falls back to the most recent repo, as before. */
  constructor(defaultFolder?: string) {
    this.el = document.createElement("div");
    this.el.className = "welcome-form";

    const dlg = document.createElement("div");
    dlg.className = "welcome-card";

    const title = document.createElement("h2");
    title.textContent = "New pane";
    const subtitle = document.createElement("p");
    subtitle.className = "welcome-sub";
    subtitle.textContent = "Pick what this pane becomes.";
    // #1020 item 4: the card SHOWS which agent CLI it is about to launch, using the same
    // mark a pane header wears once it is running (`agentMark`, #992) — so the preview and
    // the thing it previews are the same glyph rather than two drawings of one idea. It
    // sits in the card's own header, opposite the title, which is the one spot on this
    // form that was empty at every width. `hidden` until a state names a CLI: most of them
    // do not, and `setupPreviewMark` is where that judgement lives.
    this.previewEl = document.createElement("span");
    this.previewEl.className = "welcome-preview";
    this.previewEl.hidden = true;
    const head = document.createElement("div");
    head.className = "welcome-head";
    const heading = document.createElement("div");
    heading.className = "welcome-heading";
    heading.append(title, subtitle);
    head.append(heading, this.previewEl);

    this.kindSel = select([
      ["agent", "Agent — a coding-agent CLI"],
      ["terminal", "Terminal — a shell"],
      ["files", "File explorer — browse files, open in their default app"],
      ["editor", "File editor — tree + code editor, rooted at a folder"],
      ["git", "Git — graph, status, diffs and worktrees for a repo"],
      ["todo", "To-do — your task list, shared with the agents you launch"],
      ["ssh", "SSH — a remote shell or agent CLI over your own ssh client"],
    ]);
    this.kindSel.addEventListener("change", () => this.applyKind());

    this.agentSel = document.createElement("select");
    this.agentSel.className = "dlg-select";
    for (const a of AGENTS) {
      const opt = document.createElement("option");
      opt.value = a.id;
      opt.textContent = a.label;
      this.agentSel.appendChild(opt);
    }
    this.agentSel.addEventListener("change", () => {
      this.customField.hidden = this.agentSel.value !== "custom";
      this.updateAgentWarning();
      this.applyAutopilot();
      this.applyChannelTools();
      this.applyRunOn();
      this.updateName();
      this.paintPreview();
    });
    this.agentField = field("Agent", this.agentSel);
    this.agentWarn = document.createElement("div");
    this.agentWarn.className = "dlg-error";
    this.agentField.appendChild(this.agentWarn);

    this.customInput = document.createElement("input");
    this.customInput.className = "dlg-input";
    this.customInput.placeholder = "e.g. aider --model sonnet";
    this.customInput.spellcheck = false;
    this.customInput.addEventListener("input", () => {
      this.updateAgentWarning();
      // Per keystroke, because the preview IS the feedback on what the typed command
      // resolves to — `aider …` badges an A, `bash` refuses to badge at all. The work is
      // one pure call plus an innerHTML write on a 20px glyph.
      this.paintPreview();
    });
    this.customField = field("Command", this.customInput);

    this.countInput = numberInput(1, 1, 8);
    this.countField = field(
      "Panes",
      this.countInput,
      "1 for a single agent; more fans out, suffixing worktrees -1…-N"
    );

    // Terminal shell picker (#194 P2): PowerShell / Command Prompt / Git Bash.
    // Git Bash is disabled until backend discovery finds a Git-for-Windows
    // install (probeGitBash below); PowerShell and cmd are always available.
    this.shellSel = select(shellKindOptions(this.shellAvail).map((o) => [o.key, o.label]));
    this.shellSel.value = "powershell";
    this.shellSel.addEventListener("change", () => this.updateName());
    this.shellField = field("Shell", this.shellSel, "PowerShell, Command Prompt, or Git Bash");
    this.applyShellAvailability();
    // Discover Git Bash off the main path; enable its option when it resolves.
    void this.probeGitBash();

    // SSH section (#887 S3). Built once; shown only for the ssh kind.
    this.sshProfileSel = select([[SSH_NEW, "New connection…"]]);
    this.sshProfileSel.addEventListener("change", () => this.applySshProfile());
    this.sshNameInput = textInput("e.g. build box");
    this.sshDestInput = textInput("user@host, host, or an ssh_config alias — required");
    this.sshDestInput.addEventListener("input", () => this.updateName());
    this.sshNameInput.addEventListener("input", () => this.updateName());
    this.sshPortInput = textInput("22");
    this.sshPortInput.type = "number";
    this.sshPortInput.min = String(MIN_SSH_PORT);
    this.sshPortInput.max = String(MAX_SSH_PORT);
    this.sshPortInput.className = "dlg-input dlg-num";
    this.sshIdentityInput = textInput("path to a private key — optional");
    this.sshIdentityInput.addEventListener("input", () => this.updateSshPassphraseField());
    this.sshJumpInput = textInput("e.g. bastion.example.net — optional");
    this.sshPassphraseInput = textInput("only if that key is passphrase-protected");
    // `password` so it is never rendered, and `autocomplete="off"` /
    // `name=""` so no browser credential store is invited to remember a value
    // orrerix has promised not to keep either.
    this.sshPassphraseInput.type = "password";
    this.sshPassphraseInput.autocomplete = "off";
    this.sshPassphraseInput.name = "";
    this.sshRemoteShellSel = select(
      REMOTE_SHELLS.map((s) => [s, s === "posix" ? "POSIX (sh/bash/zsh)" : "cmd.exe"] as [string, string]),
      DEFAULT_REMOTE_SHELL
    );
    this.sshKeepaliveInput = textInput("off");
    this.sshKeepaliveInput.type = "number";
    this.sshKeepaliveInput.min = String(MIN_KEEPALIVE_SECONDS);
    this.sshKeepaliveInput.max = String(MAX_KEEPALIVE_SECONDS);
    this.sshKeepaliveInput.className = "dlg-input dlg-num";
    this.sshExtraInput = textInput("e.g. -o StrictHostKeyChecking=ask");
    // The remote CLI list is the same catalog the Agent kind offers, minus
    // "custom…" (whose command line is a LOCAL one the user owns — appending it
    // to a remote command would run a machine's worth of assumptions on another
    // machine), plus the entry that makes an SSH pane useful without any agent
    // at all: a plain login shell.
    this.sshCliSel = select([
      ["", "None — a plain login shell"],
      ...AGENTS.filter((a) => a.id !== "custom").map((a) => [a.id, a.label] as [string, string]),
    ]);
    this.sshCliSel.addEventListener("change", () => {
      this.updateSshWarning();
      this.paintPreview();
    });
    this.sshRemoteCwdInput = textInput("directory on the REMOTE host — optional");
    this.sshRemoteCwdInput.addEventListener("input", () => this.updateSshWarning());
    this.sshWarn = document.createElement("div");
    this.sshWarn.className = "dlg-error";
    this.sshPassphraseField = field(
      "Key passphrase",
      this.sshPassphraseInput,
      "used once to load that key into your ssh-agent — never saved"
    );
    // Hidden until something names a key. `field()` leaves `hidden` at the
    // HTMLElement default of `false`, so without this the row paints in the
    // window before the profile read resolves — and forever when that read
    // returns null or an empty list (#2397 review W1). The kind switch below
    // is what re-decides it; this is the state it starts from.
    this.sshPassphraseField.hidden = true;
    const sshRow = (...fields: HTMLElement[]): HTMLElement => {
      const row = document.createElement("div");
      row.className = "dlg-row";
      row.append(...fields);
      return row;
    };
    this.sshField = document.createElement("div");
    this.sshField.className = "dlg-field";
    this.sshField.append(
      sshRow(
        field("Connection", this.sshProfileSel, "saved connections live in sshprofiles.json — never a credential"),
        manageMachinesButton(() => void this.reloadSshMachines())
      ),
      sshRow(field("Name", this.sshNameInput), field("Destination", this.sshDestInput)),
      sshRow(
        field("Port", this.sshPortInput, "blank = your ssh config"),
        field("Identity file", this.sshIdentityInput, "a path, never a key")
      ),
      this.sshPassphraseField,
      field("Jump host", this.sshJumpInput, "reach it through other hosts, comma-separated — blank = direct"),
      sshRow(
        field("Remote shell", this.sshRemoteShellSel, "how the remote command is quoted"),
        field("Keepalive (s)", this.sshKeepaliveInput, "blank = your ssh config")
      ),
      field("Extra ssh flags", this.sshExtraInput, "space-separated argv words, passed through in order"),
      sshRow(
        field("Remote CLI", this.sshCliSel),
        field("Remote folder", this.sshRemoteCwdInput, "cd'd into before the CLI starts")
      ),
      this.sshWarn
    );

    // #2010: the repo field is the ModelPicker control, not a `<datalist>` —
    // browsers filter a datalist's suggestions by the input's current text, so
    // the pre-filled default hid every recent that didn't start with it. The
    // picker lists every recent directory regardless of the text, and its
    // `custom…` escape keeps the field wider than the list: an unknown path is
    // normal, so free text and Browse… behave exactly as before.
    this.repoPicker = new ModelPicker();
    this.repoPicker.input.spellcheck = false;
    this.repoPicker.onChange = () => {
      this.updateName();
    };
    const browse = document.createElement("button");
    browse.className = "dlg-btn";
    browse.type = "button";
    browse.textContent = "Browse…";
    browse.addEventListener("click", () => void this.pickRepo());
    const repoRow = document.createElement("div");
    repoRow.className = "dlg-row";
    repoRow.append(this.repoPicker.root, browse);
    this.repoField = field("Repository", repoRow);
    this.repoLabel = this.repoField.querySelector<HTMLElement>(".dlg-label")!;

    this.worktreeInput = document.createElement("input");
    this.worktreeInput.className = "dlg-input";
    this.worktreeInput.placeholder = "e.g. fix-auth — empty to work in the repo itself";
    this.worktreeInput.spellcheck = false;
    this.worktreeInput.addEventListener("input", () => this.updateName());
    this.worktreeField = field("Worktree", this.worktreeInput, "optional, creates branch + folder");

    this.nameInput = document.createElement("input");
    this.nameInput.className = "dlg-input";
    this.nameInput.spellcheck = false;
    this.nameInput.addEventListener("input", () => (this.nameDirty = true));
    this.nameField = field("Pane name", this.nameInput);

    // Autopilot toggle (#101): launch the agent with the same unattended
    // permission flags a group worker gets (claude's Auto mode + git/gh
    // pre-approval, copilot's --allow-all-tools/--allow-all-paths), so a single
    // pane doesn't start in the CLI's interactive prompt-on-everything mode. The
    // flags come from the backend (`agent_autopilot_flags`) — the same source
    // the launch path uses, so the two can't drift. Default ON.
    this.autopilotInput = document.createElement("input");
    this.autopilotInput.type = "checkbox";
    this.autopilotInput.className = "dlg-check";
    const autopilotLabel = document.createElement("label");
    autopilotLabel.className = "dlg-toggle";
    const autopilotText = document.createElement("span");
    autopilotText.textContent = "Autopilot — pre-approve all tools (allow all)";
    autopilotLabel.append(this.autopilotInput, autopilotText);
    this.autopilotField = document.createElement("div");
    this.autopilotField.className = "dlg-field";
    this.autopilotField.appendChild(autopilotLabel);
    // #3919: a Solo pane's model and thinking level; "CLI default" adds no flag.
    this.soloModel = new ModelPicker({ detailFor: (id) => this.catalog.detail(this.currentProgram() ?? "", id) });
    this.soloEffort = select([["", "CLI default"]]);
    this.soloKnobsField = document.createElement("div");
    this.soloKnobsField.className = "dlg-field";
    this.soloKnobsField.hidden = true;
    const soloModelLabel = document.createElement("span");
    soloModelLabel.textContent = "Model";
    const soloEffortLabel = document.createElement("span");
    soloEffortLabel.textContent = "Thinking level";
    this.soloKnobsField.append(soloModelLabel, this.soloModel.root, soloEffortLabel, this.soloEffort);

    // Channel tools toggle (#271 W3 addendum, part A2 / PR #289 review round
    // 2, N1): whether a claude/copilot agent pane eagerly mints a
    // channel-scoped MCP token at launch. Default OFF (`getChannelTools`),
    // shown only for claude/copilot — every other CLI has no spawn-flag
    // config seam and stays lazy (adopt-on-connect) regardless of this
    // toggle, so showing it there would promise something loomux can't do.
    this.channelToolsInput = document.createElement("input");
    this.channelToolsInput.type = "checkbox";
    this.channelToolsInput.className = "dlg-check";
    const channelToolsLabel = document.createElement("label");
    channelToolsLabel.className = "dlg-toggle";
    const channelToolsText = document.createElement("span");
    channelToolsText.textContent = "Orrerix tools — task board, decision inbox, to-do and channels for this agent";
    channelToolsLabel.append(this.channelToolsInput, channelToolsText);
    this.channelToolsField = document.createElement("div");
    this.channelToolsField.className = "dlg-field";
    this.channelToolsField.appendChild(channelToolsLabel);

    this.errorEl = document.createElement("div");
    this.errorEl.className = "dlg-error";

    this.submitBtn = document.createElement("button");
    this.submitBtn.className = "dlg-btn primary";
    this.submitBtn.type = "button";
    this.submitBtn.textContent = "Create";
    this.submitBtn.addEventListener("click", () => void this.submit());
    const actions = document.createElement("div");
    actions.className = "dlg-actions";
    actions.append(this.submitBtn);

    this.runOn = new RunOnSection(
      () => ({ kind: this.kind, custom: this.agentSel.value === "custom" }),
      () => this.applyKind()
    );
    dlg.append(
      head,
      field("Kind", this.kindSel),
      this.agentField,
      this.runOn.el,
      this.customField,
      this.countField,
      this.shellField,
      this.sshField,
      this.repoField,
      this.worktreeField,
      this.autopilotField,
      this.soloKnobsField,
      this.channelToolsField,
      this.nameField,
      this.errorEl,
      actions
    );
    this.el.appendChild(dlg);

    // Enter submits from any field (number spinners included). No Escape/cancel:
    // the welcome IS the pane's content, closed by closing the pane itself.
    this.el.addEventListener("keydown", (e) => {
      if (e.key === "Enter") {
        e.preventDefault();
        void this.submit();
      }
    });

    // Seed defaults (was the modal's reset()): the form is created fresh per
    // welcome pane, so this runs once at construction.
    this.agentSel.value = getDefaultAgent().id;
    this.customInput.value = getCustomCommand();
    const recent = getRecentRepos();
    // The picker decides its own branch: a pre-filled value that IS a recent
    // marks that option, one that is not (the split-from pane's cwd, #214)
    // opens the custom branch carrying it — the datalist could do neither,
    // which was the defect (#2010). The pane routes its initial (and
    // keyboard-nav) focus to the marker the seed stamps (Pane.focus, rev-74
    // LOW-4/LOW-6) rather than the Kind select, so a welcome pane is ready
    // for a path the moment it opens; the marker follows the VISIBLE half of
    // the picker, since focus() on a hidden element lands nowhere.
    seedPicker(this.repoPicker, recent, defaultFolder?.trim() || recent[0] || "");
    this.autopilotInput.checked = getAutopilot();
    this.channelToolsInput.checked = getChannelTools();
    this.applyKind();
  }

  private get kind(): PaneKind {
    return this.kindSel.value as PaneKind;
  }

  /** Show/hide fields for the selected kind. */
  private applyKind(): void {
    const k = this.kind;
    const agent = k === "agent";
    const term = k === "terminal";
    const ssh = k === "ssh";
    const content = isContentKind(k);
    // A content pane picks no CLI and spawns nothing: its ONLY input is the folder /
    // repo (plus a name), so every other field is out (#214, #217).
    // An SSH pane (#887 S3) picks no LOCAL anything: its CLI, its folder and its
    // shell are all on the far side of the connection, so the local Agent /
    // Shell / Repository controls are out and its own section carries the
    // remote equivalents.
    this.agentField.hidden = term || content || ssh;
    this.customField.hidden = !agent || this.agentSel.value !== "custom";
    this.countField.hidden = !agent;
    this.shellField.hidden = !term;
    this.sshField.hidden = !ssh;
    this.repoField.hidden = ssh;
    this.worktreeField.hidden = !agent; // workers get worktrees on demand
    this.autopilotField.hidden = !agent;
    if (ssh) {
      // Both are cheap, memoized and idempotent, and both have to have happened
      // before the human can submit — so they start the moment the kind is
      // picked rather than at submit, where their latency would be a stall.
      void this.loadSshProfilesOnce();
      void this.resolveSshProgram();
      // Both ssh-section visibility rules run here, on ONE schedule. Driving
      // the warning from the kind switch and the passphrase row only from the
      // identity listener + `applySshProfile` is the asymmetry CLAUDE.md names:
      // `applySshProfile` runs from the picker's `change` and from the profile
      // read's `if (store.profiles.length)` arm, so a human with NO saved
      // connections — the first-run case — reached the form with the row
      // painted and Identity file empty, where a typed passphrase is a silent
      // no-op (#2397 review W1).
      this.updateSshPassphraseField();
      this.updateSshWarning();
    }
    // Same control, honest caption per kind: a folder to browse or edit, a repository
    // to view — not "a repository to work in".
    this.repoLabel.textContent =
      k === "files" || k === "editor" ? "Folder" : k === "todo" ? "Project" : "Repository";
    this.repoPicker.input.placeholder =
      k === "files"
        ? "Folder to browse — required"
        : k === "editor"
          ? "Folder to edit — required"
          : k === "git"
            ? "Repository — required"
            : k === "todo"
              ? "Project for a per-project list — empty for the global list"
              : "Repository or folder — empty for home";
    this.updateAgentWarning();
    this.applyAutopilot();
    this.applyChannelTools();
    this.applyRunOn();
    this.updateName();
    this.paintPreview();
  }

  /** Run on (#3951): after every rule above has run, a picked machine takes the
   *  local-only controls away (`runOnFormState`). Leaving "This PC" re-runs
   *  `applyKind`, so those rules decide again and nothing is restored by hand. */
  private applyRunOn(): void {
    this.runOn.sync();
    const state = runOnFormState(this.runOn.machineId !== null);
    if (state.forceCount !== null) this.countInput.value = String(state.forceCount);
    const controls: Record<RunOnLocalControl, HTMLElement> = {
      count: this.countField,
      repo: this.repoField,
      worktree: this.worktreeField,
      channelTools: this.channelToolsField,
    };
    for (const name of state.hide) controls[name].hidden = true;
  }

  /** Repaint the card-header CLI preview (#1020 item 4).
   *
   *  Every decision is `setupPreviewMark`'s (which state names a CLI, and which program
   *  it names); this is the DOM half and nothing else. The accessible name is the mark's
   *  own `label`, set as TEXT on the wrapper — never interpolated into the markup, which
   *  is the one rule `agenticons` §Safety asks every consumer to keep (`src/pane.ts`'s
   *  `refreshAgentMark` is the same eight lines, deliberately). */
  private paintPreview(): void {
    const view = setupPreviewMark(
      {
        kind: this.kind,
        agentId: this.agentSel.value,
        customCommand: this.customInput.value,
        sshCli: this.sshCliSel.value,
      },
      ICON_SETUP_PREVIEW_PX
    );
    this.previewEl.hidden = !view;
    this.previewEl.innerHTML = view?.svg ?? "";
    if (view) {
      this.previewEl.title = view.label;
      this.previewEl.setAttribute("role", "img");
      this.previewEl.setAttribute("aria-label", view.label);
    } else {
      this.previewEl.removeAttribute("title");
      this.previewEl.removeAttribute("role");
      this.previewEl.removeAttribute("aria-label");
    }
  }

  /** Show the channel-tools toggle only where it applies — agent kind, and one
   *  of the CLIs whose MCP config can be delivered as flags appended to the
   *  command line this launcher builds; every other CLI stays lazy regardless of
   *  this toggle, so offering it there would promise a capability loomux can't
   *  deliver. Purely synchronous, unlike `applyAutopilot` — no backend lookup
   *  needed.
   *
   *  NOT the same list as `WORKFLOW_CLIS`/`SUPPORTED_CLIS`, since #267: gemini
   *  is group-spawnable but its MCP server reaches it through a settings file
   *  named by an environment variable, which only a pane loomux spawns itself
   *  can be given. That is the backend's `CliCaps.mcp_argv_seam`, and a solo
   *  gemini pane is delivery-only for exactly this reason.
   *
   *  It is no longer narrower than `mcp_argv_seam` either. #2126 P1 set pi's row
   *  `true` and noted here that widening this gate was P2's; P2 is this, so that
   *  note is gone rather than kept beside the code that retired it.
   *
   *  The set is `SOLO_MCP_CLIS`, read from panerestore.ts, rather than spelled
   *  out here — this gate and the mint below used to carry two hand-typed copies
   *  of it, and a third answer lived in `stripSoloMcpFlags`. One rule, one
   *  list. */
  private applyChannelTools(): void {
    this.channelToolsField.hidden = this.kind !== "agent" || !isSoloMcpCli(this.agentSel.value);
  }

  /** Show the autopilot toggle only where it applies — agent kind, a non-custom
   *  agent whose CLI actually has unattended flags. Custom commands the user fully owns (appending flags
   *  could collide with ones they typed). */
  private applyAutopilot(): void {
    this.applySoloKnobs();
    const applies = this.kind === "agent" && this.agentSel.value !== "custom";
    if (!applies) {
      this.autopilotField.hidden = true;
      return;
    }
    const program = this.currentProgram();
    if (!program) {
      this.autopilotField.hidden = true;
      return;
    }
    void this.autopilotFlagsFor(program).then((flags) => {
      // Bail if the selection moved while the (memoized) lookup resolved.
      if (this.kind !== "agent" || this.agentSel.value === "custom") return;
      if (this.currentProgram() !== program) return;
      this.autopilotField.hidden = !flags;
    });
  }

  /** #3919: show the Solo model and thinking knobs where `soloKnobsOffered` says so. */
  private applySoloKnobs(): void {
    const program = this.kind === "agent" && this.agentSel.value !== "custom" ? this.currentProgram() : null;
    this.soloKnobsField.hidden = true;
    if (!program) return;
    const current = (): boolean => this.kind === "agent" && this.currentProgram() === program;
    void agentCliKnobs(program)
      .then((k) => k?.effort.values ?? [])
      .then((levels) => {
        if (!current()) return;
        const offered = soloKnobsOffered(program, levels);
        this.soloKnobsField.hidden = !offered;
        if (!offered) return;
        this.soloEffort.replaceChildren(...["", ...levels].map((v) => new Option(v === "" ? "CLI default" : v, v)));
        this.setSoloModelOptions(program);
        // The probe may land later: repaint the model menu, not the thinking levels.
        void this.probe(program).then(() => {
          if (current()) this.setSoloModelOptions(program);
        });
      });
  }

  /** #3919: the Solo model menu, with a blank "CLI default" row in front. */
  private setSoloModelOptions(program: string): void {
    this.soloModel.setOptions(blockModelOptions(this.catalog.models(program)), "", program);
  }

  /** The unattended launch flags for a program, memoized. Empty when the CLI has
   *  no autopilot surface (backend returns ""), or on any lookup error. */
  private autopilotFlagsFor(program: string): Promise<string> {
    let p = this.autopilotFlags.get(program);
    if (!p) {
      p = invoke<string>("agent_autopilot_flags", { program }).catch((): string => "");
      this.autopilotFlags.set(program, p);
    }
    return p;
  }

  /** Probe an agent program (availability + models), memoized by the catalog. */
  private probe(program: string): Promise<CliProbe> {
    return this.catalog.probe(program);
  }

  /** The program a given launch would execute (first token of the command), or
   *  null for a terminal / content / SSH pane (no LOCAL CLI to probe — a terminal
   *  and a content pane run none, and an SSH pane's CLI runs on the far host,
   *  where this machine's PATH says nothing about it; its own probe is for the
   *  ssh client, `resolveSshProgram`). */
  private currentProgram(): string | null {
    if (this.kind === "terminal" || this.kind === "ssh" || isContentKind(this.kind)) return null;
    const agent = AGENTS.find((a) => a.id === this.agentSel.value) ?? AGENTS[0];
    const command = agent.id === "custom" ? this.customInput.value.trim() : agent.command;
    return command.split(/\s+/)[0]?.toLowerCase() || null;
  }

  /** Inline warning when a selected agent's CLI isn't on PATH. Terminals have
   *  no CLI, so the warning is cleared. */
  private updateAgentWarning(): void {
    // The SSH kind sits with terminal/content here: its warnings are its own
    // section's (`updateSshWarning`), and probing this machine's PATH for a CLI
    // that will run on another machine would report a fact about the wrong host.
    if (this.kind === "terminal" || this.kind === "ssh" || isContentKind(this.kind)) {
      this.agentWarn.classList.remove("visible"); // no CLI involved — nothing to warn about
      return;
    }
    const program = this.currentProgram();
    // A remote agent runs on another machine, so this PC's PATH says nothing about it.
    if (!program || this.runOn.machineId) {
      this.agentWarn.classList.remove("visible");
      return;
    }
    void this.probe(program).then((p) => {
      if (this.currentProgram() !== program) return; // selection moved on
      if (p.available) {
        this.agentWarn.classList.remove("visible");
      } else {
        this.agentWarn.textContent = `⚠ ${p.error ?? `'${program}' was not found on PATH`}`;
        this.agentWarn.classList.add("visible");
      }
    });
  }

  /** Auto-fill the pane name until hand-edited: `agent · where` for an agent,
   *  `shell · where` for a terminal, the folder/repo's own name for a content pane. */
  private updateName(): void {
    if (this.nameDirty) return;
    const where =
      this.runOn.picked()?.name ?? (this.worktreeInput.value.trim() || basename(this.repoPicker.value.trim()) || "home");
    if (this.kind === "ssh") {
      // The connection's own name is the useful title (it is what the human
      // chose to call that host); the destination is the honest fallback while
      // they are still filling in a new one.
      this.nameInput.value = this.sshNameInput.value.trim() || this.sshDestInput.value.trim() || "ssh";
      return;
    }
    if (isContentKind(this.kind)) {
      // The root's short name IS the useful title here — a "files · " prefix would
      // just eat width in the header for something the pane's content already says.
      // (Falls back to the kind's own name for an empty path, which validation is
      // about to bounce anyway.)
      this.nameInput.value = basename(this.repoPicker.value.trim()) || this.kind;
      return;
    }
    if (this.kind === "terminal") {
      const shell = shellKindOptions(this.shellAvail).find((s) => s.key === this.shellSel.value);
      this.nameInput.value = `${(shell?.label ?? "shell").toLowerCase()} · ${where}`;
      return;
    }
    const agent = AGENTS.find((a) => a.id === this.agentSel.value) ?? AGENTS[0];
    this.nameInput.value = `${agent.label.toLowerCase()} · ${where}`;
  }

  /** Reflect the discovered shell availability onto the picker: disable a kind
   *  that isn't installed, surface the reason on its option, and fall the
   *  selection back to PowerShell if the current kind just became unavailable
   *  (#194 P2). */
  private applyShellAvailability(): void {
    const opts = shellKindOptions(this.shellAvail);
    for (const optEl of Array.from(this.shellSel.options)) {
      const o = opts.find((x) => x.key === optEl.value);
      if (!o) continue;
      optEl.disabled = !o.enabled;
      optEl.textContent = o.enabled ? o.label : `${o.label} — not installed`;
      optEl.title = o.reason;
    }
    const current = this.shellSel.value as ShellKind;
    const resolved = resolveShellKind(current, this.shellAvail);
    if (resolved !== current) {
      this.shellSel.value = resolved;
      this.updateName();
    }
  }

  /** Discover Git Bash backend-side and update the picker. Failures leave it
   *  unavailable (disabled with a reason) rather than crashing the form. */
  private async probeGitBash(): Promise<void> {
    let path: string | null = null;
    try {
      path = await discoverGitBash();
    } catch {
      path = null;
    }
    this.shellAvail = { gitBashPath: path };
    this.applyShellAvailability();
  }

  // ---------- SSH connections (#887 S3) ----------

  /** Load the saved connections once per form, and paint the picker. A first run
   *  (or a file `uistate.rs` quarantined) is an empty picker; a read that FAILED
   *  is an empty picker too, because a connection list we couldn't read is a form
   *  with no saved entries, never a form that won't open.
   *
   *  The two are not the same to the STORE, and that is the whole of #1332: this
   *  is a display load, it never decides what gets written, and the memo is
   *  released on a failure so re-picking SSH retries rather than leaving the
   *  human staring at a list that this form has given up on. */
  private loadSshProfilesOnce(): Promise<void> {
    this.sshLoad ??= this.sshProfiles
      .read()
      .then((store) => {
        if (!store) {
          this.sshLoad = null;
          return;
        }
        this.sshKnown = store.profiles;
        this.paintSshProfiles();
        // Seed the fields from the first saved connection — the overwhelmingly
        // common case is reconnecting to a host you already use, and a form that
        // opens on "New connection…" with a list of saved ones behind it makes
        // the human pick twice.
        if (store.profiles.length) {
          this.sshProfileSel.value = store.profiles[0].id;
          this.applySshProfile();
        }
      });
    return this.sshLoad;
  }
  private sshLoad: Promise<void> | null = null;

  /** After the Remote machines dialog closes (#3950): re-read the machines. The
   *  fields ARE the profile, so a picked machine shows its new values (or clears
   *  if deleted); a "new" connection being typed is left alone. An unreadable file
   *  leaves the picker as it was. */
  private async reloadSshMachines(): Promise<void> {
    const store = await this.sshProfiles.read();
    if (!store) return;
    const wasNew = this.sshProfileSel.value === SSH_NEW;
    this.sshKnown = store.profiles;
    this.paintSshProfiles();
    if (!wasNew) this.applySshProfile();
  }

  /** Rebuild the picker: every saved connection, then the "new" entry. */
  private paintSshProfiles(): void {
    const current = this.sshProfileSel.value;
    this.sshProfileSel.replaceChildren(
      ...this.sshKnown.map((p) => {
        const o = document.createElement("option");
        o.value = p.id;
        o.textContent = `${p.name} — ${p.destination}`;
        return o;
      })
    );
    const fresh = document.createElement("option");
    fresh.value = SSH_NEW;
    fresh.textContent = "New connection…";
    this.sshProfileSel.appendChild(fresh);
    this.sshProfileSel.value = this.sshKnown.some((p) => p.id === current) ? current : SSH_NEW;
  }

  /** Fill the editor fields from the picked connection — or clear them for a new
   *  one. The fields ARE the profile, so this is the whole of "selecting" it. */
  private applySshProfile(): void {
    const picked = this.sshKnown.find((p) => p.id === this.sshProfileSel.value) ?? null;
    // A fresh id per switch INTO "new", not per submit: a validation bounce and
    // the retry that follows it must save one connection, not two.
    if (!picked) this.sshNewId = crypto.randomUUID();
    this.sshNameInput.value = picked?.name ?? "";
    this.sshDestInput.value = picked?.destination ?? "";
    this.sshPortInput.value = picked?.port !== undefined && picked?.port !== null ? String(picked.port) : "";
    this.sshIdentityInput.value = picked?.identityFile ?? "";
    this.sshJumpInput.value = picked?.proxyJump ?? "";
    // Nothing about a passphrase is persisted, so there is nothing to seed —
    // and carrying the one typed for the PREVIOUS connection across a switch
    // would send it to a different host's key. Clear it with the rest.
    this.sshPassphraseInput.value = "";
    this.sshRemoteShellSel.value = picked?.remoteShell ?? DEFAULT_REMOTE_SHELL;
    this.sshKeepaliveInput.value =
      picked?.keepaliveSeconds !== undefined && picked?.keepaliveSeconds !== null
        ? String(picked.keepaliveSeconds)
        : "";
    this.sshExtraInput.value = picked?.extraArgs.join(" ") ?? "";
    this.sshRemoteCwdInput.value = picked?.remoteCwd ?? "";
    this.setSshCli(picked?.defaultCli ?? null);
    this.updateSshPassphraseField();
    this.updateSshWarning();
    this.updateName();
    // `setSshCli` assigns the select's value, and an assignment fires no `change` — so the
    // preview has to be repainted here or picking a saved connection would leave the card
    // showing the previous one's CLI.
    this.paintPreview();
  }

  /** Select a remote CLI, keeping one this build doesn't know rather than
   *  silently retargeting the connection at whatever happens to be first in the
   *  list. A profile naming `aider` is a profile to warn about (S1's own
   *  contract) — so the value survives round-tripping through this form, and
   *  `updateSshWarning` says what it will and won't get. */
  private setSshCli(cli: string | null): void {
    const known = Array.from(this.sshCliSel.options).some((o) => o.value === (cli ?? ""));
    if (!known && cli) {
      const o = document.createElement("option");
      o.value = cli;
      o.textContent = `${cli} — not a CLI orrerix knows`;
      this.sshCliSel.appendChild(o);
    }
    this.sshCliSel.value = cli ?? "";
  }

  /** Show **Key passphrase** only while there is an identity file to load.
   *
   *  A passphrase with no key path names nothing — `sshPassphraseGate` skips it
   *  for exactly that reason — so offering the box would be offering a control
   *  that cannot act. Hiding it also CLEARS it: a value left behind in a hidden
   *  password box is a secret the human can no longer see they are carrying. */
  private updateSshPassphraseField(): void {
    const hasIdentity = this.sshIdentityInput.value.trim() !== "";
    this.sshPassphraseField.hidden = !hasIdentity;
    if (!hasIdentity) this.sshPassphraseInput.value = "";
  }

  /** The SSH section's inline warnings. No ssh client at all replaces the rest —
   *  it is the one that will refuse the launch, so it must not be one line among
   *  several. Otherwise every applicable advisory shows: an unrecognized remote
   *  CLI, and a remote folder that this launch cannot act on. Both are things the
   *  human can act on BEFORE submitting, which is the whole point of saying them
   *  here rather than discovering them afterwards. */
  private updateSshWarning(): void {
    if (this.kind !== "ssh") return;
    const advisories = (): string =>
      [
        sshRemoteCliWarning(
          this.sshCliSel.value || null,
          AGENTS.map((a) => a.id)
        ),
        sshRemoteCwdWarning(this.sshCliSel.value || null, this.sshRemoteCwdInput.value.trim() || null),
      ]
        .filter(Boolean)
        .join(" ");
    const show = (text: string): void => {
      this.sshWarn.textContent = text ? `⚠ ${text}` : "";
      this.sshWarn.classList.toggle("visible", !!text);
    };
    show(advisories());
    void this.resolveSshProgram().then((program) => {
      if (this.kind !== "ssh") return;
      show(program ? advisories() : SSH_NO_CLIENT);
    });
  }

  /** Resolve the local ssh client once per form (PATH, then the inbox OpenSSH
   *  install). A failed probe reads as "not found", which refuses the launch with
   *  a reason rather than spawning a pane that dies on its first line. */
  private resolveSshProgram(): Promise<string | null> {
    this.sshProgram ??= discoverSsh().catch(() => null);
    return this.sshProgram;
  }

  /** The connection the fields currently describe, or null when there isn't one
   *  yet (no name, or no destination — the two fields without which there is
   *  nothing to save and nothing to connect to).
   *
   *  Every value is passed through RAW, deliberately: `planPaneSetup` runs the
   *  profile store's own normalizer over it, so the guards that decide what
   *  reaches `sshprofiles.json` are the same ones that decide what reaches ssh —
   *  and a destination this form refused locally could never produce the
   *  specific refusal the human needs to read. */
  private currentSshProfile(): SshProfile | null {
    const name = this.sshNameInput.value.trim();
    const destination = this.sshDestInput.value.trim();
    if (!name || !destination) return null;
    const picked = this.sshKnown.find((p) => p.id === this.sshProfileSel.value);
    return {
      id: picked?.id ?? this.sshNewId ?? crypto.randomUUID(),
      name,
      destination,
      port: optionalNumber(this.sshPortInput),
      identityFile: this.sshIdentityInput.value.trim() || null,
      proxyJump: this.sshJumpInput.value.trim() || null,
      remoteCwd: this.sshRemoteCwdInput.value.trim() || null,
      defaultCli: this.sshCliSel.value || null,
      remoteShell: this.sshRemoteShellSel.value as RemoteShell,
      keepaliveSeconds: optionalNumber(this.sshKeepaliveInput),
      // Whitespace-split argv words, as the field's hint says. No quoting is
      // interpreted (a single flag value containing a space is not expressible
      // here) — these reach ssh as argv, never through a shell, so there is no
      // quoting layer to honour and inventing one would only create a second
      // syntax to get wrong.
      extraArgs: this.sshExtraInput.value.trim().split(/\s+/).filter(Boolean),
      ...sshPowerFields(picked), // the form has no power fields; a save must not drop them
    };
  }

  /** Save the launched connection back to `sshprofiles.json` — created or
   *  updated in place, so the picker offers it next time.
   *
   *  Best-effort by design (the same contract `saveUiTabs` has): a connection
   *  that started is worth more than the record of it, and failing the launch
   *  because the store couldn't be written would be trading the thing the human
   *  asked for against a convenience.
   *
   *  Best-effort is NOT best-guess, which is what #1332 was: the whole file is
   *  republished here, so `SshProfilesStore` awaits its own read before it will
   *  publish anything and declines outright when that read failed. This method
   *  can no longer reach the profile LIST, so it can no longer publish an empty
   *  one over the human's saved connections. */
  private async persistSshProfile(profile: SshProfile): Promise<void> {
    // This form's picker is a snapshot; the Remote machines dialog may have edited
    // or deleted the machine since (#3950). Save only what the human typed.
    const stored = (await this.sshProfiles.read())?.profiles ?? null;
    if (!shouldPersistProfile(profile, this.sshKnown.find((p) => p.id === profile.id), stored)) return;
    const merged = withPowerFrom(profile, stored?.find((p) => p.id === profile.id));
    const outcome = await this.sshProfiles.write(merged);
    if (outcome !== "saved") return;
    // Keep the display snapshot in step, so a form left open after a launch
    // offers the connection it just saved (#1358 N1);
    // the repaint is needed because the `sshLoad` memo has long since resolved.
    // Copied in, like the store does, so one side never holds the caller's object.
    const taken: SshProfile = cloneSshProfile(merged);
    const existing = this.sshKnown.some((p) => p.id === taken.id);
    this.sshKnown = existing
      ? this.sshKnown.map((p) => (p.id === taken.id ? taken : p))
      : [...this.sshKnown, taken];
    // Keeps whatever the human had selected: `paintSshProfiles` re-selects
    // `current` when it survives, and falls back to "New connection…" — which
    // is where a just-created connection leaves the picker anyway.
    this.paintSshProfiles();
  }

  private async pickRepo(): Promise<void> {
    const picked = await pickDirectory({
      title: "Choose repository or folder",
      defaultPath: this.repoPicker.value.trim() || undefined,
    });
    if (typeof picked === "string") {
      // #1042: a human chose this folder in a native dialog the backend never
      // sees. Declared here rather than only at submit — the pick IS the gesture: a
      // path the human then edits away simply leaves a declared root nothing
      // uses, which costs nothing locally (the webview may declare anything).
      await admitRoot(picked);
      // #2010: recorded like a launch, for the same reason — the pick IS the
      // gesture. A path browsed to once is exactly the one the next pane wants
      // offered without browsing again.
      this.repoPicker.value = picked;
      addRecentRepo(picked);
      this.updateName();
    }
  }

  /** Gather the current control values into the pure planner's input shape. */
  private collectInput(): PaneSetupInput {
    const agent = AGENTS.find((a) => a.id === this.agentSel.value) ?? AGENTS[0];
    return {
      kind: this.kind,
      agentId: agent.id,
      isCustom: agent.id === "custom",
      builtinCommand: agent.command,
      customCommand: this.customInput.value,
      count: intVal(this.countInput, 1),
      repo: this.repoPicker.value,
      worktree: this.worktreeInput.value,
      name: this.nameInput.value,
      autopilot: this.autopilotInput.checked,
      shellKind: this.shellSel.value as ShellKind,
      sshProfile: this.currentSshProfile(),
    };
  }

  /** What `launchSshPane` and `launchRemoteAgent` need from this form. */
  private sshHost(machineId?: string): RemoteAgentHost {
    return {
      setBusy: (busy, label) => this.setBusy(busy, label),
      refuse: (message, focus) => {
        this.showError(message);
        if (focus === "passphrase") this.sshPassphraseInput.focus();
        else if (focus === "folder") machineId ? this.runOn.focusFolder() : this.sshRemoteCwdInput.focus();
        this.setBusy(false);
        this.latch.release();
      },
      program: () => this.resolveSshProgram(),
      persist: (profile) => this.persistSshProfile(profile),
      takePassphrase: () => {
        const typed = this.sshPassphraseInput.value;
        this.sshPassphraseInput.value = "";
        return typed;
      },
      addIdentity: sshAddIdentity,
      // Read at launch, never from `sshKnown`: the dialog may have edited it since.
      readMachine: async () => {
        const store = await this.sshProfiles.read();
        return store && { machine: store.profiles.find((m) => m.id === machineId) ?? null };
      },
      autopilotArgv: (program) =>
        invoke<string[]>("agent_autopilot_flags", { program, argv: true }).catch(() => null),
      prepareMachine: (m) => prepareMachineForLaunch(m, { onProgress: (text) => this.setBusy(true, text) }),
    };
  }

  /** Run on (#3951): start the picked Agent on the picked machine. */
  private async submitRemoteAgent(machineId: string): Promise<void> {
    setAutopilot(this.autopilotInput.checked);
    const levels = [...this.soloEffort.options].map((o) => o.value);
    const result = await launchRemoteAgent(
      {
        program: this.currentProgram() ?? "",
        isCustom: false,
        folder: this.runOn.folder,
        name: this.nameInput.value,
        autopilot: this.autopilotInput.checked,
        knobs: { shown: !this.soloKnobsField.hidden, model: this.soloModel.value, effort: this.soloEffort.value, levels },
      },
      this.sshHost(machineId)
    );
    if (result) this.fire(result);
  }

  private async submit(): Promise<void> {
    // Re-entrancy guard FIRST — before any await — so a double-click / Enter
    // auto-repeat / impatient second click during the probe/launch gaps can't
    // run a second submit and duplicate the launch (rev-74 HIGH-1). A validation
    // error releases it (retry allowed); a fired result finishes it (one-shot).
    if (!this.latch.begin()) return;
    // Run on (#3951): an Agent pane on a machine is an SSH pane — it takes none of
    // the local agent path below (worktrees, MCP config, PATH probe, posture record).
    if (this.runOn.machineId) return void (await this.submitRemoteAgent(this.runOn.machineId));
    // Static validation + shaping (pure, tested).
    const res = planPaneSetup(this.collectInput());
    if (!res.ok) {
      this.showError(res.error);
      if (res.focus === "repo") this.repoPicker.focus();
      else if (res.focus === "custom") this.customInput.focus();
      else if (res.focus === "count") this.countInput.focus();
      else if (res.focus === "ssh") this.sshDestInput.focus();
      this.latch.release();
      return;
    }
    const plan = res.plan;

    if (plan.kind === "ssh") {
      // #887 S3: the steps and their order are `launchSshPane`'s.
      const result = await launchSshPane(plan, this.sshHost());
      if (result) this.fire(result);
      return;
    }

    if (plan.kind === "terminal") {
      // Resolve against discovered availability: an unavailable kind (a stale Git
      // Bash selection, or a non-UI caller) falls back to PowerShell so the pane
      // name can't misdescribe what spawned — mirrors the backend fallback.
      const shellKind = resolveShellKind(plan.shellKind, this.shellAvail);
      // #1042: the human typed or picked this cwd, so declare it — the pane's
      // folder chip and git watch will name it back to the backend the moment
      // the shell reports it, and an OSC-7 report is resolve-only, never an
      // admit. Declaring the SPAWN cwd here is what keeps that pane's whole
      // normal life (this directory and everything it `cd`s into below it)
      // resolvable without the byte stream ever declaring anything.
      if (plan.cwd) await admitRoot(plan.cwd);
      if (plan.cwd) addRecentRepo(plan.cwd);
      this.setBusy(true, "Starting…");
      this.fire({ kind: "terminal", name: plan.name, cwd: plan.cwd ?? undefined, shellKind });
      return;
    }

    if (plan.kind === "todo") {
      // #3263 S4. NOT probed, unlike its four content siblings: this pane opens
      // on a LIST the backend holds, not on a directory, so a root that is
      // blank or has since vanished costs the WORKSPACE half of the scope
      // switch and nothing else — the global list is still there. Refusing to
      // open over a missing folder would throw away a working pane.
      //
      // The root is still DECLARED when there is one (#1042): the human picked
      // it, and the pane's folder chip and the backend's own workspace lookup
      // both want it resolvable.
      if (plan.root) {
        await admitRoot(plan.root);
        addRecentRepo(plan.root);
      }
      this.setBusy(true, "Opening…");
      this.fire({ kind: "todo", name: plan.name, root: plan.root });
      return;
    }

    if (plan.kind === "files" || plan.kind === "editor") {
      // The root must really be there. A terminal or agent in a bad cwd at least
      // fails loudly in its own output; a content pane would just render an empty
      // tree with no explanation — so probe first and bounce the user back to the
      // field with an inline error, exactly like a missing CLI (#214).
      this.setBusy(true, "Opening…");
      // #1042: declare before probing — `ftRootIsDir` is an `ft_list_dir` call,
      // which slice C root-scopes, so an undeclared root would read back here as
      // "folder not found".
      await admitRoot(plan.root);
      if (!(await ftRootIsDir(plan.root))) {
        this.showError(`Folder not found (or not a directory): ${plan.root}`);
        this.repoPicker.focus();
        this.setBusy(false);
        this.latch.release();
        return;
      }
      addRecentRepo(plan.root);
      this.fire({ kind: plan.kind, name: plan.name, root: plan.root });
      return;
    }

    if (plan.kind === "git") {
      // A git pane over a folder that isn't a repo is a pane that can only say "not a
      // git repository" — so ask git, here, while the human is still in the field that
      // caused it (#217). `gitRepoRoot` accepts any directory INSIDE a work tree, which
      // is the honest bar: the view resolves the top level itself, and picking a
      // subfolder of your repo should just work.
      this.setBusy(true, "Opening…");
      // #1042: declare before asking git — slice C root-scopes `git_repo_root`'s
      // `cwd` like every other root argument. What is declared is `plan.root`,
      // the path the human typed, and NOT the `top` resolved below: `top` may be
      // an ANCESTOR of it (a subfolder of a repo resolves to the repo), and an
      // ancestor grants strictly more than the human named. The pane is fired
      // with `plan.root` anyway (see the comment below), so nothing needs it.
      await admitRoot(plan.root);
      let top: string | null;
      try {
        top = await gitRepoRoot(plan.root);
      } catch (err) {
        // git missing from PATH, or an unreadable path — say which, don't guess.
        this.showError(
          String(err) === "git-not-found" ? "git was not found on PATH." : `git error: ${String(err)}`
        );
        this.repoPicker.focus();
        this.setBusy(false);
        this.latch.release();
        return;
      }
      if (!top) {
        this.showError(`Not a git repository: ${plan.root}`);
        this.repoPicker.focus();
        this.setBusy(false);
        this.latch.release();
        return;
      }
      addRecentRepo(plan.root);
      // Hand over what the human typed, not the resolved top level: a repo path is the
      // pane's identity and the view re-resolves it anyway — and inside a linked
      // worktree, `--show-toplevel` is that worktree, which is exactly the pane the
      // human asked for.
      this.fire({ kind: "git", name: plan.name, root: plan.root });
      return;
    }

    // Fail fast (and legibly) when a selected CLI isn't installed — otherwise the
    // pane just flashes the shell's error and dies (checked below).

    // agent kind
    this.setBusy(true, "Starting…");
    const program = plan.command.split(/\s+/)[0]?.toLowerCase();
    if (program) {
      const p = await this.probe(program);
      if (!p.available) {
        this.showError(p.error ?? `'${program}' was not found on PATH.`);
        this.setBusy(false);
        this.latch.release();
        return;
      }
    }

    // Autopilot (#101): append the CLI's unattended flags so every launched pane
    // (single, or each of the N) skips the interactive permission prompts.
    // Persisted regardless of whether it applied this time. Skipped for custom
    // commands (the user owns those) and CLIs with no unattended surface (backend
    // returns ""). OFF → command is untouched.
    setAutopilot(plan.autopilot);
    // #3919: Solo model and thinking flags go before the autopilot flags.
    const knobFlags = this.soloKnobsField.hidden || plan.isCustom ? "" : soloKnobFlags(program ?? "", this.soloModel.value, this.soloEffort.value, [...this.soloEffort.options].map((o) => o.value));
    if (knobFlags === null) {
      this.showError("This model or thinking level is not one the CLI accepts.");
      this.setBusy(false);
      this.latch.release();
      return;
    }
    let command = `${plan.command}${knobFlags}`;
    if (!plan.isCustom && plan.autopilot && program) {
      const flags = await this.autopilotFlagsFor(program);
      if (flags) command = `${command} ${flags}`;
    }

    // Channel tools (#271 W3 addendum, part A2 / PR #289 review round 2, N1):
    // persisted the same way autopilot is, regardless of whether this launch
    // is even a claude/copilot one — the checkbox's value is the human's
    // standing preference for the NEXT time it applies.
    const channelToolsEnabled = this.channelToolsInput.checked;
    setChannelTools(channelToolsEnabled);

    this.setBusy(true, "Creating worktree…");
    this.hideError();
    try {
      // #1042: declare the repo the human typed/picked, once, before anything
      // reads under it — `gitWorktreeAdd` below takes it as a root argument, and
      // slice C root-scopes that. The worktrees it CUTS need no declaration
      // here: they are siblings of the repo (`<repo>-worktrees/<name>`), and the
      // backend declares each one as it creates it, which is the only place that
      // knows the path it produced.
      if (plan.repo) await admitRoot(plan.repo);
      const paneCount = plan.count;
      const specs: AgentLaunchSpec[] = [];
      for (let i = 1; i <= paneCount; i++) {
        let cwd = plan.repo || undefined;
        if (plan.worktree) {
          // Fan out to isolated worktrees: fix-auth → fix-auth-1 … fix-auth-N.
          // Each NEW name is cut from the repo's default branch, fetched fresh
          // from origin (#204) — the same trap for a human launcher parked on a feature branch. A name
          // that already exists is taken rather than cut: a local branch as it
          // stands, and one that exists only on origin (a pushed, never-deleted
          // branch from an earlier launch) checked out tracking it (#3405). If
          // that branch does not contain the default branch, `gitWorktreeAdd`
          // throws naming the branch (#227) — and since this loop sits inside
          // the one `try` below and `fire` runs only after it, the WHOLE launch
          // fails: no pane opens, and the worktrees already cut for earlier
          // panes of this fan-out stay on disk (a re-submit then stops at the
          // first of them with "worktree path already exists"). The way out is
          // another base name, or deleting the old branch. Cost: one
          // `git fetch --prune origin` per pane, serialized here behind the
          // "Creating worktree…" state (N launches → N fetches). Acceptable for
          // the small fan-out counts this dialog produces; revisit with a
          // resolve-default-once step if it ever grows.
          cwd = await gitWorktreeAdd(plan.repo, worktreeNameFor(plan.worktree, i, paneCount));
        }
        // Session-capable CLIs (Claude) get a pre-assigned session id (#194 P4)
        // so a restored pane can `--resume` the EXACT prior session — the tracked
        // P3 deferral ("the launcher knows the session id"). Minted per agent so a
        // fan-out's panes don't collide on one id. Skipped for custom commands
        // (the user owns those) and best-effort CLIs (no clean resumable id).
        // crypto.randomUUID is the webview's Web Crypto, NOT a getrandom crate —
        // constraint 2 governs src-tauri Rust only, not the frontend.
        let cmd = command;
        let sessionId: string | undefined;
        // #2126 P2: pi joins claude here because it has the same flag —
        // `--session-id <id>` opens the named session or creates it with that
        // id, so an id minted before the pane boots is the pane's identity from
        // its first turn, with no store watcher and no baseline to contest.
        // (The backend says the same thing once through `CliCaps`; this is the
        // launcher's own copy of that fact, and the two are pinned against each
        // other by the spawn-path tests.)
        if (!plan.isCustom && (program === "claude" || program === "pi")) {
          sessionId = crypto.randomUUID();
          cmd = `${command} --session-id ${sessionId}`;
        }
        const name = paneCount > 1 ? `${plan.baseName} ${i}` : plan.baseName;
        // #271 W3 addendum, part A2: mint a channel-scoped identity BEFORE this
        // pane boots — only for claude/copilot (the CLIs with an MCP config
        // seam), only for agent panes (this loop never runs for terminal/
        // content submissions), and only when the human hasn't turned the
        // channel-tools toggle off (PR #289 review round 2, N1 — eager minting
        // for every claude/copilot launch is a broader live-token surface than
        // "channels" needs; the toggle lets it be opted out of, default ON to
        // match the addendum's stated "full membership at spawn" contract).
        // Every other CLI stays lazy regardless: it gets no identity here and
        // is adopted as a delivery-only member only if/when the human actually
        // connects it (`orch_solo_adopt`), so a gemini/custom launch mints
        // nothing nobody asked for. (codex used to be the example here and is
        // no longer one: #2515 C2 put it in `SOLO_MCP_CLIS`, because its MCP
        // seam IS a command-line flag — the `-p <profile>` naming a profile
        // file loomux wrote. It still mints no SESSION id above, which is a
        // different question: codex has no public pre-mint flag, so its
        // identity is learned from its store rather than assigned.)
        // Best-effort: a failed mint must
        // never block the launch — which is also what makes widening
        // `SOLO_MCP_CLIS` ahead of a backend row SAFE: `solo_prepare` derives
        // its answer from `CliCaps::mcp_argv_seam` and returns a delivery-only
        // agent with an empty `mcp_args` for a CLI whose row does not say
        // otherwise, so the pane simply boots lazy.
        let channelAgent: { agentId: string; canSend: boolean; group: string } | undefined;
        if (!plan.isCustom && channelToolsEnabled && isSoloMcpCli(program)) {
          try {
            const prepared = await soloPrepare(program, cwd ?? "", name);
            if (prepared.mcp_args) cmd = `${cmd} ${prepared.mcp_args}`;
            channelAgent = { agentId: prepared.agent_id, canSend: !prepared.delivery_only, group: prepared.group };
          } catch {
            /* best-effort — falls back to lazy adopt-on-connect */
          }
        }
        specs.push({
          name,
          cwd,
          command: cmd,
          sessionId,
          channelAgent,
          // #364: independent of channelAgent/channelToolsEnabled above — the
          // dialog must be answered whenever --autopilot is actually on the
          // command line, regardless of whether channel tools are enabled.
          watchCopilotAutopilot: !plan.isCustom && plan.autopilot && program === "copilot",
          // #456: same gate as watchCopilotAutopilot, minus requiring the
          // toggle to be ON — recording the OFF state matters too (see the
          // field's own doc comment).
          copilotAutopilotPosture: !plan.isCustom && program === "copilot" ? plan.autopilot : undefined,
          // #457: claude's counterpart — same gate, keyed by the `sessionId`
          // minted just above instead of `cwd`.
          claudeAutopilotPosture: !plan.isCustom && program === "claude" ? plan.autopilot : undefined,
        });
      }
      setDefaultAgent(plan.isCustom ? "custom" : this.agentSel.value);
      if (plan.isCustom) setCustomCommand(command);
      if (plan.repo) addRecentRepo(plan.repo);
      this.fire({ kind: "panes", specs });
    } catch (err) {
      this.showError(String(err));
      this.setBusy(false);
      this.latch.release();
    }
  }

  /** Deliver the one submit result and permanently close the latch, so no late
   *  re-entry into `submit()` can fire a second time (rev-74 HIGH-1). `onSubmit`
   *  is also nulled as belt-and-suspenders. */
  private fire(result: WelcomeResult): void {
    const cb = this.onSubmit;
    this.onSubmit = null;
    this.latch.finish();
    cb?.(result);
  }

  private setBusy(busy: boolean, label?: string): void {
    this.submitBtn.disabled = busy;
    this.submitBtn.textContent = busy ? label ?? "Working…" : "Create";
  }

  private showError(msg: string): void {
    this.errorEl.textContent = msg;
    this.errorEl.classList.add("visible");
  }

  private hideError(): void {
    this.errorEl.classList.remove("visible");
  }
}
