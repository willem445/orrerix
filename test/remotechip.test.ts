// The remote mark of a pane header (#3987): its words and when only the glyph shows.
import { test } from "node:test";
import assert from "node:assert/strict";
import {
  REMOTE_CHIP_NAME_MIN_HEADER_W,
  REMOTE_CHIP_NO_NAME,
  remoteChipCompact,
  remoteChipHost,
  remoteChipView,
} from "../src/remotechip.ts";
import type { SshProfile } from "../src/sshprofile.ts";

function machine(over: Partial<SshProfile> = {}): SshProfile {
  return {
    id: "p1",
    name: "build box",
    destination: "dev@build.example.net",
    port: null,
    identityFile: null,
    proxyJump: null,
    remoteCwd: null,
    defaultCli: null,
    remoteShell: "posix",
    keepaliveSeconds: null,
    extraArgs: [],
    ...over,
  };
}

test("the chip names the machine and its tooltip the address", () => {
  const view = remoteChipView("build box", "dev@build.example.net");
  assert.equal(view.label, "build box");
  assert.equal(view.title, "Remote pane. It runs on build box (dev@build.example.net), not on this PC.");
});

test("a machine that cannot be read still says the pane is remote", () => {
  const view = remoteChipView(null, null);
  assert.equal(view.label, REMOTE_CHIP_NO_NAME);
  assert.match(view.title, /^Remote pane\. It runs on a saved machine/);
  assert.equal(remoteChipView("  ", null).label, REMOTE_CHIP_NO_NAME);
});

test("the address is the one the last launch resolved, and none for a resolve-host machine without one", () => {
  assert.equal(remoteChipHost(machine(), null), "dev@build.example.net");
  assert.equal(remoteChipHost(machine(), "10.0.0.7"), "dev@10.0.0.7");
  assert.equal(remoteChipHost(machine({ resolveHost: ["cloud", "ip"] }), null), null);
});

test("only a narrow header drops the name, and an unmeasured one does not", () => {
  assert.equal(remoteChipCompact(REMOTE_CHIP_NAME_MIN_HEADER_W - 1), true);
  assert.equal(remoteChipCompact(REMOTE_CHIP_NAME_MIN_HEADER_W), false);
  assert.equal(remoteChipCompact(0), false);
});
