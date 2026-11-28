// The Antigravity hook plugin's bridge to the backend (#3919): the two commands
// in src-tauri/src/agyhook.rs. STUB on the red commit: nothing is sent.
import type { HookRead } from "./agyhook.ts";

/** Where the plugin and the hook records are, and the one line that installs it. */
export interface AgyPluginStatus {
  pluginPath: string;
  hookDir: string;
  installCommand: string;
}

/** Writes the plugin folder under the data root and reports where it is. STUB. */
export async function agyPluginStatus(): Promise<AgyPluginStatus> {
  return { pluginPath: "", hookDir: "", installCommand: "" };
}

/** One pane's hook record, read by the key the hook was given. STUB: always waiting. */
export async function agyHookRead(_key: string): Promise<HookRead> {
  return { state: "waiting" };
}
