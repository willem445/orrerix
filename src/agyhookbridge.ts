// The Antigravity hook plugin's bridge to the backend (#3919): the two commands
// in src-tauri/src/agyhook.rs. The rules are in agyhook.ts; this module only
// names the commands and maps what comes back.
import { invoke } from "./transport.ts";
import { hookReadFromWire, type HookRead, type WireHookRecord } from "./agyhook.ts";

/** Where the plugin and the hook records are, and the one line that installs it. */
export interface AgyPluginStatus {
  pluginPath: string;
  hookDir: string;
  installCommand: string;
}

/** Writes the plugin folder under the data root and reports where it is. */
export function agyPluginStatus(): Promise<AgyPluginStatus> {
  return invoke<AgyPluginStatus>("agy_plugin_status");
}

/** One pane's hook record, read by the key the hook was given at spawn. */
export async function agyHookRead(key: string): Promise<HookRead> {
  return hookReadFromWire(await invoke<WireHookRecord>("agy_hook_read", { key }));
}
