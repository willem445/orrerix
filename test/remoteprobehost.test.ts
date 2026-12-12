// The host a machine's background session connects to (#3953). Pure. `npm test`.
import { test } from "node:test";
import assert from "node:assert/strict";
import { probeHostArgs } from "../src/remoteprobehost.ts";
import type { SshProfile } from "../src/sshprofile.ts";

function machine(over: Partial<SshProfile> = {}): SshProfile {
  return {
    id: "m1",
    name: "gpu box",
    destination: "dev@203.0.113.7",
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

test("a plain machine connects to its stored destination", () => {
  assert.deepEqual(probeHostArgs(machine(), null), ["dev@203.0.113.7"]);
  assert.deepEqual(probeHostArgs(machine({ port: 2222, proxyJump: "ops@b" }), null), ["-p", "2222", "-J", "ops@b", "dev@203.0.113.7"]);
});

test("a machine with a resolve-host command is never read at its stored address", () => {
  const cloud = machine({ resolveHost: ["aws", "ec2", "describe-instances"] });
  // No resolved address: the stored one may belong to a stranger by now. No session.
  assert.equal(probeHostArgs(cloud, null), null);
  // Control: the same machine WITH a resolved address is read there, keeping its user.
  assert.deepEqual(probeHostArgs(cloud, "198.51.100.9"), ["dev@198.51.100.9"]);
  // A machine with no resolve command ignores a stale cache entry only by not having one: a
  // resolved address replaces the host part whenever there is one.
  assert.deepEqual(probeHostArgs(machine(), "198.51.100.9"), ["dev@198.51.100.9"]);
});

test("a resolved address ssh would read as an option is refused, not passed on", () => {
  assert.equal(probeHostArgs(machine({ resolveHost: ["x"] }), "-oProxyCommand=x"), null);
  assert.equal(probeHostArgs(machine(), "bad host"), null);
});

test("a destination the builder refuses gives no session", () => {
  assert.equal(probeHostArgs(machine({ destination: "-oProxyCommand=x" }), null), null);
});

test("an empty resolve command does not count as one", () => {
  assert.deepEqual(probeHostArgs(machine({ resolveHost: [] }), null), ["dev@203.0.113.7"]);
});
