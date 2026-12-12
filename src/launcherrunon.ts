// The "Run on" part of the welcome form's Agent kind (#3951): a machine picker and
// the Remote folder field. DOM only; the rules it applies are `runOnFormState` and
// `planRemoteAgent` in remoteagent.ts, which are pure and tested.
//
// "This PC" is the default and means every control of the form works as before. A
// machine from the saved list (the same file the Remote machines dialog edits)
// turns the launch into an SSH pane: see launchssh.ts.

import { manageMachinesButton } from "./machinesdialog";
import { RemoteFolderBrowser } from "./remotefolders";
import type { SshProfile } from "./sshprofile";
import { sshProfilesStore } from "./sshstore";

/** The option value of "This PC". A sentinel that no machine id can equal, since an
 *  id is a UUID. */
const THIS_PC = "";

function el<K extends keyof HTMLElementTagNameMap>(tag: K, className: string, text?: string): HTMLElementTagNameMap[K] {
  const node = document.createElement(tag);
  node.className = className;
  if (text !== undefined) node.textContent = text;
  return node;
}

export interface RunOnContext {
  kind: string;
  custom: boolean;
}

export class RunOnSection {
  readonly el: HTMLElement;
  private readonly sel: HTMLSelectElement;
  private readonly folderInput: HTMLInputElement;
  private readonly folderField: HTMLElement;
  private readonly hint: HTMLElement;
  private readonly browser: RemoteFolderBrowser;
  /** A DISPLAY snapshot: it paints the picker and seeds the folder. A launch never
   *  reads a machine from here — it asks the store (`launchRemoteAgent`). */
  private machines: SshProfile[] = [];

  constructor(
    private readonly context: () => RunOnContext,
    private readonly onChange: () => void
  ) {
    this.sel = el("select", "dlg-select");
    this.sel.addEventListener("change", () => {
      // The folder is the machine's own default until the human types another.
      this.folderInput.value = this.machines.find((m) => m.id === this.sel.value)?.remoteCwd ?? "";
      this.browser.reset();
      this.onChange();
    });
    const manage = manageMachinesButton(() => void this.refresh());
    const row = el("div", "dlg-row");
    row.append(this.sel, manage);

    const label = el("div", "dlg-label", "Run on");
    this.hint = el(
      "div",
      "dlg-hint",
      "Starts the agent on that machine over ssh. The model, permission and autopilot flags go with it. " +
        "Worktrees, channel tools and subagents stay on this PC. Copilot with Autopilot asks you to " +
        "confirm in the pane."
    );
    this.hint.hidden = true;
    const runOn = el("div", "dlg-field");
    runOn.append(label, row, this.hint);

    this.folderInput = el("input", "dlg-input");
    this.folderInput.placeholder = "folder on the remote machine — blank for where ssh lands";
    this.folderInput.spellcheck = false;
    this.browser = new RemoteFolderBrowser(this.folderInput, () => this.machineId);
    this.folderField = el("div", "dlg-field");
    this.folderField.append(el("div", "dlg-label", "Remote folder"), this.folderInput, this.browser.list);
    this.folderField.hidden = true;

    this.el = el("div", "runon-section");
    this.el.append(runOn, this.folderField);
    this.paint();
    void this.refresh();
  }

  /** The id of the picked machine, or null for "This PC" — and null whenever the
   *  form is not on a built-in Agent, where the control does not apply. */
  get machineId(): string | null {
    const { kind, custom } = this.context();
    return kind === "agent" && !custom && this.sel.value !== THIS_PC ? this.sel.value : null;
  }

  /** The picked machine as last painted, for display (its name). Null with the id. */
  picked(): SshProfile | null {
    const id = this.machineId;
    return this.machines.find((m) => m.id === id) ?? null;
  }

  /** The Remote folder as typed. */
  get folder(): string {
    return this.folderInput.value;
  }

  focusFolder(): void {
    this.folderInput.focus();
  }

  /** Show the section only where it applies, and the folder only with a machine. */
  sync(): void {
    const { kind, custom } = this.context();
    this.el.hidden = !(kind === "agent" && !custom);
    const picked = this.machineId !== null;
    this.hint.hidden = !picked;
    this.folderField.hidden = !picked;
  }

  /** Re-read the machines from the shared store and repaint, keeping the pick when
   *  that machine still exists. An unreadable file leaves the picker as it was. */
  async refresh(): Promise<void> {
    const store = await sshProfilesStore.read();
    if (!store) return;
    this.machines = store.profiles;
    const before = this.sel.value;
    this.paint();
    if (this.sel.value === before) return;
    // The picked machine was deleted: back to "This PC", with its folder cleared.
    this.folderInput.value = "";
    this.browser.reset();
    this.onChange();
  }

  private paint(): void {
    const keep = this.sel.value;
    this.sel.replaceChildren(
      new Option("This PC", THIS_PC),
      ...this.machines.map((m) => new Option(`${m.name} — ${m.destination}`, m.id))
    );
    this.sel.value = this.machines.some((m) => m.id === keep) ? keep : THIS_PC;
  }
}
