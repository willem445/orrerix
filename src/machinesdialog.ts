// The Remote machines dialog (#3950, step 1 of the remote-agent-panes epic #3949):
// list, add, edit and delete the machines an SSH pane can open on, and test one's
// connection. A "machine" IS a saved SSH profile — this dialog edits
// `sshprofiles.json` through the one shared `SshProfilesStore` and invents no
// store of its own (docs/design/remote-agent-panes.md).
//
// CONSTRAINT 1. It is an OVERLAY — `.launcher-overlay` over the whole window, on
// the same `.agent-dialog` / `.dlg-*` kit `modal.ts` and `notesdialog.ts` use. It
// is never an in-flow element and never resizes a pane.
//
// There is no Settings UI in this app (`settings.ts` is config-file-only by
// design), so this is a focused dialog and not a settings page: it does one job.
//
// THE UNSUBMITTED DRAFT LIVES IN THE VIEW, NEVER IN ITS DOM (`machinesmodel.ts`).
// The form is rebuilt from `drafts` every time it is shown, and every keystroke
// writes back to `drafts`, so closing the dialog, a failed save, or a re-render
// cannot eat what the human was typing. `drafts` is module-level for the same
// reason `notesdialog.ts`'s is: reopening hands the text back.
//
// NOTHING SECRET. A machine holds no password, passphrase or key (see
// `sshprofile.ts`), and the connection test runs ssh with `BatchMode=yes`, so it
// cannot answer a prompt for one either. Nothing here is written to a log.

import { AGENTS } from "./agents";
import {
  MACHINE_TEXT_FIELDS,
  MachineDrafts,
  NEW_MACHINE_KEY,
  classifySshTest,
  emptyMachineDraft,
  machineDraftFromProfile,
  machineDraftIsPristine,
  machineFromDraft,
  machineSubtitle,
  machineTestArgs,
  machineWriteFeedback,
  keepaliveHint,
  type MachineDraft,
  type MachineTextField,
} from "./machinesmodel";
import { sshTestConnection } from "./pty";
import { resetProbe } from "./proberesets";
import { keptSessionsOnMachine, livePanesOnMachine, readMachineStatus, startMachine, stopMachine } from "./machinepower";
import {
  argvToText,
  fillPlaceholders,
  placeholderValueError,
  statusChipText,
  stopQuestionText,
  type MachineStatus,
} from "./machinepowermodel";
import { MACHINE_PRESETS, PLACEHOLDER_LABELS, presetById, type PlaceholderName } from "./machinepresets";
import {
  MAX_IDLE_STOP_MINUTES,
  MAX_KEEPALIVE_SECONDS,
  MIN_IDLE_STOP_MINUTES,
  MAX_SSH_PORT,
  MIN_KEEPALIVE_SECONDS,
  MIN_SSH_PORT,
  REMOTE_SHELLS,
  type SshProfile,
} from "./sshprofile";
import { sshProfilesStore } from "./sshstore";

/** The unsubmitted drafts — module-level, so a reopen hands the text back. */
const drafts = new MachineDrafts();

/** What the human typed for a preset's placeholders, per form. Kept beside the drafts for
 *  the same reason, and NOT saved: only the filled commands reach the profile. */
const presetValues = new Map<string, Partial<Record<PlaceholderName, string>>>();

type View = { mode: "list" } | { mode: "edit"; key: string };

/** The state of one machine's connection test, as the row or form shows it. */
interface TestStatus {
  state: "busy" | "ok" | "bad";
  text: string;
}

const el = <K extends keyof HTMLElementTagNameMap>(tag: K, cls = "", text?: string): HTMLElementTagNameMap[K] => {
  const e = document.createElement(tag);
  if (cls) e.className = cls;
  if (text !== undefined) e.textContent = text;
  return e;
};

function field(label: string, control: HTMLElement, hint?: string): HTMLElement {
  const wrap = el("div", "dlg-field");
  const lab = el("div", "dlg-label", label);
  if (hint) lab.appendChild(el("span", "opt", ` — ${hint}`));
  wrap.append(lab, control);
  return wrap;
}

function row(...fields: HTMLElement[]): HTMLElement {
  const r = el("div", "dlg-row");
  r.append(...fields);
  return r;
}

function textInput(placeholder: string): HTMLInputElement {
  const input = el("input", "dlg-input");
  input.placeholder = placeholder;
  input.spellcheck = false;
  return input;
}

function numInput(placeholder: string, min: number, max: number): HTMLInputElement {
  const input = textInput(placeholder);
  input.type = "number";
  input.min = String(min);
  input.max = String(max);
  input.className = "dlg-input dlg-num";
  return input;
}

/** The launcher's **Manage machines…** button: opens the dialog, then calls `onClosed`
 *  so the launcher can re-read what the dialog changed. */
export function manageMachinesButton(onClosed: () => void): HTMLButtonElement {
  const btn = el("button", "dlg-btn machines-manage", "Manage machines…");
  btn.type = "button";
  btn.title = "Add, edit, delete and test the machines you connect to";
  btn.addEventListener("click", () => void openMachinesDialog().then(onClosed));
  return btn;
}

/** Open the dialog from an existing button — the top bar's. */
export function bindMachinesButton(btn: HTMLElement, onClosed: () => void): void {
  btn.addEventListener("click", () => void openMachinesDialog().then(onClosed));
}

/** Open the dialog. Resolves when it closes, so the caller can refresh whatever
 *  lists machines (the launcher's connection picker). */
export function openMachinesDialog(): Promise<void> {
  return new Promise<void>((resolve) => {
    let settled = false;
    /** `null` until the file has been read — and again after a read that FAILED,
     *  which must not read as "you have no machines". */
    let machines: SshProfile[] | null = null;
    let loadFailed = false;
    let view: View = { mode: "list" };
    /** The id a NEW machine will be saved under: minted once per dialog, so a
     *  validation bounce and its retry save one machine, not two. */
    let newId = crypto.randomUUID();
    let confirmingDelete: string | null = null;
    let saving = false;
    let notice = "";
    const tests = new Map<string, TestStatus>();
    /** Machine power (#3952): each machine's last status, the line a Start or Stop left,
     *  and the machine whose Stop is waiting for a yes (it has panes open). */
    const power = new Map<string, MachineStatus | "checking">();
    const powerNotes = new Map<string, TestStatus>();
    let confirmingStop: string | null = null;
    /** Painters for a form's live parts, set while the edit view is shown. */
    let paintFormStatus: ((key: string) => void) | null = null;

    const overlay = el("div", "launcher-overlay visible");
    const dlg = el("div", "agent-dialog machines-dialog");
    overlay.appendChild(dlg);

    const close = (): void => {
      if (settled) return;
      settled = true;
      overlay.remove();
      document.removeEventListener("keydown", onDocKey, true);
      resolve();
    };

    const refresh = async (): Promise<void> => {
      const store = await sshProfilesStore.read();
      loadFailed = store === null;
      if (store) {
        machines = store.profiles;
        drafts.prune(machines.map((m) => m.id));
      }
    };

    // ---------- connection test ----------

    const runTest = async (profile: SshProfile, key: string): Promise<void> => {
      if (tests.get(key)?.state === "busy") return;
      let args: string[];
      try {
        args = machineTestArgs(profile);
      } catch (err) {
        // `buildSshArgv` refuses a value it cannot build safely; say so rather
        // than spawning anything.
        tests.set(key, { state: "bad", text: err instanceof Error ? err.message : String(err) });
        paint(key);
        return;
      }
      resetProbe(profile.id); // testing a machine is a human acting on it (#3953)
      tests.set(key, { state: "busy", text: "Testing… (up to 20 seconds)" });
      paint(key);
      let verdictText: string;
      let ok = false;
      try {
        const verdict = classifySshTest(await sshTestConnection(args));
        verdictText = verdict.message;
        ok = verdict.ok;
      } catch (err) {
        verdictText = classifySshTest({
          kind: "failed",
          detail: err instanceof Error ? err.message : String(err),
        }).message;
      }
      tests.set(key, { state: ok ? "ok" : "bad", text: verdictText });
      if (!settled) paint(key);
    };

    /** Repaint what shows `key`'s test: the form's status line when that form is
     *  open (rebuilding it would be harmless — the draft is held — but would drop
     *  focus), otherwise the whole list. */
    const paint = (key: string): void => {
      if (view.mode === "edit" && paintFormStatus) paintFormStatus(key);
      else if (view.mode === "list") render();
    };

    const statusLine = (status: TestStatus | undefined): HTMLElement => {
      const line = el("div", `machines-status ${status ? status.state : ""}`, status?.text ?? "");
      line.hidden = !status;
      // A screen reader hears the verdict arrive.
      line.setAttribute("role", "status");
      return line;
    };

    // ---------- machine power ----------

    const refreshStatus = async (m: SshProfile): Promise<void> => {
      if (!m.powerStatus || power.get(m.id) === "checking") return;
      power.set(m.id, "checking");
      if (!settled) paint(m.id);
      const status = await readMachineStatus(m);
      power.set(m.id, status);
      if (!settled) paint(m.id);
    };

    const runPower = async (m: SshProfile, verb: "start" | "stop"): Promise<void> => {
      confirmingStop = null;
      powerNotes.set(m.id, { state: "busy", text: verb === "start" ? "Starting…" : "Stopping…" });
      paint(m.id);
      const outcome = await (verb === "start" ? startMachine(m) : stopMachine(m));
      powerNotes.set(m.id, { state: outcome.ok ? "ok" : "bad", text: outcome.message });
      if (!settled) paint(m.id);
      if (outcome.ok) await refreshStatus(m);
    };

    /** Stop asks first when panes are open on the machine (they lose their connection), or
     *  when a kept agent session may run on it (it stops with the machine, #3980). */
    const askOrStop = (m: SshProfile): void => {
      if (livePanesOnMachine(m.id) > 0 || keptSessionsOnMachine(m.id) > 0) {
        confirmingStop = m.id;
        render();
      } else {
        void runPower(m, "stop");
      }
    };

    const powerChip = (m: SshProfile): HTMLElement => {
      const state = power.get(m.id) ?? "unknown";
      const chip = el("button", `machines-chip ${state}`, statusChipText(state));
      chip.title = m.powerStatus ? "Check the status again" : "This machine has no status command";
      chip.disabled = !m.powerStatus || state === "checking";
      chip.addEventListener("click", () => void refreshStatus(m));
      return chip;
    };

    const powerButtons = (m: SshProfile): HTMLElement[] => {
      const state = power.get(m.id) ?? "unknown";
      const working = powerNotes.get(m.id)?.state === "busy" || state === "checking";
      const buttons: HTMLElement[] = [];
      if (m.powerStart && state !== "running" && state !== "starting") {
        const start = el("button", "dlg-btn", "Start");
        start.disabled = working;
        start.addEventListener("click", () => void runPower(m, "start"));
        buttons.push(start);
      }
      if (m.powerStop && state !== "stopped" && state !== "stopping") {
        const stop = el("button", "dlg-btn", "Stop");
        stop.title = "Run this machine's stop command";
        stop.disabled = working;
        stop.addEventListener("click", () => askOrStop(m));
        buttons.push(stop);
      }
      return buttons;
    };

    // ---------- list view ----------

    const renderList = (): void => {
      const head = el("h2", "", "Remote machines");
      const hint = el(
        "div",
        "dlg-hint",
        "A machine is a saved SSH connection. Orrerix stores no password or key — " +
          "your own ssh config and ssh-agent log you in."
      );
      dlg.append(head, hint);

      if (notice) {
        const n = el("div", "dlg-error visible", notice);
        dlg.appendChild(n);
      }

      const list = el("div", "machines-list");
      if (machines === null) {
        list.appendChild(
          el(
            "div",
            "machines-empty",
            loadFailed
              ? "Could not read your saved machines. Nothing is changed. Use Retry."
              : "Reading your saved machines…"
          )
        );
      } else if (machines.length === 0 && !drafts.has(NEW_MACHINE_KEY)) {
        list.appendChild(
          el(
            "div",
            "machines-empty",
            "No machines yet. Add one to open agent panes on another computer over SSH."
          )
        );
      }
      for (const m of machines ?? []) list.appendChild(renderRow(m));
      dlg.appendChild(list);

      const actions = el("div", "dlg-actions");
      const closeBtn = el("button", "dlg-btn", "Close");
      closeBtn.addEventListener("click", close);
      actions.appendChild(closeBtn);
      if (machines === null && loadFailed) {
        const retry = el("button", "dlg-btn", "Retry");
        retry.addEventListener("click", () => void refresh().then(render));
        actions.appendChild(retry);
      }
      const add = el("button", "dlg-btn primary", drafts.has(NEW_MACHINE_KEY) ? "Continue new machine" : "Add machine");
      add.disabled = machines === null;
      add.addEventListener("click", () => {
        notice = "";
        view = { mode: "edit", key: NEW_MACHINE_KEY };
        render();
      });
      actions.appendChild(add);
      dlg.appendChild(actions);
    };

    const renderRow = (m: SshProfile): HTMLElement => {
      const r = el("div", "machines-row");
      const info = el("div", "machines-info");
      const name = el("div", "machines-name", m.name);
      if (drafts.has(m.id)) name.appendChild(el("span", "machines-tag", "unsaved edits"));
      if (m.powerStatus || m.powerStart || m.powerStop) name.appendChild(powerChip(m));
      info.append(name, el("div", "machines-sub", machineSubtitle(m)));
      r.appendChild(info);

      const actions = el("div", "machines-actions");
      if (confirmingDelete === m.id) {
        // Asked IN the dialog: a second overlay over an overlay would fight the
        // Escape handling, and the question is about this very row.
        actions.appendChild(el("span", "machines-ask", `Delete “${m.name}”?`));
        const yes = el("button", "dlg-btn danger", "Delete");
        yes.addEventListener("click", () => void deleteMachine(m));
        const no = el("button", "dlg-btn", "Keep");
        no.addEventListener("click", () => {
          confirmingDelete = null;
          render();
        });
        actions.append(yes, no);
      } else if (confirmingStop === m.id) {
        actions.appendChild(
          el("span", "machines-ask", stopQuestionText(m.name, livePanesOnMachine(m.id), keptSessionsOnMachine(m.id)))
        );
        const yes = el("button", "dlg-btn danger", "Stop machine");
        yes.addEventListener("click", () => void runPower(m, "stop"));
        const no = el("button", "dlg-btn", "Keep running");
        no.addEventListener("click", () => {
          confirmingStop = null;
          render();
        });
        actions.append(yes, no);
      } else {
        const test = el("button", "dlg-btn", "Test");
        test.title = "Connect once, without a prompt, and report what happened";
        test.disabled = tests.get(m.id)?.state === "busy";
        test.addEventListener("click", () => void runTest(m, m.id));
        const edit = el("button", "dlg-btn", "Edit");
        edit.addEventListener("click", () => {
          notice = "";
          view = { mode: "edit", key: m.id };
          render();
        });
        const del = el("button", "dlg-btn", "Delete");
        del.addEventListener("click", () => {
          confirmingDelete = m.id;
          render();
        });
        actions.append(...powerButtons(m), test, edit, del);
      }
      r.appendChild(actions);
      const status = tests.get(m.id);
      if (status) r.appendChild(statusLine(status));
      const note = powerNotes.get(m.id);
      if (note) r.appendChild(statusLine(note));
      return r;
    };

    const deleteMachine = async (m: SshProfile): Promise<void> => {
      confirmingDelete = null;
      const outcome = await sshProfilesStore.remove(m.id).catch(() => "threw" as const);
      const message = machineWriteFeedback(outcome);
      notice = message ?? "";
      if (message === null) {
        drafts.clear(m.id);
        tests.delete(m.id);
        power.delete(m.id);
        powerNotes.delete(m.id);
      }
      await refresh();
      if (!settled) render();
    };

    // ---------- edit view ----------

    const cliSelect = (current: string): HTMLSelectElement => {
      const sel = el("select", "dlg-select");
      const add = (value: string, label: string): void => {
        const o = el("option", "", label);
        o.value = value;
        sel.appendChild(o);
      };
      add("", "None — a plain login shell");
      for (const a of AGENTS.filter((x) => x.id !== "custom")) add(a.id, a.label);
      // A CLI this build does not know survives a round trip, the way the
      // launcher's picker keeps one (`setSshCli`).
      if (current && !Array.from(sel.options).some((o) => o.value === current)) {
        add(current, `${current} — not a CLI orrerix knows`);
      }
      sel.value = current;
      return sel;
    };

    /** The Power section of the form: a preset, the values it asks for, the four commands
     *  and the idle limit. A preset only FILLS the command fields; they stay editable and
     *  are what gets saved. The values typed for it are not part of the draft. */
    const renderPower = (
      key: string,
      inputs: Record<MachineTextField, HTMLInputElement | HTMLSelectElement>,
      initial: MachineDraft
    ): HTMLElement => {
      const box = el("details", "machines-power");
      box.open = initial.powerStart !== "" || initial.powerStop !== "" || initial.powerStatus !== "" ||
        initial.resolveHost !== "" || initial.idleStopMinutes !== "" || initial.powerPreset !== "";
      box.appendChild(el("summary", "", "Power — start, stop and idle timeout"));
      box.appendChild(
        el(
          "div",
          "dlg-hint",
          "These commands run on this PC, not on the machine. A launch or Reconnect starts a stopped " +
            "machine first. Orrerix stores no cloud sign-in: the cloud CLI uses its own."
        )
      );
      const fill = el("div", "machines-fill");
      const note = el("div", "dlg-hint");
      const painted = (): void => {
        fill.replaceChildren();
        const preset = presetById(inputs.powerPreset.value);
        note.textContent = preset ? preset.note : "";
        if (!preset) return;
        const values = presetValues.get(key) ?? {};
        presetValues.set(key, values);
        const fields: HTMLElement[] = [];
        for (const name of preset.placeholders) {
          const input = textInput(PLACEHOLDER_LABELS[name]);
          input.value = values[name] ?? "";
          input.addEventListener("input", () => {
            values[name] = input.value;
          });
          fields.push(field(PLACEHOLDER_LABELS[name], input));
        }
        const fillBtn = el("button", "dlg-btn", "Fill the commands");
        fillBtn.type = "button";
        fillBtn.title = "Replace the four commands with this preset, using the values above";
        fillBtn.addEventListener("click", () => {
          for (const name of preset.placeholders) {
            const bad = placeholderValueError(values[name] ?? "");
            if (bad) {
              note.textContent = `${PLACEHOLDER_LABELS[name]}: ${bad}`;
              return;
            }
          }
          const set = (k: "powerStart" | "powerStop" | "powerStatus" | "resolveHost", argv: readonly string[] | null): void => {
            inputs[k].value = argv ? argvToText(fillPlaceholders(argv, values)) : "";
            inputs[k].dispatchEvent(new Event("input"));
          };
          set("powerStart", preset.start);
          set("powerStop", preset.stop);
          set("powerStatus", preset.status);
          set("resolveHost", preset.resolveHost);
          note.textContent = preset.note;
        });
        fill.append(...fields, fillBtn);
      };
      inputs.powerPreset.addEventListener("change", painted);
      painted();
      box.append(
        field("Preset", inputs.powerPreset, "fills the commands below; you can edit them"),
        note,
        fill,
        field("Start command", inputs.powerStart, "runs when you launch on a stopped machine, or click Start"),
        field("Stop command", inputs.powerStop, "runs when you click Stop"),
        field("Status command", inputs.powerStatus, "its last line says running, stopped, …"),
        field("Resolve-host command", inputs.resolveHost, "for a machine whose address changes when it starts"),
        field("Stop after idle (minutes)", inputs.idleStopMinutes, "blank = only when you click Stop")
      );
      return box;
    };

    const presetSelect = (current: string): HTMLSelectElement => {
      const sel = el("select", "dlg-select");
      const add = (value: string, label: string): void => {
        const o = el("option", "", label);
        o.value = value;
        sel.appendChild(o);
      };
      add("", "Custom — type the commands");
      for (const p of MACHINE_PRESETS) add(p.id, p.label);
      if (current && !presetById(current)) add(current, `${current} — not a preset orrerix knows`);
      sel.value = current;
      return sel;
    };

    const renderEdit = (key: string): void => {
      const saved = key === NEW_MACHINE_KEY ? null : (machines ?? []).find((m) => m.id === key) ?? null;
      if (key !== NEW_MACHINE_KEY && !saved) {
        // The machine vanished (deleted elsewhere): nothing to edit.
        view = { mode: "list" };
        render();
        return;
      }
      const id = saved ? saved.id : newId;
      const seed: MachineDraft = saved ? machineDraftFromProfile(saved) : emptyMachineDraft();
      const initial = drafts.get(key, seed);

      const back = el("button", "machines-back", "← Machines");
      back.title = "Back to the list — what you typed is kept";
      const head = el("h2", "", saved ? `Edit ${saved.name}` : "Add a machine");
      const topRow = el("div", "machines-top");
      topRow.append(back, head);

      const inputs: Record<MachineTextField, HTMLInputElement | HTMLSelectElement> = {
        name: textInput("e.g. build box"),
        destination: textInput("user@host, host, or an ssh_config alias — required"),
        port: numInput("22", MIN_SSH_PORT, MAX_SSH_PORT),
        identityFile: textInput("path to a private key — optional"),
        proxyJump: textInput("e.g. bastion.example.net — optional"),
        remoteShell: (() => {
          const sel = el("select", "dlg-select");
          for (const s of REMOTE_SHELLS) {
            const o = el("option", "", s === "posix" ? "POSIX (Linux, macOS, WSL)" : "cmd.exe (Windows)");
            o.value = s;
            sel.appendChild(o);
          }
          return sel;
        })(),
        keepaliveSeconds: numInput("off", MIN_KEEPALIVE_SECONDS, MAX_KEEPALIVE_SECONDS),
        extraArgs: textInput("e.g. -o StrictHostKeyChecking=ask"),
        remoteCwd: textInput("a folder on the remote machine — optional"),
        defaultCli: cliSelect(initial.defaultCli),
        powerPreset: presetSelect(initial.powerPreset),
        powerStart: textInput("e.g. aws ec2 start-instances --instance-ids i-0123"),
        powerStop: textInput("e.g. aws ec2 stop-instances --instance-ids i-0123"),
        powerStatus: textInput("prints running, stopped, … — optional"),
        resolveHost: textInput("prints the current host — optional"),
        idleStopMinutes: numInput("never", MIN_IDLE_STOP_MINUTES, MAX_IDLE_STOP_MINUTES),
      };
      for (const k of MACHINE_TEXT_FIELDS) inputs[k].value = initial[k];
      // The keep switch (#3980) is the one checkbox. Its state lives in the draft like
      // every field, and the element is a view of it.
      const keepBox = el("input", "dlg-check");
      keepBox.type = "checkbox";
      keepBox.checked = initial.keepSessions;
      const keepLabel = el("label", "dlg-toggle") as HTMLLabelElement;
      keepLabel.title =
        "Run a remote agent inside a tmux session on the machine (tmux 3.0 or later), so it keeps working " +
        "when the connection drops. Closing the pane ends the session; closing Orrerix does not.";
      keepLabel.append(keepBox, el("span", "", "Keep agents running when the connection drops"));
      const keepHint = el("div", "dlg-hint");

      const collect = (): MachineDraft => {
        const d = emptyMachineDraft();
        for (const k of MACHINE_TEXT_FIELDS) (d as unknown as Record<string, string>)[k] = inputs[k].value;
        d.keepSessions = keepBox.checked;
        return d;
      };
      const paintKeepHint = (): void => {
        const text = keepaliveHint(collect());
        keepHint.textContent = text;
        keepHint.hidden = !text;
      };
      paintKeepHint();
      const focusField = (k: keyof MachineDraft): void => (k === "keepSessions" ? keepBox : inputs[k]).focus();
      const powerBox = renderPower(key, inputs, initial);
      const error = el("div", "dlg-error");
      const showError = (text: string): void => {
        error.textContent = text;
        error.classList.toggle("visible", !!text);
      };
      const status = statusLine(tests.get(key));
      paintFormStatus = (k) => {
        if (k !== key) return;
        const s = tests.get(k);
        status.hidden = !s;
        status.className = `machines-status ${s ? s.state : ""}`;
        status.textContent = s?.text ?? "";
        testBtn.disabled = s?.state === "busy";
      };

      /** Write the form back to the draft book on every keystroke. */
      const remember = (): void => drafts.set(key, collect(), seed);
      for (const k of MACHINE_TEXT_FIELDS) {
        inputs[k].addEventListener("input", remember);
        inputs[k].addEventListener("change", remember);
      }
      keepBox.addEventListener("change", remember);
      for (const target of [inputs.keepaliveSeconds, inputs.remoteShell, keepBox]) {
        target.addEventListener("input", paintKeepHint);
        target.addEventListener("change", paintKeepHint);
      }

      const testBtn = el("button", "dlg-btn", "Test connection");
      testBtn.title = "Connect once without a prompt — nothing is saved";
      testBtn.disabled = tests.get(key)?.state === "busy";
      testBtn.addEventListener("click", () => {
        const built = machineFromDraft(id, collect());
        if (!built.ok) {
          showError(built.error);
          focusField(built.field);
          return;
        }
        showError("");
        void runTest(built.profile, key);
      });

      const discard = el("button", "dlg-btn", "Discard changes");
      discard.disabled = machineDraftIsPristine(collect(), seed);
      const saveBtn = el("button", "dlg-btn primary", saved ? "Save" : "Add machine");
      // Keeps the discard button honest as the human types.
      const syncDiscard = (): void => {
        discard.disabled = machineDraftIsPristine(collect(), seed);
      };
      for (const k of MACHINE_TEXT_FIELDS) {
        inputs[k].addEventListener("input", syncDiscard);
        inputs[k].addEventListener("change", syncDiscard);
      }
      keepBox.addEventListener("change", syncDiscard);

      const leave = (): void => {
        paintFormStatus = null;
        view = { mode: "list" };
        render();
      };
      back.addEventListener("click", leave);
      discard.addEventListener("click", () => {
        drafts.clear(key);
        if (key === NEW_MACHINE_KEY) newId = crypto.randomUUID();
        leave();
      });

      /** The ONE save path — the button and the Enter key both come here, so the
       *  draft is cleared (or kept) the same way on either. */
      const submit = async (): Promise<void> => {
        if (saving) return;
        const built = machineFromDraft(id, collect());
        if (!built.ok) {
          showError(built.error);
          focusField(built.field);
          return;
        }
        saving = true;
        saveBtn.disabled = true;
        showError("");
        const outcome = await sshProfilesStore.write(built.profile).catch(() => "threw" as const);
        saving = false;
        if (settled) return;
        const message = machineWriteFeedback(outcome);
        if (message !== null) {
          // The draft stays: a failed save must not cost the human their text.
          saveBtn.disabled = false;
          showError(message);
          return;
        }
        drafts.clear(key);
        resetProbe(built.profile.id); // an edit is a human acting on the machine (#3953)
        if (key === NEW_MACHINE_KEY) newId = crypto.randomUUID();
        await refresh();
        if (settled) return;
        notice = "";
        leave();
      };
      saveBtn.addEventListener("click", () => void submit());
      for (const k of MACHINE_TEXT_FIELDS) {
        inputs[k].addEventListener("keydown", (e) => {
          const ke = e as KeyboardEvent;
          if (ke.key === "Enter" && inputs[k].tagName === "INPUT") {
            ke.preventDefault();
            void submit();
          }
        });
      }

      const actions = el("div", "dlg-actions");
      const spacer = el("div", "machines-spacer");
      actions.append(testBtn, spacer, discard, saveBtn);

      dlg.append(
        topRow,
        row(field("Name", inputs.name), field("Destination", inputs.destination)),
        row(
          field("Port", inputs.port, "blank = your ssh config"),
          field("Identity file", inputs.identityFile, "a path, never a key")
        ),
        field("Jump host", inputs.proxyJump, "reach this machine through one or more hosts, comma-separated"),
        row(
          field("Remote shell", inputs.remoteShell, "POSIX unless the machine runs Windows"),
          field("Keepalive (s)", inputs.keepaliveSeconds, "blank = your ssh config")
        ),
        field("Extra ssh flags", inputs.extraArgs, "space-separated, passed through in order"),
        field("Agent sessions", keepLabel, "needs tmux 3.0 or later on the machine; POSIX only"),
        keepHint,
        row(
          field("Default CLI", inputs.defaultCli, "what a pane on this machine starts"),
          field("Default folder", inputs.remoteCwd, "cd'd into before the CLI starts")
        ),
        powerBox,
        error,
        status,
        actions
      );
      inputs.name.focus();
    };

    // ---------- shell ----------

    const render = (): void => {
      if (settled) return;
      paintFormStatus = null;
      dlg.replaceChildren();
      if (view.mode === "edit") renderEdit(view.key);
      else renderList();
    };

    overlay.addEventListener("mousedown", (e) => {
      // Not while a form is open: a stray click outside must not close a dialog
      // that holds a half-typed machine. The draft would survive, but the human
      // would still have lost their place.
      if (e.target === overlay && view.mode === "list") close();
    });
    overlay.addEventListener("keydown", (e) => e.stopPropagation());
    // Escape: out of a form first (the draft is kept), then out of the dialog.
    // Only while this is the TOP overlay, so it never closes under another.
    const onDocKey = (e: KeyboardEvent): void => {
      if (e.key !== "Escape" || !overlay.isConnected) return;
      const stack = document.querySelectorAll(".launcher-overlay.visible");
      if (stack[stack.length - 1] !== overlay) return;
      e.stopPropagation();
      if (view.mode === "edit") {
        view = { mode: "list" };
        render();
      } else {
        close();
      }
    };
    document.addEventListener("keydown", onDocKey, true);

    document.body.appendChild(overlay);
    render();
    void refresh().then(async () => {
      if (!settled && view.mode === "list") render();
      // One status read per machine, one after another: each is a process on this PC.
      for (const m of machines ?? []) {
        if (settled) break;
        if (m.powerStatus && !power.has(m.id)) await refreshStatus(m);
      }
    });
  });
}
