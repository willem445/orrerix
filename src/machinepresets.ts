// Machine power presets (#3952, step 3 of #3949): DATA, and nothing else.
//
// A remote machine may carry four commands in its profile (`sshprofile.ts`): start,
// stop, status and "resolve host". Each is an argv the runner executes on THIS PC. The
// backend knows no cloud (CLAUDE.md constraint 8): everything cloud-specific lives here,
// where the human can read it, and where the Remote machines dialog lets them edit the
// words before saving. The profile stores the FINAL argv, not the preset; the preset id
// is kept for display and to pick the status keyword table below.
//
// A `{name}` in a word is a placeholder. The dialog fills it from the values the human
// types when they pick a preset (`fillPlaceholders` in machinepowermodel.ts), and refuses
// to save a command that still carries one.
//
// Each word is ONE argv element. No shell reads it, with one exception that the runner
// guards: a `.cmd` shim (`az.cmd`, `gcloud.cmd`) runs through cmd.exe, which refuses a
// word holding `"`, `%`, `^`, `&`, `|`, `<`, `>` or a line break. So no word below holds
// one of them (test/machinepresets.test.ts). A JMESPath pipe is spelled without `|`.
//
// A preset is a starting point for a Linux machine in that cloud. It is not tested against
// a real account: the words follow each CLI's documented syntax, and the human is expected
// to try Test and Status once. Wake-on-LAN is not here (a follow-up).

/** The placeholder names a preset may use. A closed list, so a `{` in a PowerShell
 *  script block is never mistaken for one. */
export const PLACEHOLDER_NAMES = ["instanceId", "region", "resourceGroup", "vmName", "zone"] as const;
export type PlaceholderName = (typeof PLACEHOLDER_NAMES)[number];

/** What the dialog asks for, per placeholder. */
export const PLACEHOLDER_LABELS: Record<PlaceholderName, string> = {
  instanceId: "Instance id",
  region: "Region",
  resourceGroup: "Resource group",
  vmName: "VM name",
  zone: "Zone",
};

/** The lowercase words one status command's output may use for each state. A word is
 *  matched whole, against the words of the last line of output. */
export interface StatusWords {
  starting: readonly string[];
  stopping: readonly string[];
  running: readonly string[];
  stopped: readonly string[];
}

export interface MachinePreset {
  /** Stored on the profile as `powerPreset`. A short lowercase word. */
  id: string;
  label: string;
  /** One line under the preset's name: what it needs installed or configured. */
  note: string;
  /** The placeholders the commands use, in the order the dialog asks for them. */
  placeholders: readonly PlaceholderName[];
  start: readonly string[];
  stop: readonly string[];
  status: readonly string[];
  /** Null when the cloud has no one-line answer. */
  resolveHost: readonly string[] | null;
  statusWords: StatusWords;
}

const awsDescribe = (query: string): string[] => [
  "aws",
  "ec2",
  "describe-instances",
  "--region",
  "{region}",
  "--instance-ids",
  "{instanceId}",
  "--query",
  query,
  "--output",
  "text",
];

const gcloudInstances = (verb: string, ...rest: string[]): string[] => [
  "gcloud",
  "compute",
  "instances",
  verb,
  "{vmName}",
  "--zone",
  "{zone}",
  ...rest,
];

const azureVm = (verb: string, ...rest: string[]): string[] => [
  "az",
  "vm",
  verb,
  "--resource-group",
  "{resourceGroup}",
  "--name",
  "{vmName}",
  ...rest,
];

const hypervCommand = (script: string): string[] => ["powershell", "-NoProfile", "-NonInteractive", "-Command", script];

export const MACHINE_PRESETS: readonly MachinePreset[] = [
  {
    id: "aws",
    label: "AWS EC2",
    note: "Needs the AWS CLI, signed in. The host is the instance's public DNS name.",
    placeholders: ["instanceId", "region"],
    start: ["aws", "ec2", "start-instances", "--region", "{region}", "--instance-ids", "{instanceId}"],
    stop: ["aws", "ec2", "stop-instances", "--region", "{region}", "--instance-ids", "{instanceId}"],
    status: awsDescribe("Reservations[0].Instances[0].State.Name"),
    resolveHost: awsDescribe("Reservations[0].Instances[0].PublicDnsName"),
    statusWords: {
      starting: ["pending"],
      stopping: ["stopping", "shutting"],
      running: ["running"],
      stopped: ["stopped"],
    },
  },
  {
    id: "azure",
    label: "Azure VM",
    note: "Needs the Azure CLI, signed in. Stop deallocates the VM, so it stops billing.",
    placeholders: ["resourceGroup", "vmName"],
    start: azureVm("start"),
    stop: azureVm("deallocate"),
    status: azureVm(
      "get-instance-view",
      "--query",
      "instanceView.statuses[?starts_with(code,'PowerState/')].displayStatus",
      "--output",
      "tsv"
    ),
    resolveHost: azureVm("show", "--show-details", "--query", "publicIps", "--output", "tsv"),
    statusWords: {
      starting: ["starting"],
      stopping: ["stopping", "deallocating"],
      running: ["running"],
      stopped: ["stopped", "deallocated"],
    },
  },
  {
    id: "gcp",
    label: "Google Cloud VM",
    note: "Needs the gcloud CLI, signed in, with a default project. The host is the external IP.",
    placeholders: ["vmName", "zone"],
    start: gcloudInstances("start"),
    stop: gcloudInstances("stop"),
    status: gcloudInstances("describe", "--format=value(status)"),
    resolveHost: gcloudInstances("describe", "--format=value(networkInterfaces[0].accessConfigs[0].natIP)"),
    statusWords: {
      starting: ["provisioning", "staging"],
      stopping: ["stopping", "suspending"],
      running: ["running"],
      // gcloud reports a stopped instance as TERMINATED.
      stopped: ["terminated", "stopped", "suspended"],
    },
  },
  {
    id: "hyperv",
    label: "Hyper-V",
    note:
      "Runs PowerShell on this PC, which needs Hyper-V rights. Stop shuts the guest down; " +
      "add -TurnOff to the Stop-VM command to cut the power instead.",
    placeholders: ["vmName"],
    start: hypervCommand("Start-VM -Name '{vmName}'"),
    stop: hypervCommand("Stop-VM -Name '{vmName}'"),
    status: hypervCommand("(Get-VM -Name '{vmName}').State"),
    resolveHost: hypervCommand(
      "((Get-VM -Name '{vmName}' | Get-VMNetworkAdapter).IPAddresses | " +
        "Where-Object { $_ -match '^\\d+\\.\\d+\\.\\d+\\.\\d+$' } | Select-Object -First 1)"
    ),
    statusWords: {
      starting: ["starting"],
      stopping: ["stopping", "saving"],
      running: ["running"],
      stopped: ["off", "saved"],
    },
  },
];

/** The id of "no preset": the human types the commands. */
export const CUSTOM_PRESET_ID = "custom";

export function presetById(id: string | null | undefined): MachinePreset | null {
  return MACHINE_PRESETS.find((p) => p.id === id) ?? null;
}

/** The status keyword table of a stored preset id, or null for custom, absent and
 *  unknown ids. A null table sends the status through the generic words only. */
export function statusWordsFor(id: string | null | undefined): StatusWords | null {
  return presetById(id)?.statusWords ?? null;
}
