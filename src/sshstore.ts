// The ONE `SshProfilesStore` of this window (#3950).
//
// `sshprofiles.json` is a whole-file store: every write publishes the whole list
// from the store's in-memory copy. Two stores in one window therefore each hold a
// copy that goes stale the moment the other writes, and the next write from the
// stale one publishes a list that lacks the other's change — the lost update
// `SshProfilesStore` exists to prevent, one level up. The launcher form and the
// Remote machines dialog both edit this file, so they share this instance, and
// there is no second place that constructs one.
//
// Kept out of `sshprofile.ts` because that module is pure and DOM-free (its tests
// import it directly), while this one reaches Tauri IPC through `pty.ts`.

import { loadSshProfiles, saveSshProfiles } from "./pty";
import { SshProfilesStore } from "./sshprofile";

export const sshProfilesStore = new SshProfilesStore({ load: loadSshProfiles, save: saveSshProfiles });
