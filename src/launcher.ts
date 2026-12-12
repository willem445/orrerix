// The in-pane welcome / pane-setup surface (#194). Shown on a fresh start, a new
// tab, and a pane split: the user picks what the pane becomes —
//   Agent        — one or N coding-agent CLI panes (a worktree name fans out to
//                  name-1 … name-N so every agent gets an isolated worktree)
//   Orchestrator — an orchestrator pane + N idle workers with guardrails
//                  (max live agents, pinned models, permission mode)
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
//   Workflow     — a PTY-less pane over the repo's workflow file (#222): the
//                  agent blocks a run may use, the advisory path between them, and the
//                  enforced merge gate. Rooted at the repo; the file need not exist yet.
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
import type { OrchestratorConfig, WorkflowPreview } from "./orchestration";
import { workflowList, workflowPreview } from "./orchestration";
import {
  MAX_AGENTS_CEILING,
  ORCH_ROLES,
  capacityRaiseTarget,
  capacityWarning,
  describeBlock,
  orchestratorCliOf,
  resolveRoster,
  resolveWorkflowPicker,
  workflowNoticeLines,
  type OrchRole,
  type ResolvedRoster,
  type RolePick,
  type WorkflowListing,
  type WorkflowPicker,
} from "./roster";
import { DEFAULT_WORKFLOW_NAME } from "./workflowmodel";
import type { PaneKind, PaneSetupInput, ShellKind, ShellKindAvailability } from "./panesetup";
import {
  planPaneSetup,
  worktreeNameFor,
  SubmitLatch,
  shellKindOptions,
  resolveShellKind,
  isContentKind,
  sshLaunchArgv,
  sshMintsSessionId,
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
  type RemoteShell,
  type SshProfile,
} from "./sshprofile";
import { sshAddRefusal, sshPassphraseGate } from "./sshagent";
import { sshProfilesStore } from "./sshstore";
import { manageMachinesButton } from "./machinesdialog";
import {
  agentCliKnobs,
  discoverGitBash,
  discoverSsh,
  sshAddIdentity,
  loadQuickPresets,
  saveQuickPresets,
} from "./pty";
import { QuickFormSection } from "./quickform";
import { planQuickStart, type QuickStartRequest } from "./quickmodel";
import { QuickPresetsStore } from "./quickpresets";
import { type CliProbe, blockModelOptions } from "./modelcatalog";
import { modelCatalog } from "./modelprobe";
import { ModelPicker, seedPicker } from "./modelpicker";
import { ORCH_CLIS, orchCliFor } from "./orchclis";
import { ICON_SETUP_PREVIEW_PX, setupPreviewMark } from "./setuppreview";
import { knobState, knobValue, type CliKnobs, type KnobState, type KnobStates } from "./selectorknobs";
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
  getSubagents,
  setSubagents,
  subagentsToggleState,
  subagentsLaunchDecision,
  leadLaunchCount,
  setCustomCommand,
  setDefaultAgent,
} from "./agents";
import { leadPrepare, quickControl, quickList, soloPrepare } from "./orchestration";
import { isLeadCli, isSoloMcpCli } from "./panerestore";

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
  channelAgent?: { agentId: string; canSend: boolean };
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
  /** #2519: this pane is a LEAD — `orch_lead_prepare` minted it a lightweight
   *  orchestration group of its own (whose flags `command` above already
   *  carries), and the caller must bind its pty to `agentId` once it spawns
   *  AND register `group` against the tab, so the children this pane spawns
   *  open beside it.
   *
   *  Absent unless the "orrerix subagents" toggle was on for a launch that
   *  could honour it, and absent when the mint FAILED — unlike `channelAgent`
   *  that is not silent: the human asked for a fleet-capable pane and got an
   *  ordinary one, so the launcher surfaces the error rather than degrading
   *  quietly (`leadError`). */
  lead?: { group: string; agentId: string };
  /** Why this launch is NOT a lead although the toggle asked for one (#2519),
   *  or absent when nothing was asked or nothing failed. Carried on the spec
   *  rather than thrown, because the pane still opens: the human gets their
   *  agent, and one toast says what it did not get. */
  leadError?: string;
}

/** What a submitted welcome form resolves to — the caller (main.ts) spawns the
 *  chosen kind: a terminal converts the setup pane in place, agent panes fan out
 *  from it, and an orchestrator opens its own project tab. */
export type WelcomeResult =
  | { kind: "terminal"; name: string; cwd?: string; shellKind: ShellKind }
  | { kind: "panes"; specs: AgentLaunchSpec[] }
  | { kind: "orchestrator"; config: OrchestratorConfig }
  /** A quick task (#3679): the exact `orch_quick_start` payload, already
   *  validated by `planQuickStart`. The caller starts the run, binds this tab to
   *  its group and asks for the first step — the form opens no pane itself. */
  | { kind: "quick"; request: QuickStartRequest }
  /** Resume a quick run that has no pane left (#3679), picked from the form's
   *  list of unfinished runs. The host binds this form's tab to the run's
   *  group and resumes it there, so the pane the run re-opens lands here. */
  | { kind: "quick-resume"; groupId: string }
  /** A file-explorer pane (#214): `root` is a directory this form has already
   *  confirmed exists, so the caller converts the setup pane in place. */
  | { kind: "files"; name: string; root: string }
  /** A file-editor pane (#217): same contract, same confirmed-directory `root`. */
  | { kind: "editor"; name: string; root: string }
  /** A git pane (#217): `root` is a directory this form has already confirmed is
   *  inside a git work tree (`gitRepoRoot`), so the pane can't open on a non-repo. */
  | { kind: "git"; name: string; root: string }
  /** A workflow pane (#222): `root` is the repo whose workflow file the pane
   *  edits — a confirmed directory, like files/editor. The workflow FILE is not probed:
   *  a repo without one is the normal starting point, and the pane offers to create it. */
  | {
      kind: "workflow";
      name: string;
      root: string;
      /** WHICH workflow file, repo-relative (#1689 slice D1) — the pane's own `file`,
       *  which it already accepts from the file browser and from a restored tab. Absent
       *  is the repo's default workflow path, which is what a single-workflow repo means
       *  and what the pane offers to create when there is no file at all. */
      file?: string;
    }
  /** A TO-DO pane (#3263 S4): the human's task list, which agents also write.
   *  `root` is the project whose per-workspace list the scope switch offers, and
   *  it is the one content root that may be BLANK — a rootless to-do pane is not
   *  broken, it is the global list. So this kind is the one the form does not
   *  probe: there is no directory it opens, and a vanished one costs the
   *  workspace half of a switch rather than the pane. */
  | { kind: "todo"; name: string; root: string }
  /** An SSH pane (#887 S3): `argv` is the fully-composed local ssh command line —
   *  the resolved `ssh.exe` path, the profile's option flags, the destination, and
   *  (for a remote CLI) one quoted remote-command string. Composed HERE rather than
   *  by the caller because everything it needs — the resolved client, the saved
   *  profile, the minted session id — is what this form just did.
   *
   *  No `cwd`: the pane's LOCAL directory stays home (the repo is on the far end).
   *  `profileId` is what the pane records — the connection, not its contents.
   *
   *  `defaultCli` is the profile's far-end CLI, carried alongside the argv because the
   *  argv cannot express it: `argv[0]` is the local ssh client and the remote command is
   *  one opaque quoted string after `--`. The pane's header mark needs the real agent, and
   *  this is the only place on the launch path that still holds the profile (#992). */
  | {
      kind: "ssh";
      name: string;
      argv: string[];
      profileId: string;
      defaultCli: string | null;
      sessionId?: string;
    };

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
  /** The Quick-task section (#3679) — its own module, `quickform.ts`. */
  private quick: QuickFormSection;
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
  /** The repo field's caption. The same control is the Agent/Orchestrator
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
  /** #2519: the "orrerix subagents" toggle and the reason line under it. */
  private subagentsField: HTMLElement;
  private subagentsInput: HTMLInputElement;
  private subagentsHint: HTMLElement;
  /** Does the tab this pane would open in already own an orchestration group
   *  (#2519)? An ACCESSOR, asked afresh every time the answer is used — never a
   *  boolean snapshot, and that is a correctness requirement rather than a
   *  style choice (review round 1, B1).
   *
   *  A welcome form is NOT short-lived enough to cache it. `onSplit` opens a
   *  second welcome form in the same tab, so two can be open at once: submit
   *  form B as a lead and its group binds to the tab, while form A is still
   *  sitting there with a construction-time `false` and a visibly enabled
   *  toggle. Submitting A then minted a SECOND group into that tab — the exact
   *  state this gate exists to prevent, and the one the change's own rationale
   *  calls a UI that misreports itself. A group can also arrive under an open
   *  form from a session restore, which no form gesture is involved in at all.
   *
   *  The form still owns no knowledge of tabs: the host passes the question, the
   *  form asks it. */
  private tabOwnsGroup: () => boolean;
  // Orchestrator guardrails.
  private orchFields: HTMLElement;
  /** The four numeric guardrails (#1020 item 3), in their own container since
   *  #2519 because they are shown for an orchestrator launch AND for a lead
   *  one — see the comment where they are built. */
  private guardFields: HTMLElement;
  private maxAgentsInput: HTMLInputElement;
  private idleKillInput: HTMLInputElement;
  private spawnRateInput: HTMLInputElement;
  private watchdogInput: HTMLInputElement;
  private autonomyBudgetInput: HTMLInputElement;
  /** Per-role CLI + model controls (issue #4, mixed agent types). Built once in
   *  the constructor; the group's default CLI (the top Agent field) seeds every
   *  role and can be overridden per role. */
  private roleControls: {
    key: OrchRole;
    cli: HTMLSelectElement;
    model: ModelPicker;
    /** Thinking level / context window (#687). Empty value = the CLI's own
     *  default, i.e. no flag and no model suffix — today's spawn, byte for byte. */
    effort: HTMLSelectElement;
    context: HTMLSelectElement;
  }[];
  /** One `agent_cli_knobs` lookup per CLI per app run, memoized like `probes`.
   *  `null` = the lookup failed or hasn't landed; every knob renders disabled
   *  with a reason, which is the honest answer for "we don't know". */
  private knobs = new Map<string, Promise<CliKnobs | null>>();
  /** The last resolved capability record per CLI, for the synchronous paths
   *  (`rolePicks`, submit) that must decide what a control's value MEANS without
   *  awaiting anything. Absent = not known, which `knobState` disables. */
  private knownKnobs = new Map<string, CliKnobs | null>();
  // Advanced orchestrator (#222): run the repo's workflow file instead
  // of the four fixed roles. OFF by default — a workflow file arrives with a
  // `git clone`, so it takes effect only when the human opts in, having been
  // shown (in `rosterEl`) the blocks and repo-authored personas they'd be
  // enabling.
  private advancedField: HTMLElement;
  private advancedInput: HTMLInputElement;
  private rosterEl: HTMLElement;
  private editWorkflowBtn: HTMLButtonElement;
  // Which of the repo's workflows this launch would run (#1689 slice D1). A repo that
  // declares one — every repo that has not opted into named workflows — never sees this
  // row: `WorkflowPicker.show` is false for it, and the form stays the one it always was.
  private workflowRow: HTMLElement;
  private workflowSel: HTMLSelectElement;
  /** The HELD selection, and the reason it is a field rather than `workflowSel.value`.
   *
   *  The row is rebuilt whenever the repo, the CLI or the toggle changes, so a value read
   *  back off the element at submit is a value some repaint may have reseeded — the
   *  in-list-editor rule (CLAUDE.md, "an in-list editor's un-submitted state lives in the
   *  view"), reached here through a control that is genuinely re-rendered rather than
   *  through a list. The element is always written FROM this; nothing ever reads it back.
   *
   *  `null` until the human picks one, which is distinct from holding `"default"`: the
   *  resolver seeds an unheld selection from the listing, and a repo whose `default` is
   *  absent must land on a workflow it really declares. */
  private workflowChoice: string | null = null;
  /** The picker as last resolved — what the row is painted from, which file
   *  "Edit workflow…" opens, and which name the launch sends. */
  private workflowPicker: WorkflowPicker = resolveWorkflowPicker(null, null);
  /** WHICH repo {@link workflowPicker} was resolved for, and the reason it is recorded
   *  rather than assumed (rev-std round 1, finding 1).
   *
   *  Repainting the picker is DEBOUNCED (250 ms on the repo field) and then waits on a
   *  listing IPC, while Enter submits from any field immediately. So between typing a new
   *  repo path and the repaint landing there is a window in which `workflowPicker`
   *  describes the PREVIOUS repo — and a launch reading it there pins a workflow the new
   *  repo may not declare, which the backend accepts (the name is parsed for shape, never
   *  for existence) and then silently resolves to the built-in roster. That is precisely
   *  the outcome `resolveWorkflowPicker` exists to prevent, reached through timing rather
   *  than through a stale name.
   *
   *  Every read that DECIDES something — the launch payload and "Edit workflow…" — goes
   *  through {@link settledWorkflowPicker}, which compares this against the field and
   *  re-resolves when they disagree. Painting is allowed to lag; deciding is not. */
  private workflowPickerRepo: string | null = null;
  /** The listing's own findings, as the lines the roster box renders — computed when the
   *  picker is painted, beside the row it belongs to, rather than derived from the held
   *  picker at render time (rev-std round 2, finding 1).
   *
   *  Both are "what the listing says", so painting them together is the honest shape; but
   *  the reason it is a FIELD is narrower than that. `paintRoster` has four call sites and
   *  is display-only, so reading `workflowPicker` there was harmless — and it made the
   *  design note's "nothing outside `settledWorkflowPicker` reads the held picker" false
   *  the moment it was written, in the same commit. A property worth stating is worth
   *  making true by construction: with the lines stored here, `workflowPicker` really is
   *  read in exactly one place, and a future decision-shaped read of it is a visible
   *  addition to that one place rather than a second reader nobody counts.
   *
   *  **Two `paintRoster` call sites do NOT repaint the picker first** — the max-agents
   *  input and the capacity Raise button, both of which re-render the box in place — so
   *  these lines can be one repaint behind the `advanced` those sites read. The window is
   *  the async gap inside `refreshRoster`: tick the toggle, then type in max-agents before
   *  the listing resolves, and the box shows no notice lines for a beat. Advisory text
   *  lagging a beat is the class the roster box already accepts; a *decision* taken on
   *  stale input is the class `settledWorkflowPicker` closes, and no decision reads this.
   *  Stated rather than smoothed over, because "every path repaints the picker first" is
   *  the kind of reassuring sentence this field exists because of. */
  private workflowNotices: string[] = [];
  /** One backend listing per repo, memoized for the form's life, exactly as `previews` is
   *  and cleared on the same gestures. */
  private listings = new Map<string, Promise<WorkflowListing | null>>();
  /** The last roster `refreshRoster` resolved — repainted (no backend re-fetch)
   *  whenever `maxAgentsInput` changes, so the #255 capacity warning tracks the
   *  cap live as the human types without waiting on a new preview. */
  private lastRoster: ResolvedRoster | null = null;
  /** Whether {@link lastRoster} still describes the form's CURRENT inputs. False across a
   *  re-resolve's async gap, so the card's CLI badge — which is derived from the roster
   *  (#1020 rev-740 1b) — says nothing rather than describing the inputs it had before. */
  private rosterFresh = false;
  /** One backend preview per (repo, group CLI), memoized for the form's life. */
  private previews = new Map<string, Promise<WorkflowPreview | null>>();
  /** Monotonic token: a preview that resolves after the human has moved on
   *  (retyped the path, flipped the toggle) must not paint over the current one. */
  private rosterSeq = 0;
  private rosterTimer: number | null = null;
  private permsSel: HTMLSelectElement;
  private agentWarn: HTMLElement;
  /** The shared model catalog (#935): one probe per program for an answer worth
   *  keeping, and the one merge of curated suggestions with what the CLI
   *  reported. Owns the memo this form used to keep itself, so the models it
   *  offers and the models the workflow pane's block editor offers come from the
   *  same code — and, being the app-wide instance (`modelprobe.ts`), from the same
   *  memo: this pane BECOMES that editor when "Edit workflow…" is pressed, and a
   *  per-form catalog would re-probe every CLI across that handover.
   *
   *  A probe that found nothing is NOT kept (`worthKeeping`), so this form asking
   *  again — which it does on every CLI change — is what reaches a CLI installed
   *  since the app started. */
  private catalog = modelCatalog;
  /** Whether this form has ever been on screen — the "has it died yet?" half of
   *  the `catalog.onReport` liveness test (#1020). A form that has not been
   *  appended yet and one whose pane has been closed are both `isConnected ===
   *  false`, and only the second is dead. */
  private mounted = false;
  /** `role:cli` pairs a detection reply has already been applied to (#1020).
   *
   *  The push and the pull are two deliveries of ONE sweep answer and both can
   *  land, in either order. Deduping inside the funnel they share is what makes
   *  the no-double-repaint property hold for both orderings, rather than only
   *  the one a flag captured before the await can see (rev-713 non-blocking 3). */
  private detectionsApplied = new Set<string>();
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
  constructor(defaultFolder?: string, opts?: { tabOwnsGroup?: () => boolean }) {
    this.tabOwnsGroup = opts?.tabOwnsGroup ?? (() => false);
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
      ["orchestrator", "Orchestrator + workers"],
      ["quick", "Quick task — plan, work and review one task, no orchestrator"],
      ["terminal", "Terminal — a shell"],
      ["files", "File explorer — browse files, open in their default app"],
      ["editor", "File editor — tree + code editor, rooted at a folder"],
      ["git", "Git — graph, status, diffs and worktrees for a repo"],
      ["workflow", "Workflow — agent blocks, edges and merge gates for a repo"],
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
      this.customField.hidden = this.agentSel.value !== "custom" || this.kind === "orchestrator";
      this.applyOrchCli();
      this.applyAutopilot();
      this.applyChannelTools();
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
      // Which repo it is decides which workflow file (if any) the group would run.
      this.scheduleRosterRefresh();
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
    // the orchestration path uses, so the two can't drift. Default ON.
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
    // channel-scoped MCP token at launch. Default ON (`getChannelTools`),
    // shown only for claude/copilot — every other CLI has no spawn-flag
    // config seam and stays lazy (adopt-on-connect) regardless of this
    // toggle, so showing it there would promise something loomux can't do.
    this.channelToolsInput = document.createElement("input");
    this.channelToolsInput.type = "checkbox";
    this.channelToolsInput.className = "dlg-check";
    const channelToolsLabel = document.createElement("label");
    channelToolsLabel.className = "dlg-toggle";
    const channelToolsText = document.createElement("span");
    channelToolsText.textContent = "Channel tools — connectable to other panes as soon as it starts";
    channelToolsLabel.append(this.channelToolsInput, channelToolsText);
    this.channelToolsField = document.createElement("div");
    this.channelToolsField.className = "dlg-field";
    this.channelToolsField.appendChild(channelToolsLabel);

    // #2519: "orrerix subagents". Turning it on makes this pane a LEAD — it
    // gets a lightweight orchestration group of its own and spawns its helpers
    // as orrerix panes (in worktrees, visible, steerable) instead of running
    // them as the harness's own in-process subagents.
    this.subagentsInput = document.createElement("input");
    this.subagentsInput.type = "checkbox";
    this.subagentsInput.className = "dlg-check";
    const subagentsLabel = document.createElement("label");
    subagentsLabel.className = "dlg-toggle";
    const subagentsText = document.createElement("span");
    subagentsText.textContent =
      "orrerix subagents — spawn helpers as orrerix panes instead of the harness's own subagents";
    subagentsLabel.append(this.subagentsInput, subagentsText);
    // The guardrail row below is the lead's children's cap, and it is only
    // relevant while the toggle is on — so the toggle drives its visibility
    // rather than the kind alone (see `applySubagents`).
    this.subagentsInput.addEventListener("change", () => {
      setSubagents(this.subagentsInput.checked);
      this.applySubagents();
    });
    this.subagentsHint = document.createElement("div");
    this.subagentsHint.className = "dlg-hint";
    this.subagentsHint.hidden = true;
    this.subagentsField = document.createElement("div");
    this.subagentsField.className = "dlg-field";
    this.subagentsField.append(subagentsLabel, this.subagentsHint);

    // Orchestrator guardrails: enforced by the backend; the form only collects
    // them. Models are pinned per role at group creation; the suggestion list
    // follows the selected agent CLI.
    // #1020 item 5 removed the "Initial workers" field. Opening N idle workers at launch
    // pre-decides a question only the orchestrator can answer — it has not read the issue
    // yet, so any N is a guess, and a wrong one is either panes nobody asked for or a cost
    // the human did not choose. The backend now defaults an unsent count to 0, which is the
    // rule `PromoteConfig::initial_workers` has always used ("the orchestrator decides what
    // it needs"); the launcher simply stops sending one.
    this.maxAgentsInput = numberInput(4, 1, MAX_AGENTS_CEILING);
    // #255: the cap this input sets is exactly what a declared workflow's
    // capacity warning is judged against — repaint (no new backend fetch, the
    // roster itself hasn't changed) on every edit so the warning tracks live.
    this.maxAgentsInput.addEventListener("input", () => {
      if (this.lastRoster) this.paintRoster(this.lastRoster, this.advancedInput.checked);
    });
    // Cost guardrails (0 = off): idle-worker auto-kill timeout and a
    // spawns-per-hour backstop against a runaway orchestrator.
    this.idleKillInput = numberInput(0, 0, 1440);
    this.spawnRateInput = numberInput(0, 0, 240);
    // Recovery guardrail: nudge the orchestrator once when a working agent goes
    // silent (no output, no report) for this long. Default on — it's a
    // non-destructive safety net, not a cost driver.
    this.watchdogInput = numberInput(10, 0, 1440);
    // Autonomous-era token budget (#83). Autonomous mode is off by default, so
    // this only bites once the human turns it on from the group panel; setting a
    // cap here just pre-loads it. 0 = no cap. Tokens (not dollars) — the reliable
    // metric on subscription/Max accounts. Applied post-create via the setter
    // (create_orchestration has no budget parameter).
    this.autonomyBudgetInput = document.createElement("input");
    this.autonomyBudgetInput.className = "dlg-input dlg-num";
    this.autonomyBudgetInput.type = "number";
    this.autonomyBudgetInput.min = "0";
    this.autonomyBudgetInput.step = "10000";
    this.autonomyBudgetInput.value = "0";
    // Per-role CLI + model. Each role picks its own agent CLI (claude / copilot /
    // …) and model; changing a role's CLI re-populates its model list from that
    // CLI's suggestions (issue #4).
    this.roleControls = ORCH_ROLES.map(({ key }) => {
      const cli = select(ORCH_CLIS.map((c) => [c.id, c.id]));
      // #993. Both hooks read `cli.value` at call time rather than closing over
      // a snapshot: a role's CLI is a live select, and a picker that had bound
      // the CLI it was constructed with would report gemini's models on a
      // copilot row after one change — the stale-reply failure `knobState`
      // already refuses at the other end.
      const model = new ModelPicker({
        detailFor: (id) => this.catalog.detail(orchCliFor(cli.value).id, id),
      });
      // #687: thinking level + context window, per role. Both start empty ("CLI
      // default") and are populated from `agent_cli_knobs` — a CLI that has no
      // seam for one renders it disabled carrying the vendor's own reason, never
      // hidden (a missing control reads as loomux having forgotten) and never
      // silently ignored (the failure where a human sets a level and doesn't get
      // one).
      const effort = select([["", "CLI default"]]);
      const context = select([["", "CLI default"]]);
      effort.addEventListener("change", () => this.refreshRoster());
      context.addEventListener("change", () => this.refreshRoster());
      cli.addEventListener("change", () => {
        this.applyRoleModels(key);
        this.updateAgentWarning();
        this.refreshRoster();
        // The orchestrator role's CLI is the one the launched pane actually runs, so the
        // card's preview has to follow it (#1020 rev-740 blocking 1). Called for every
        // role rather than only `orchestrator`: `paintPreview` re-reads the control it
        // needs, and a listener that fired selectively would be one `key` comparison away
        // from silently going stale if the preview ever widens.
        this.paintPreview();
      });
      // The context knob depends on the MODEL, not just the CLI (`haiku[1m]` is
      // not an alias the vendor documents), so a model change re-derives it.
      model.onChange = () => {
        this.applyRoleKnobs(key);
        this.refreshRoster();
      };
      return { key, cli, model, effort, context };
    });
    // Take the startup sweep's answers as they land (#1020). This is the route
    // that matters most on THIS form: loomux opens showing it, so the common
    // case is a welcome card already on screen while the sweep is still running
    // — the lookup in `applyRoleModels` was answered "nothing yet", and without
    // this the role dropdowns would keep their curated seeds until the human
    // closed and reopened the form.
    // **This form's release is the catalog's prune, not an unsubscribe call,
    // and that is deliberate rather than an omission** (rev-713 blocking 2).
    // `WorkflowView` holds its unsubscribe and calls it from `dispose()`; this
    // class has no equivalent moment. `fire()` looks like one and is not —
    // `reopenAfterLaunchFailure` revives a still-mounted form after a downstream
    // launch throws, and a form released at `fire()` would come back deaf to the
    // sweep. So liveness is answered instead, and the catalog drops this
    // subscription the next time anything subscribes. Holding an unsubscribe
    // nobody could safely call would be worse than not holding one.
    this.catalog.onReport(
      (program) => {
        for (const rc of this.roleControls) {
          if (orchCliFor(rc.cli.value).id === program) this.refreshRoleFromDetection(rc.key, program);
        }
      },
      () => this.aliveForReports()
    );
    // Advanced orchestrator (#222). The checkbox is the whole opt-in; everything
    // below it is the human being shown what they are opting into, BEFORE the
    // group spawns — the roster the repo declares, each block's CLI/model, which
    // blocks carry repo-authored personas, and every validation finding if the
    // file is broken (in which case the launch still succeeds, on the standard
    // roster — a repo file may never stop a group from starting).
    this.advancedInput = document.createElement("input");
    this.advancedInput.type = "checkbox";
    this.advancedInput.className = "dlg-check";
    this.advancedInput.addEventListener("change", () => {
      // Ticking the box is the human asking "what would this run?" — answer it
      // from the disk, not from a memo taken before they went and edited the file
      // in a workflow pane. A stale answer on a consent surface is worse than a
      // slow one. The LISTING is dropped for the same reason and in the same
      // gesture (#1689): they may have added a workflow file, not only edited one.
      this.previews.clear();
      this.listings.clear();
      this.refreshRoster();
    });
    const advancedLabel = document.createElement("label");
    advancedLabel.className = "dlg-toggle";
    const advancedText = document.createElement("span");
    advancedText.textContent = "Advanced orchestrator — run this repo's workflow file";
    advancedLabel.append(this.advancedInput, advancedText);
    this.editWorkflowBtn = document.createElement("button");
    this.editWorkflowBtn.className = "dlg-btn";
    this.editWorkflowBtn.type = "button";
    this.editWorkflowBtn.textContent = "Edit workflow…";
    this.editWorkflowBtn.title =
      "Open this repo's workflow file in a workflow pane. This setup pane BECOMES that " +
      "editor, so the launcher settings here are not kept — open a new pane to launch " +
      "once the file is right.";
    this.editWorkflowBtn.addEventListener("click", () => void this.openWorkflowPane());
    this.rosterEl = document.createElement("div");
    this.rosterEl.className = "roster-preview";
    // The workflow picker (#1689 slice D1), between the toggle and the roster it changes:
    // the toggle says whether a repo-authored roster runs, this says which of the repo's
    // workflows it comes from, and the roster box below answers both at once.
    this.workflowSel = document.createElement("select");
    this.workflowSel.className = "dlg-select";
    this.workflowSel.addEventListener("change", () => {
      // The ONE place the element is read, and it writes straight into view state — see
      // `workflowChoice`. Everything downstream (the repaint, the preview, the launch
      // payload, "Edit workflow…") reads the field, never the element.
      this.workflowChoice = this.workflowSel.value;
      this.refreshRoster();
    });
    const workflowLabel = document.createElement("span");
    workflowLabel.className = "dlg-label";
    workflowLabel.textContent = "Workflow";
    this.workflowRow = document.createElement("div");
    this.workflowRow.className = "dlg-row workflow-pick";
    this.workflowRow.hidden = true;
    this.workflowRow.append(workflowLabel, this.workflowSel);
    this.advancedField = document.createElement("div");
    this.advancedField.className = "dlg-field";
    this.advancedField.append(advancedLabel, this.workflowRow, this.rosterEl);
    this.permsSel = select([
      ["auto", "Auto — pre-approve git/gh + agent tools (recommended)"],
      ["edits", "Accept edits only — you approve git/gh yourself"],
    ]);
    // One row per role: [role label] CLI select + model picker + the two model
    // knobs (#687), which sit beside the model because that is what they modify.
    const roleField = (
      label: string,
      cli: HTMLSelectElement,
      model: ModelPicker,
      effort: HTMLSelectElement,
      context: HTMLSelectElement
    ): HTMLElement => {
      const pair = document.createElement("div");
      pair.className = "dlg-row role-row";
      pair.append(cli, model.root, effort, context);
      return field(label, pair);
    };
    const roleRows = document.createElement("div");
    roleRows.className = "dlg-field";
    for (const rc of this.roleControls) {
      const label = ORCH_ROLES.find((r) => r.key === rc.key)!.label;
      roleRows.append(
        roleField(`${label} — CLI + model, thinking level, context`, rc.cli, rc.model, rc.effort, rc.context)
      );
    }
    // #1020 item 3: the four numeric guardrails are ONE row rather than a pair of two,
    // which is what removing "Initial workers" (item 5) left room for — the old split put
    // a lone "Max live agents" beside an empty half, and the cap belongs with the other
    // three caps anyway. `.dlg-grid` gives them equal columns instead of the flex widths
    // that made a 3-up row and a 2-up row disagree about where their fields started.
    const guardNumbers = document.createElement("div");
    guardNumbers.className = "dlg-row dlg-grid";
    guardNumbers.append(
      field("Max live agents", this.maxAgentsInput),
      field("Idle-kill (min, 0=off)", this.idleKillInput),
      field("Max spawns/hour (0=∞)", this.spawnRateInput),
      field("Watchdog stall (min, 0=off)", this.watchdogInput)
    );
    // #2519: the SAME four numbers, in their own container, because they now
    // have two owners. An orchestrator has always set them for its fleet; a
    // LEAD sets them for its children, through the identical `lead_prepare`
    // arguments. Hoisted rather than duplicated: a second copy of this row for
    // the agent kind would be two controls for one setting, and the day they
    // disagreed the human would have no way to tell which one was sent.
    this.guardFields = document.createElement("div");
    this.guardFields.className = "dlg-field";
    this.guardFields.append(guardNumbers);

    this.orchFields = document.createElement("div");
    this.orchFields.className = "dlg-field";
    this.orchFields.append(
      roleRows,
      field(
        "Autonomy budget (tokens, 0=no cap)",
        this.autonomyBudgetInput,
        "caps autonomous-era spend once you enable autonomous mode from the group panel"
      ),
      field("Permissions", this.permsSel),
      this.advancedField
    );

    // #3679: the Quick-task section. Built unconditionally and shown by
    // `applyKind`, like every other kind's fields; its presets are read only
    // once the kind is actually picked (`QuickFormSection.activate`).
    this.quick = new QuickFormSection({
      defaultCli: orchCliFor(getDefaultAgent().id).id,
      presets: new QuickPresetsStore({ load: loadQuickPresets, save: saveQuickPresets }),
      onError: (msg) => this.showError(msg),
      runs: {
        list: quickList,
        stop: (group) => quickControl(group, "stop"),
        // Through the same latch a submit takes: a resume IS this form's one
        // result, and a second click while the first is in flight must not
        // bind the tab twice.
        resume: (groupId) => {
          if (!this.latch.begin()) return;
          this.fire({ kind: "quick-resume", groupId });
        },
      },
    });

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

    dlg.append(
      head,
      field("Kind", this.kindSel),
      this.agentField,
      this.customField,
      this.countField,
      this.shellField,
      this.sshField,
      this.repoField,
      this.worktreeField,
      this.autopilotField,
      this.soloKnobsField,
      this.channelToolsField,
      this.subagentsField,
      this.guardFields,
      this.orchFields,
      this.quick.el,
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
    this.subagentsInput.checked = getSubagents();
    this.applyKind();
  }

  private get kind(): PaneKind {
    return this.kindSel.value as PaneKind;
  }

  /** Show/hide fields for the selected kind. */
  private applyKind(): void {
    const k = this.kind;
    const agent = k === "agent";
    const orch = k === "orchestrator";
    const term = k === "terminal";
    const ssh = k === "ssh";
    // #3679: a quick task picks a CLI per STEP in its own section, so the single
    // Agent picker is out; it names no pane (its panes are named for their
    // steps); and it sets the same guardrails an orchestrator does, minus the
    // watchdog, whose notice has nobody to go to in a group with no root.
    const quick = k === "quick";
    const content = isContentKind(k);
    // A content pane picks no CLI and spawns nothing: its ONLY input is the folder /
    // repo (plus a name), so every other field is out (#214, #217).
    // An SSH pane (#887 S3) picks no LOCAL anything: its CLI, its folder and its
    // shell are all on the far side of the connection, so the local Agent /
    // Shell / Repository controls are out and its own section carries the
    // remote equivalents.
    this.agentField.hidden = term || content || ssh || quick; // agent + orchestrator both pick a CLI
    this.customField.hidden = !agent || this.agentSel.value !== "custom";
    this.countField.hidden = !agent;
    this.shellField.hidden = !term;
    this.sshField.hidden = !ssh;
    this.repoField.hidden = ssh;
    this.worktreeField.hidden = !agent; // workers get worktrees on demand
    this.autopilotField.hidden = !agent;
    this.orchFields.hidden = !orch;
    // #2519: the guardrails follow whoever is about to set them — the
    // orchestrator's roster, or a lead's children. `applySubagents` below
    // refines the agent half (it is only shown once the toggle is actually on),
    // and runs after this on every path that reaches here.
    this.guardFields.hidden = !orch && !quick;
    this.nameField.hidden = orch || quick; // both name their panes from the roles
    this.quick.el.hidden = !quick;
    const watchdogField = this.watchdogInput.parentElement;
    if (watchdogField) watchdogField.hidden = quick;
    if (quick) this.quick.activate();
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
          : k === "git" || k === "quick"
            ? "Repository — required"
            : k === "workflow"
              ? "Repository whose workflow to edit — required"
              : k === "todo"
                ? "Project for a per-project list — empty for the global list"
                : "Repository or folder — empty for home";
    this.applyOrchCli();
    this.applyAutopilot();
    this.applyChannelTools();
    this.applySubagents();
    this.updateName();
    // After `applyOrchCli`, never before: entering orchestrator mode can re-point the Agent
    // picker at a supported CLI, and a preview painted first would show the one it moved off.
    this.paintPreview();
    this.refreshRoster();
  }

  /** Repaint the card-header CLI preview (#1020 item 4).
   *
   *  Every decision is `setupPreviewMark`'s (which state names a CLI, and which program
   *  it names); this is the DOM half and nothing else. The accessible name is the mark's
   *  own `label`, set as TEXT on the wrapper — never interpolated into the markup, which
   *  is the one rule `agenticons` §Safety asks every consumer to keep (`src/pane.ts`'s
   *  `refreshAgentMark` is the same eight lines, deliberately). */
  private paintPreview(): void {
    // The RESOLVED roster's answer, never a control's (#1020 rev-740 1b). `rosterFresh` is
    // false while a re-resolve is in flight, so the badge goes blank rather than describing
    // the previous repo/toggle state for a beat — the same fail-closed rule the module
    // applies to every other ambiguous state. `lastRoster` is null off the orchestrator
    // kind, where nothing reads this field anyway.
    const roster = this.rosterFresh ? this.lastRoster : null;
    const view = setupPreviewMark(
      {
        kind: this.kind,
        agentId: this.agentSel.value,
        customCommand: this.customInput.value,
        sshCli: this.sshCliSel.value,
        orchestratorCli: roster ? orchestratorCliOf(roster, orchCliFor(this.agentSel.value).id) : null,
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

  /** Show/hide/disable the "orrerix subagents" toggle, and the guardrail row it
   *  owns (#2519). The DECISION is `subagentsToggleState`, a pure function in
   *  `agents.ts` pinned by `test/autopilot.test.ts`; what is left here is the
   *  DOM, which this repo validates by hand.
   *
   *  The guardrail row is shown only while the toggle is ON, and never for a
   *  disabled toggle: those numbers configure a group this launch is not going
   *  to mint, and a control that does nothing is worse than an absent one. An
   *  orchestrator launch keeps its own unconditional row (`applyKind`), which
   *  this must not take away — hence the `orch` arm rather than a bare
   *  assignment. */
  private applySubagents(): void {
    const program = this.currentProgram();
    const state = subagentsToggleState({
      kind: this.kind,
      program,
      isCustom: this.agentSel.value === "custom",
      leadCapableCli: isLeadCli(this.agentSel.value),
      tabOwnsGroup: this.tabOwnsGroup(),
    });
    this.subagentsField.hidden = state.hidden;
    this.subagentsInput.disabled = state.disabled;
    this.subagentsHint.hidden = state.reason === null;
    this.subagentsHint.textContent = state.reason ?? "";
    // Its own row, always on — and a quick task's likewise (#3679).
    if (this.kind === "orchestrator" || this.kind === "quick") return;
    const on = !state.hidden && !state.disabled && this.subagentsInput.checked;
    this.guardFields.hidden = !on;
    // A lead launch opens exactly one pane (`leadLaunchCount`), so the fan-out
    // field is disabled with that reason rather than silently overridden at
    // submit — the human sees the 1 they are going to get.
    this.countInput.disabled = on;
    if (on) {
      this.countInput.value = "1";
      this.countInput.title = "A lead pane opens one at a time — it mints an orchestration group, and a tab holds one";
    } else {
      this.countInput.removeAttribute("title");
    }
  }

  /** Show the autopilot toggle only where it applies — agent kind, a non-custom
   *  agent whose CLI actually has unattended flags. Orchestrator mode has its own
   *  permission control; custom commands the user fully owns (appending flags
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

  /** In orchestrator mode the agent list is restricted to CLIs the backend has
   *  orchestration adapters for, and the model options + defaults follow the
   *  selected CLI: curated list immediately, then merged with whatever the CLI's
   *  own help reports once the probe returns. */
  private applyOrchCli(): void {
    const supported = new Set(ORCH_CLIS.map((c) => c.id));
    const restricted = this.kind === "orchestrator";
    for (const opt of Array.from(this.agentSel.options)) {
      opt.disabled = restricted && !supported.has(opt.value);
    }
    this.updateAgentWarning();
    if (!restricted) return;
    if (!supported.has(this.agentSel.value)) this.agentSel.value = ORCH_CLIS[0].id;
    // The top Agent field is the group *default* CLI: seed every role's CLI from
    // it (the common case is one CLI for the whole group), then populate each
    // role's model list. Per-role selects override it afterward.
    for (const rc of this.roleControls) {
      rc.cli.value = this.agentSel.value;
      this.applyRoleModels(rc.key);
    }
    // The group default CLI is what a declared block with no `cli:` inherits, so
    // the resolved roster changes with it.
    this.refreshRoster();
  }

  /** Populate a role's model picker from its selected CLI: curated suggestions
   *  first, merged with the CLI's own reported models once the probe returns,
   *  and with whatever the CLI itself reported to the startup sweep (#1020). */
  private applyRoleModels(role: OrchRole): void {
    const rc = this.roleControls.find((r) => r.key === role)!;
    const cli = orchCliFor(rc.cli.value);
    rc.model.setOptions(this.catalog.models(cli.id), cli.defaults[role], cli.id);
    this.applyRoleKnobs(role);
    // The detection LOOKUP, fired from the paint path — which #993 forbade and
    // #1020 makes correct: this cannot spawn an agent CLI, because the backend
    // sweep already did that once at startup and this reads what it left
    // (`src-tauri/src/modelwire.rs`). The catalog issues it at most once per CLI
    // per app run, so a form that repaints costs nothing.
    //
    // The refresh below is skipped when the answer was ALREADY in hand: the
    // `setOptions` two lines up has just painted it, so repainting would rebuild
    // the menu for nothing — the same care the probe reply takes with its
    // `p.models.length` guard, and the same reason.
    const had = this.catalog.report(cli.id) !== null;
    void this.catalog.detect(cli.id).then((r) => {
      if (had || !r.models.length) return;
      this.refreshRoleFromDetection(role, cli.id);
    });
    void this.probe(cli.id).then((p) => {
      if (this.kind !== "orchestrator" || rc.cli.value !== cli.id) return;
      // Nothing reported = nothing to merge, and re-setting an identical list
      // would rebuild the menu under a human who may be mid-type in the custom
      // box. The merge itself (order, dedupe, the pinned inherit row) is the
      // catalog's — see `mergeModelOptions`.
      // A reply that lands MID-type is guarded in the picker itself (#2124):
      // setOptions defers past the custom box's focus instead of rebuilding
      // under the caret, so this bare call needs no host-side guard.
      if (p.models.length) {
        rc.model.setOptions(this.catalog.models(cli.id), cli.defaults[role], cli.id);
        this.applyRoleKnobs(role);
      }
    });
  }

  /** Whether this form is still something a pushed report should repaint. */
  private aliveForReports(): boolean {
    // "Not on screen yet" is not dead: the constructor runs before the caller
    // appends `el`, and a report can land in that window. Dead is HAVING been on
    // screen and no longer being there — the pane was closed, and repainting its
    // detached controls forever is what an unreleased subscription does.
    if (this.el.isConnected) {
      this.mounted = true;
      return true;
    }
    return !this.mounted;
  }

  /** Bring one role's controls up to date with a detection reply for `cliId`.
   *
   *  **A detection reply owes this row more than its dropdown** (#997 review):
   *  it is precisely the answer that makes `roleKnobState` respond differently,
   *  so repainting only the menu would leave the Thinking-level select offering
   *  levels the payload then drops.
   *
   *  Shared by both routes a reply can arrive on — the lookup fired from
   *  `applyRoleModels` and the sweep's push (`catalog.onReport`) — because the
   *  work they owe is identical, and a second copy is the second place a fix
   *  would have to be remembered.
   *
   *  **Idempotent per role+CLI**, which is where the two routes are reconciled:
   *  whichever delivery of the sweep's one answer arrives first does the work
   *  and the other is a no-op, in either order. A flag captured before the await
   *  cannot do this — it only sees the ordering where the lookup went first
   *  (rev-713 non-blocking 3).
   *
   *  Deliberately NOT a call to `applyRoleModels`: that would re-issue the
   *  lookup this is the answer to, and re-enter itself on every reply. */
  private refreshRoleFromDetection(role: OrchRole, cliId: string): void {
    const rc = this.roleControls.find((r) => r.key === role);
    // Re-derive rather than repaint blindly: the human may have changed this
    // role's CLI since the reply was asked for, and painting a row from a reply
    // about a CLI it has moved off is exactly the silent-wrong-answer the knob
    // path refuses. Checked BEFORE the idempotence mark, so a delivery this row
    // has moved away from does not consume the slot the right one needs.
    if (!rc || this.kind !== "orchestrator" || orchCliFor(rc.cli.value).id !== cliId) return;
    if (this.detectionsApplied.has(`${role}:${cliId}`)) return;
    this.detectionsApplied.add(`${role}:${cliId}`);
    const cli = orchCliFor(cliId);
    // The knobs first, immediately and unconditionally: they are what this reply
    // is the answer for, and repainting them touches nothing a human can be
    // inside.
    this.applyRoleKnobs(role);
    // The MENU is the destructive half — rebuilding it under a half-typed id
    // resolves that id to the dropdown branch and hides the input beneath the
    // caret — so it is deferred to the moment that stops being true, never
    // dropped (#997 review NB-3). Dropping it is permanent here in a way it is
    // not in the workflow pane: `applyRoleModels` is otherwise reached only from
    // the role's CLI `change` listener and the seed pass. The re-check inside
    // the callback is the same staleness guard as above, re-run because a
    // deferral can outlive the CLI it was for.
    rc.model.runWhenNotEditing(() => {
      if (orchCliFor(rc.cli.value).id !== cliId) return;
      rc.model.setOptions(this.catalog.models(cliId), cli.defaults[role], cliId);
      this.applyRoleKnobs(role);
    });
  }

  /** A CLI's knob capabilities, memoized per app run (the backend record is a
   *  constant table, so one lookup is one lookup). */
  private knobsFor(cli: string): Promise<CliKnobs | null> {
    let p = this.knobs.get(cli);
    if (!p) {
      p = agentCliKnobs(cli).then((k) => {
        this.knownKnobs.set(cli, k);
        return k;
      });
      this.knobs.set(cli, p);
    }
    return p;
  }

  /** The effort/context state for a role as things stand RIGHT NOW — synchronous,
   *  from whatever capability records have already resolved. Everything that has
   *  to decide what a control's value means (the payload, the roster preview)
   *  goes through this, so a knob whose CLI is unknown reads as "" rather than as
   *  whatever the DOM still shows. */
  private roleKnobState(role: OrchRole): KnobStates {
    const rc = this.roleControls.find((r) => r.key === role)!;
    const cli = orchCliFor(rc.cli.value);
    const model = rc.model.value || cli.defaults[role];
    // #993: what the CLI itself reported about THIS model narrows the levels
    // `CLI_CAPS` offers in general — `null` (nobody detected) leaves the knob
    // exactly as it was.
    return knobState(this.knownKnobs.get(cli.id) ?? null, cli.id, model, this.catalog.detail(cli.id, model));
  }

  /** Repopulate a role's two knob selects from its CLI's capability record and
   *  its currently selected model.
   *
   *  A knob loomux cannot deliver is DISABLED with the vendor's reason on the
   *  control (`title`) and in the one option it offers — never hidden, and never
   *  quietly accepted-then-dropped. The selected value is reset to "" whenever it
   *  is no longer offerable, which is the same rule `knobValue` enforces on the
   *  payload: the two must agree or the form would show a level it isn't sending. */
  private applyRoleKnobs(role: OrchRole): void {
    const rc = this.roleControls.find((r) => r.key === role)!;
    const cliId = orchCliFor(rc.cli.value).id;
    void this.knobsFor(cliId).then(() => {
      // The human may have moved the picker while the lookup was in flight.
      if (this.kind !== "orchestrator" || orchCliFor(rc.cli.value).id !== cliId) return;
      this.paintRoleKnobs(role);
    });
    this.paintRoleKnobs(role);
  }

  private paintRoleKnobs(role: OrchRole): void {
    const rc = this.roleControls.find((r) => r.key === role)!;
    const states = this.roleKnobState(role);
    const paint = (sel: HTMLSelectElement, state: KnobState, what: string): void => {
      const keep = knobValue(state, sel.value);
      sel.replaceChildren();
      const none = document.createElement("option");
      none.value = "";
      none.textContent = state.enabled ? "CLI default" : `${what}: unavailable`;
      sel.appendChild(none);
      for (const v of state.values) {
        const o = document.createElement("option");
        o.value = v;
        o.textContent = v;
        sel.appendChild(o);
      }
      sel.value = keep;
      sel.disabled = !state.enabled;
      // The reason IS the UI here: "copilot reads effortLevel from
      // ~/.copilot/settings.json" states a vendor fact, where a bare
      // "unsupported" reads as loomux having forgotten.
      sel.title = state.reason || `${what} for this role (empty = the CLI's own default).`;
    };
    paint(rc.effort, states.effort, "thinking level");
    paint(rc.context, states.context, "context");
  }

  // ---------- advanced orchestrator: the roster preview (#222) ----------

  /** The launcher's per-role picks, as the roster resolver takes them. */
  private rolePicks(): RolePick[] {
    return this.roleControls.map((rc) => {
      const states = this.roleKnobState(rc.key);
      return {
        key: rc.key,
        cli: orchCliFor(rc.cli.value).id,
        model: rc.model.value || orchCliFor(rc.cli.value).defaults[rc.key],
        // Through `knobValue`, so the preview shows what the payload will carry
        // and not what a control disabled under the human still displays (#687).
        effort: knobValue(states.effort, rc.effort.value),
        context: knobValue(states.context, rc.context.value),
      };
    });
  }

  /** The backend's read of ONE of a repo's workflow files, memoized per (repo, group CLI,
   *  workflow name). `null` on any failure: a preview we couldn't fetch must degrade to "we
   *  don't know", never to a thrown launcher.
   *
   *  The name is part of the key (#1689) and not an afterthought: two workflows in one repo
   *  resolve to different rosters, so a memo keyed without it would show the human `a`'s
   *  blocks under `b`'s name — a consent surface describing a group that will not be
   *  launched. */
  private previewFor(repo: string, cli: string, name: string): Promise<WorkflowPreview | null> {
    const key = `${repo}|${cli}|${name}`;
    let p = this.previews.get(key);
    if (!p) {
      // `default` is sent as an omitted argument, which is the backend's `None` and the
      // pre-#1689 call byte for byte — see `workflowPreview`.
      p = workflowPreview(repo, cli, name === DEFAULT_WORKFLOW_NAME ? undefined : name).catch(
        () => null
      );
      this.previews.set(key, p);
    }
    return p;
  }

  /** Every workflow the repo declares, memoized per repo. `null` on any failure, for the
   *  same reason {@link previewFor} degrades that way — and `resolveWorkflowPicker` treats
   *  "we could not look" and "there are none" alike, because the honest form for both is
   *  the one a pre-#1689 launcher showed. */
  private listingFor(repo: string): Promise<WorkflowListing | null> {
    let p = this.listings.get(repo);
    if (!p) {
      p = workflowList(repo).catch(() => null);
      this.listings.set(repo, p);
    }
    return p;
  }

  /** Paint the picker row from a resolved picker. The `<select>` is REBUILT from
   *  `picker.options` and its value written from `picker.selected` — the element is a view
   *  of the state, never the state itself (see {@link workflowChoice}).
   *
   *  Hidden unless the repo declares more than one workflow AND the toggle is on: a picker
   *  with a single option is a control that cannot be used, and one above an unticked
   *  toggle offers a choice that changes nothing this launch will do. */
  private paintWorkflowPicker(repo: string, picker: WorkflowPicker, advanced: boolean): void {
    this.workflowPicker = picker;
    // Recorded WITH the picker, in one statement pair, so the two cannot disagree about
    // which repo the answer is about — see `workflowPickerRepo`.
    this.workflowPickerRepo = repo;
    // Painted WITH the row, from the picker in hand — see `workflowNotices` for why the
    // roster box is handed lines rather than the picker itself.
    this.workflowNotices = workflowNoticeLines(picker, advanced);
    this.workflowRow.hidden = !advanced || !picker.show;
    this.workflowSel.replaceChildren(
      ...picker.options.map((o) => {
        const opt = document.createElement("option");
        opt.value = o.name;
        opt.textContent = o.label;
        return opt;
      })
    );
    this.workflowSel.value = picker.selected;
    this.workflowSel.title = picker.file;
  }

  /** The picker as it stands **for `repo`**, re-resolving first when the last paint was
   *  for a different one (rev-std round 1, finding 1).
   *
   *  The one entry point for every read that DECIDES something. Painting the picker is
   *  debounced and then waits on an IPC; Enter submits immediately. `workflowPicker` is
   *  therefore allowed to describe the previous repo for a beat, and the fix is not to
   *  make the paint synchronous — it is to make the DECISION wait for the answer it is
   *  about, which both callers can afford (`submit` and `openWorkflowPane` are async and
   *  latch-protected, and `listingFor` is memoized so a repo already resolved costs
   *  nothing).
   *
   *  A listing that fails resolves to `null`, which `resolveWorkflowPicker` reads as "we
   *  do not know" and answers with `default` — the pre-#1689 launch. Failing toward the
   *  file every repo has beats failing toward a name this one may not declare. */
  private async settledWorkflowPicker(repo: string): Promise<WorkflowPicker> {
    if (this.workflowPickerRepo === repo) return this.workflowPicker;
    const picker = resolveWorkflowPicker(await this.listingFor(repo), this.workflowChoice);
    this.workflowChoice = picker.selected;
    this.paintWorkflowPicker(repo, picker, this.advancedInput.checked);
    return picker;
  }

  /** Re-resolve and repaint the roster box. Cheap and idempotent — called from
   *  every control that can change what the group would run (the toggle, the repo
   *  path, the group CLI, a per-role CLI/model). */
  private refreshRoster(): void {
    if (this.kind !== "orchestrator") {
      this.rosterEl.replaceChildren();
      this.lastRoster = null;
      this.rosterFresh = false;
      return;
    }
    // Whatever `lastRoster` says describes the inputs as they were BEFORE this call, and
    // the CLI badge is derived from it (#1020 rev-740 1b). Mark it stale for the whole of
    // the async gap: a badge is a claim, and one made from the previous repo's workflow
    // file is the same wrong answer this finding is about, just briefer. The roster BOX
    // keeps its old contents deliberately — prose that lingers a beat reads as stale, a
    // brand mark reads as an answer.
    this.rosterFresh = false;
    const advanced = this.advancedInput.checked;
    const repo = this.repoPicker.value.trim();
    const cli = orchCliFor(this.agentSel.value).id;
    const seq = ++this.rosterSeq;
    // With the toggle off there is nothing to ask the backend *unless* we want to
    // tell the human their workflow file is being ignored — which is worth one
    // cached call, and is why this path fetches too. No repo yet: nothing to read.
    if (!repo) {
      this.paintWorkflowPicker(repo, resolveWorkflowPicker(null, this.workflowChoice), advanced);
      this.paintRoster(resolveRoster(advanced, null, this.rolePicks(), cli), advanced);
      return;
    }
    // Two reads, in order, because the second DEPENDS on the first: the listing decides
    // which workflow is selected, and the preview is of THAT workflow. Resolving them in
    // parallel would preview whatever name the form happened to be holding, which is the
    // name the listing may be about to invalidate.
    void this.listingFor(repo)
      .then((listing) => {
        if (seq !== this.rosterSeq || this.kind !== "orchestrator") return null;
        const picker = resolveWorkflowPicker(listing, this.workflowChoice);
        // Write the RESOLVED name back into view state, so a held selection the repo no
        // longer declares stops being held — the payload and the row then agree with the
        // roster box, which is the whole point of resolving rather than trusting.
        this.workflowChoice = picker.selected;
        this.paintWorkflowPicker(repo, picker, this.advancedInput.checked);
        return this.previewFor(repo, cli, picker.selected);
      })
      .then((preview) => {
        // A slow preview must not paint over a form the human has moved on from.
        if (seq !== this.rosterSeq || this.kind !== "orchestrator") return;
        this.paintRoster(
          resolveRoster(this.advancedInput.checked, preview, this.rolePicks(), cli),
          this.advancedInput.checked
        );
      });
  }

  /** Debounced refresh, for the repo field (one preview per pause in typing, not
   *  one per keystroke). */
  private scheduleRosterRefresh(): void {
    if (this.rosterTimer !== null) window.clearTimeout(this.rosterTimer);
    this.rosterTimer = window.setTimeout(() => {
      this.rosterTimer = null;
      this.refreshRoster();
    }, 250);
  }

  /** Render the resolved roster. With the toggle off this is one quiet line — the
   *  standard roster is what the human already expects, and a table of it would be
   *  noise in the form's default state. */
  private paintRoster(r: ResolvedRoster, advanced: boolean): void {
    this.lastRoster = r;
    this.rosterFresh = true;
    // The roster IS the preview's source now, so the badge repaints wherever the roster
    // lands — including the async arrival, which is the only route by which a declared
    // workflow file's CLI ever reaches this form (#1020 rev-740 1b).
    this.paintPreview();
    const rows: HTMLElement[] = [];
    const line = (cls: string, text: string): HTMLElement => {
      const el = document.createElement("div");
      el.className = cls;
      el.textContent = text;
      return el;
    };
    rows.push(line(`roster-summary roster-${r.status}`, r.summary));
    if (advanced) {
      // Only a DECLARED roster is worth tabulating: for every other status the
      // blocks are the standard four, which the summary line has already named.
      if (r.status === "declared") {
        for (const b of r.blocks) {
          const row = document.createElement("div");
          row.className = "roster-block";
          const id = document.createElement("span");
          id.className = "roster-id";
          id.textContent = b.name && b.name !== b.id ? `${b.id} — ${b.name}` : b.id;
          row.append(id, line("roster-meta", describeBlock(b)));
          rows.push(row);
        }
        // #255: advisory only — this never touches max_agents itself, it just
        // names the shortfall and offers the fix as a click. Quiet whenever the
        // cap already covers the workflow's full recommended roster.
        const warning = capacityWarning(r, intVal(this.maxAgentsInput, 4));
        if (warning) {
          const row = document.createElement("div");
          row.className = "roster-capacity-warning";
          const raise = document.createElement("button");
          raise.type = "button";
          raise.className = "dlg-btn";
          // Clamped to MAX_AGENTS_CEILING (rev-1 NB2) — never a number the
          // input's own `max` (and `clamped()` at Create) would silently clip.
          const target = capacityRaiseTarget(r)!;
          raise.textContent = `Raise to ${target}`;
          raise.addEventListener("click", () => {
            this.maxAgentsInput.value = String(target);
            this.paintRoster(r, advanced);
          });
          row.append(line("roster-error", warning), raise);
          rows.push(row);
        }
      }
      for (const err of r.errors) rows.push(line("roster-error", err));
      // #1689: what the LISTING could not make sense of, as opposed to what the selected
      // file could not parse (`r.errors`, above). Advisory — nothing here blocks a launch —
      // so it reads as a note rather than an error, and `workflowNoticeLines` (which
      // computed these when the picker was painted) is what decides whether there is
      // anything to say at all.
      for (const note of this.workflowNotices) {
        rows.push(line("roster-note", note));
      }
      const actions = document.createElement("div");
      actions.className = "dlg-row";
      actions.append(this.editWorkflowBtn);
      rows.push(actions);
      if (r.status === "declared") {
        rows.push(
          line(
            "roster-note",
            "Blocks come from the file — the per-role CLI and model above are used only " +
              "as the defaults a block inherits when it names none."
          )
        );
      }
    }
    this.rosterEl.replaceChildren(...rows);
  }

  /** Turn this setup pane into a workflow pane over the repo (#223), so the human
   *  can fix or write the workflow file before launching. One-shot, like every
   *  other kind this form can become — the launcher settings are not carried over,
   *  which the button's tooltip says. */
  private async openWorkflowPane(): Promise<void> {
    const root = this.repoPicker.value.trim();
    if (!root) {
      this.showError("Enter the repository first — the workflow file lives inside it.");
      this.repoPicker.focus();
      return;
    }
    if (!this.latch.begin()) return;
    this.setBusy(true, "Opening…");
    // #1042: declare BEFORE probing, not after. `ftRootIsDir` is an `ft_list_dir`
    // call, so once slice C root-scopes that command an undeclared root reads
    // back as "folder not found" — the probe would answer for the declaration
    // rather than for the directory. A human typed or picked this path into the
    // trusted webview, which is what makes declaring it legitimate.
    await admitRoot(root);
    if (!(await ftRootIsDir(root))) {
      this.showError(`Folder not found (or not a directory): ${root}`);
      this.repoPicker.focus();
      this.setBusy(false);
      this.latch.release();
      return;
    }
    addRecentRepo(root);
    // #1689: the SELECTED workflow's file, not the repo's default one. `file` is the path
    // the BACKEND resolved for that name (`WorkflowPicker.file`), so a repo on the legacy
    // `.loomux/` spelling opens the file it really has rather than one derived here.
    //
    // Through `settledWorkflowPicker`, never the field directly: a click landing before the
    // debounced repaint would otherwise open the PREVIOUS repo's workflow path against this
    // root — and because the pane creates a missing file, saving there would write a
    // workflow this repo never declared (rev-std round 1, finding 1).
    //
    // `default` keeps today's behaviour in both halves — the pane is named after the repo
    // and no `file` is sent, so `WorkflowView` falls back to its own default path, which is
    // also what makes the button work in a repo that has no workflow yet (that is how the
    // first one gets written). A NAMED workflow is named after the workflow, because a pane
    // called after the repo would be indistinguishable from every other workflow pane in it.
    const picker = await this.settledWorkflowPicker(root);
    const named = picker.selected !== DEFAULT_WORKFLOW_NAME;
    this.fire({
      kind: "workflow",
      name: named ? picker.selected : basename(root) || "workflow",
      root,
      file: named ? picker.file : undefined,
    });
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
    if (this.kind === "orchestrator") return orchCliFor(this.agentSel.value).id;
    const agent = AGENTS.find((a) => a.id === this.agentSel.value) ?? AGENTS[0];
    const command = agent.id === "custom" ? this.customInput.value.trim() : agent.command;
    return command.split(/\s+/)[0]?.toLowerCase() || null;
  }

  /** Distinct agent CLIs an orchestrator launch would spawn across all roles —
   *  each must be on PATH (issue #4: roles can run different CLIs). */
  private orchProgramsToCheck(): string[] {
    const ids = new Set<string>([orchCliFor(this.agentSel.value).id]);
    for (const rc of this.roleControls) ids.add(orchCliFor(rc.cli.value).id);
    return [...ids];
  }

  /** Inline warning when a selected agent's CLI isn't on PATH. In orchestrator
   *  mode every role's CLI is checked; the first missing one is surfaced.
   *  Terminals have no CLI, so the warning is cleared. */
  private updateAgentWarning(): void {
    // The SSH kind sits with terminal/content here: its warnings are its own
    // section's (`updateSshWarning`), and probing this machine's PATH for a CLI
    // that will run on another machine would report a fact about the wrong host.
    // `quick` (#3679) too: the Agent picker this warning sits under is hidden,
    // and each step's CLI is probed at submit, where a missing one is refused.
    if (this.kind === "terminal" || this.kind === "ssh" || this.kind === "quick" || isContentKind(this.kind)) {
      this.agentWarn.classList.remove("visible"); // no CLI involved — nothing to warn about
      return;
    }
    if (this.kind === "orchestrator") {
      const ids = this.orchProgramsToCheck();
      void Promise.all(ids.map((id) => this.probe(id).then((p) => ({ id, p })))).then((results) => {
        if (this.kind !== "orchestrator") return; // kind changed under us
        const missing = results.find(({ p }) => !p.available);
        if (!missing) {
          this.agentWarn.classList.remove("visible");
        } else {
          this.agentWarn.textContent = `⚠ ${missing.p.error ?? `'${missing.id}' was not found on PATH`}`;
          this.agentWarn.classList.add("visible");
        }
      });
      return;
    }
    const program = this.currentProgram();
    if (!program) {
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
      this.worktreeInput.value.trim() || basename(this.repoPicker.value.trim()) || "home";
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
    const outcome = await this.sshProfiles.write(profile);
    if (outcome !== "saved") return;
    // Keep the display snapshot in step, so a form left open after a launch
    // offers the connection it just saved. `reopenAfterLaunchFailure` is the
    // path that reaches this: the human saves a connection, the downstream
    // launch throws, and the still-mounted form comes back — with the new
    // connection in the picker, which is what makes this sentence true rather
    // than merely intended (#1358 review N1). The repaint is required for that:
    // the `sshLoad` memo has long since resolved, so nothing else rebuilds the
    // element.
    //
    // Copied in, like the store does — `sshKnown` is display-only and provably
    // cannot reach disk, but keeping one side holding the caller's object is
    // how the two drift apart.
    const taken: SshProfile = { ...profile, extraArgs: [...profile.extraArgs] };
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
      // sees. Declared here rather than only at submit because `refreshRoster`
      // below already reads the repo, and because the pick IS the gesture — a
      // path the human then edits away simply leaves a declared root nothing
      // uses, which costs nothing locally (the webview may declare anything).
      await admitRoot(picked);
      // #2010: recorded like a launch, for the same reason — the pick IS the
      // gesture. A path browsed to once is exactly the one the next pane wants
      // offered without browsing again.
      this.repoPicker.value = picked;
      addRecentRepo(picked);
      this.updateName();
      this.refreshRoster();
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

  private async submit(): Promise<void> {
    // Re-entrancy guard FIRST — before any await — so a double-click / Enter
    // auto-repeat / impatient second click during the probe/launch gaps can't
    // run a second submit and duplicate the launch (rev-74 HIGH-1). A validation
    // error releases it (retry allowed); a fired result finishes it (one-shot).
    if (!this.latch.begin()) return;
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
      // #887 S3. Order matters and is the whole of this arm:
      //  1. resolve the LOCAL ssh client — no client, no launch, said once and
      //     legibly instead of a pane that flashes an error and dies;
      //  2. mint a session id, but only for a CLI whose identity travels on the
      //     command line (claude) — see `sshMintsSessionId`;
      //  3. compose the argv, catching the one class of refusal the builder
      //     raises (a remote-command token cmd.exe cannot be handed safely,
      //     which is a fixable data problem, not a bug);
      //  4. save the connection, best-effort;
      //  5. load the key into the user's own ssh-agent when a Key passphrase
      //     was typed (#2368 slice A) — a refusal there ends the launch.
      this.setBusy(true, "Connecting…");
      const program = await this.resolveSshProgram();
      if (!program) {
        this.showError(SSH_NO_CLIENT);
        this.setBusy(false);
        this.latch.release();
        return;
      }
      // Web Crypto, NOT a getrandom crate — constraint 2 governs the src-tauri
      // dependency graph, not the webview (same call the agent path makes).
      const sessionId = sshMintsSessionId(plan.profile.defaultCli) ? crypto.randomUUID() : undefined;
      let argv: string[];
      try {
        argv = sshLaunchArgv(program, plan.profile, sessionId ?? null);
      } catch (err) {
        this.showError(String(err instanceof Error ? err.message : err));
        this.sshRemoteCwdInput.focus();
        this.setBusy(false);
        this.latch.release();
        return;
      }
      await this.persistSshProfile(plan.profile);
      // 5. #2368 slice A — load the key into the user's OWN ssh-agent, once,
      //    before anything spawns. Read and CLEARED in one statement: from here
      //    on the only copy orrerix holds is this local, which dies with the
      //    call. It is deliberately not on `plan`, on `PaneSetupInput`, or on
      //    the `fire()` payload — those types have no field for it, which is
      //    what makes "the passphrase cannot reach a pane" structural rather
      //    than a habit.
      //
      //    A refusal ends the launch: no pane is spawned. That is the point —
      //    a wrong passphrase can never hang a pane because it never reaches
      //    one, and the message says how to get in anyway (blank the field and
      //    let ssh ask inside the pane, which is the pre-#2368 path).
      const passphrase = this.sshPassphraseInput.value;
      this.sshPassphraseInput.value = "";
      if (
        sshPassphraseGate({ identityFile: plan.profile.identityFile, passphrase }) === "add"
      ) {
        let refusal: string | null;
        try {
          refusal = sshAddRefusal(
            await sshAddIdentity(program, plan.profile.identityFile ?? "", passphrase)
          );
        } catch (err) {
          // The command itself could not run. Same shape as a refusal: say so,
          // spawn nothing, and leave the blank-field escape open.
          refusal = sshAddRefusal({
            kind: "failed",
            detail: String(err instanceof Error ? err.message : err),
          });
        }
        if (refusal) {
          this.showError(refusal);
          this.sshPassphraseInput.focus();
          this.setBusy(false);
          this.latch.release();
          return;
        }
      }
      this.fire({
        kind: "ssh",
        name: plan.name,
        argv,
        profileId: plan.profile.id,
        defaultCli: plan.profile.defaultCli,
        sessionId,
      });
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

    if (plan.kind === "files" || plan.kind === "editor" || plan.kind === "workflow") {
      // The root must really be there. A terminal or agent in a bad cwd at least
      // fails loudly in its own output; a content pane would just render an empty
      // tree with no explanation — so probe first and bounce the user back to the
      // field with an inline error, exactly like a missing CLI (#214).
      //
      // The workflow pane (#222) probes the same way and no further: the workflow file
      // NOT existing is the normal way to start (the pane offers to create it), so probing
      // for the file would turn "you don't have a workflow yet" into "this pane refuses to
      // open" — which is the one thing a config editor must never do.
      this.setBusy(true, "Opening…");
      // #1042: declare before probing — `ftRootIsDir` is an `ft_list_dir` call,
      // which slice C root-scopes, so an undeclared root would read back here as
      // "folder not found" (see `openWorkflowPane`).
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
    // pane just flashes the shell's error and dies. In orchestrator mode every
    // role can run a different CLI, so check each distinct one.
    if (plan.kind === "quick") {
      // #3679. Everything a quick task sends is decided by `planQuickStart`
      // (pure, tested); this arm only reads the controls, probes the CLIs the
      // steps that are ON will run, and fires. Nothing is started here — the
      // caller starts the run, so a refusal there can re-open this form.
      const quick = planQuickStart(
        this.quick.values({
          repo: plan.repo,
          maxAgents: intVal(this.maxAgentsInput, 3),
          idleKillMinutes: intVal(this.idleKillInput, 0),
          maxSpawnsPerHour: intVal(this.spawnRateInput, 0),
        })
      );
      if (!quick.ok) {
        this.showError(quick.error);
        if (quick.focus === "repo") this.repoPicker.focus();
        else this.quick.focus(quick.focus);
        this.latch.release();
        return;
      }
      this.setBusy(true, "Starting…");
      for (const id of this.quick.programs()) {
        const p = await this.probe(id);
        if (!p.available) {
          this.showError(p.error ?? `'${id}' was not found on PATH.`);
          this.setBusy(false);
          this.latch.release();
          return;
        }
      }
      await admitRoot(plan.repo);
      addRecentRepo(plan.repo);
      this.fire({ kind: "quick", request: quick.request });
      return;
    }

    if (plan.kind === "orchestrator") {
      this.setBusy(true, "Launching…");
      for (const id of this.orchProgramsToCheck()) {
        const p = await this.probe(id);
        if (!p.available) {
          this.showError(p.error ?? `'${id}' was not found on PATH.`);
          this.setBusy(false);
          this.latch.release();
          return;
        }
      }
      // #1042: the group's checkout. The backend declares it again from
      // `create_group` (engine-derived, and the path that also covers a RESUMED
      // group), but declaring it here too is what makes the ordering right —
      // the orchestrator pane's own reads start as soon as the group exists.
      await admitRoot(plan.repo);
      addRecentRepo(plan.repo);
      const groupCli = orchCliFor(this.agentSel.value);
      setDefaultAgent(groupCli.id);
      // One source for what each role will run, knobs included: `rolePicks` is
      // already what the roster preview above consented the human to, and it has
      // already run every knob through `knobValue`. Reading the controls a second
      // time here is how a form comes to send something it never displayed.
      const picks = new Map(this.rolePicks().map((p) => [p.key, p]));
      const role = (key: OrchRole): RolePick => picks.get(key)!;
      const orch = role("orchestrator");
      const worker = role("worker");
      const reviewer = role("reviewer");
      const planner = role("planner");
      // #1689: settle the picker against the repo THIS launch is for before reading a name
      // off it. The paint is debounced and IPC-backed while Enter submits at once, so the
      // held picker can still describe the repo the human just moved off — and the backend
      // parses the name for SHAPE, never for existence, so a stale one is accepted, pinned
      // in `group.json`, and then silently resolved to the built-in roster (rev-std round 1,
      // finding 1). Awaiting here is free for a repo already resolved (`listingFor` memo).
      const workflowPicker = await this.settledWorkflowPicker(plan.repo);
      this.fire({
        kind: "orchestrator",
        config: {
          repo: plan.repo,
          agentCli: groupCli.id,
          orchestratorCli: orch.cli,
          workerCli: worker.cli,
          reviewerCli: reviewer.cli,
          plannerCli: planner.cli,
          maxAgents: intVal(this.maxAgentsInput, 4),
          workerModel: worker.model,
          reviewerModel: reviewer.model,
          orchestratorModel: orch.model,
          plannerModel: planner.model,
          autoOps: this.permsSel.value === "auto",
          idleKillMinutes: intVal(this.idleKillInput, 0),
          watchdogStallMinutes: intVal(this.watchdogInput, 10),
          maxSpawnsPerHour: intVal(this.spawnRateInput, 0),
          autonomyBudgetTokens: Math.max(0, intVal(this.autonomyBudgetInput, 0)),
          // #222. Off = the backend never opens the workflow file. A broken
          // file is deliberately NOT a submit blocker: the backend audits it and
          // falls back to the standard roster, so refusing the launch here would
          // invent a failure mode the engine doesn't have. The roster box has
          // already shown the human every finding.
          advancedOrchestrator: this.advancedInput.checked,
          // #1689: WHICH workflow, read from view state rather than off the `<select>` —
          // see `workflowChoice`. Omitted for `default`, which is the pre-#1689 payload
          // byte for byte and what every repo declaring one workflow sends.
          //
          // Sent even when the picker row is hidden (the toggle is off), because the
          // backend records the name and leaves it inert: turning the toggle on live then
          // comes back to the workflow the human chose rather than to `default`. The name
          // is one THIS repo declares because `settledWorkflowPicker` re-resolved it above
          // — never merely because a repaint happened, which is a weaker claim than it
          // reads and was the defect rev-std round 1 found: a repaint is debounced and a
          // submit is not.
          ...(workflowPicker.selected === DEFAULT_WORKFLOW_NAME
            ? {}
            : { workflow: workflowPicker.selected }),
          // #687. One optional object rather than eight more positional args on a
          // command that already carries eighteen (slice A's wire shape). Every
          // field empty is the pre-#687 payload in effect: the backend reads
          // empty as "no knob", i.e. today's command line byte for byte.
          roleKnobs: {
            orchestratorEffort: orch.effort ?? "",
            orchestratorContext: orch.context ?? "",
            workerEffort: worker.effort ?? "",
            workerContext: worker.context ?? "",
            reviewerEffort: reviewer.effort ?? "",
            reviewerContext: reviewer.context ?? "",
            plannerEffort: planner.effort ?? "",
            plannerContext: planner.context ?? "",
          },
        },
      });
      return;
    }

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

    // #2519. The checkbox's own `change` listener already persisted the value —
    // this is the LAUNCH decision, and it is the pure gate's answer rather than
    // the checkbox's, so a box left ticked from a previous launch cannot mint a
    // group on a form state where the control is hidden or disabled (a custom
    // command, a CLI with no argv MCP seam, a tab that already owns a group).
    // `program` is re-asserted for the type: the gate already required it
    // non-null, and this is what tells the compiler.
    const subagentsGate = subagentsToggleState({
      kind: this.kind,
      program,
      isCustom: plan.isCustom,
      leadCapableCli: isLeadCli(this.agentSel.value),
      // ASKED AT SUBMIT, not read off a field set at construction (B1). This is
      // the reading that decides whether a group is minted, and the tab may have
      // acquired one since this form opened.
      tabOwnsGroup: this.tabOwnsGroup(),
    });
    // The launch decision is `subagentsLaunchDecision` (pure, pinned in
    // `test/autopilot.test.ts`), not a condition spelled out here: a ticked box
    // the live gate now refuses must be REPORTED rather than silently dropped,
    // and that is the rule review round 1 B1 found missing. `program !== null`
    // is re-asserted for the compiler — the gate already required it.
    const decision = subagentsLaunchDecision(subagentsGate, this.subagentsInput.checked);
    const subagentsEnabled = decision.mint && program !== null;
    const subagentsRefused = decision.refusal ?? undefined;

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
      // #2519: one pane for a lead launch, whatever the (disabled) fan-out field
      // says — see `leadLaunchCount`. Clamped here as well as in the DOM because
      // this is the value that decides, and a stale control is not a reason to
      // mint N groups.
      const paneCount = leadLaunchCount(plan.count, subagentsEnabled);
      const specs: AgentLaunchSpec[] = [];
      for (let i = 1; i <= paneCount; i++) {
        let cwd = plan.repo || undefined;
        if (plan.worktree) {
          // Fan out to isolated worktrees: fix-auth → fix-auth-1 … fix-auth-N.
          // Each NEW name is cut from the repo's default branch, fetched fresh
          // from origin (#204) — same fix the orchestration path gets, and the
          // same trap for a human launcher parked on a feature branch. A name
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
        let channelAgent: { agentId: string; canSend: boolean } | undefined;
        // #2519: a LEAD mint REPLACES the solo one rather than joining it. Both
        // append an `--mcp-config` naming loomux's server to the same command
        // line, and two would be two servers and two identities for one pane;
        // the lead's is strictly the larger grant (its group is real, its tools
        // include `spawn_agent`), so where the human asked for both, the lead
        // is what they get. The channel-tools checkbox is not overridden
        // silently — a lead pane HAS `channel_send`/`channel_status`, which is
        // what that toggle is about.
        let lead: { group: string; agentId: string } | undefined;
        let leadError: string | undefined;
        if (subagentsRefused) leadError = subagentsRefused;
        if (subagentsEnabled) {
          try {
            const prepared = await leadPrepare(program, cwd ?? "", name, {
              maxAgents: intVal(this.maxAgentsInput, 4),
              autoOps: false,
              idleKillMinutes: intVal(this.idleKillInput, 0),
              maxSpawnsPerHour: intVal(this.spawnRateInput, 0),
              watchdogStallMinutes: intVal(this.watchdogInput, 10),
            });
            cmd = `${cmd} ${prepared.mcp_args}`;
            lead = { group: prepared.group_id, agentId: prepared.agent_id };
          } catch (err) {
            // NOT best-effort-silent, unlike the solo mint below: the human
            // ticked a box asking for a fleet-capable pane. The pane still
            // opens (they asked for an agent and there is one to give them);
            // what they are not left with is a pane that quietly is not what
            // the box said.
            leadError = String(err);
          }
        }
        if (!lead && !plan.isCustom && channelToolsEnabled && isSoloMcpCli(program)) {
          try {
            const prepared = await soloPrepare(program, cwd ?? "", name);
            if (prepared.mcp_args) cmd = `${cmd} ${prepared.mcp_args}`;
            channelAgent = { agentId: prepared.agent_id, canSend: !prepared.delivery_only };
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
          lead,
          leadError,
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
   *  is also nulled as belt-and-suspenders — but retained so a downstream launch
   *  failure can restore it for a retry (reopenAfterLaunchFailure). */
  private lastSubmitCb: ((result: WelcomeResult) => void) | null = null;
  private fire(result: WelcomeResult): void {
    const cb = this.onSubmit;
    this.lastSubmitCb = cb;
    this.onSubmit = null;
    this.latch.finish();
    cb?.(result);
  }

  /** Re-enable this still-mounted form after the caller failed to act on its
   *  result (#194 P1 debt): a downstream launch (e.g. an orchestrator group)
   *  threw, leaving the welcome form stranded with a disabled "Working…" button.
   *  Surface the error, restore the fire()-cleared callback + latch, and re-enable
   *  submit so the human can fix the cause and retry — instead of a dead form.
   *  Only meaningful while the form is still on screen (the orchestrator path,
   *  which doesn't convert its setup pane until the launch succeeds). */
  reopenAfterLaunchFailure(msg: string): void {
    this.onSubmit = this.lastSubmitCb;
    this.latch.reopen();
    this.setBusy(false);
    this.showError(msg);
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
