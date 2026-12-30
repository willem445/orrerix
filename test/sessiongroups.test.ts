// The Sessions tab's collapsible groups (#3987): what is stored and when a group shows.
import { test } from "node:test";
import assert from "node:assert/strict";
import {
  collapsedFromStored,
  collapsedGroups,
  groupOpen,
  LOCAL_GROUP,
  machineGroup,
  toggleGroup,
} from "../src/sessiongroups.ts";

test("a stored value that is not a list of ids reads as nothing collapsed", () => {
  for (const raw of [null, "", "nope", "{}", "3", "[1,2]"]) {
    assert.equal(collapsedFromStored(raw).size, 0, String(raw));
  }
  assert.deepEqual([...collapsedFromStored(`["local","machine:a",7]`)], ["local", "machine:a"]);
});

test("a group is open unless collapsed, and a typed filter opens every group", () => {
  const collapsed = new Set([LOCAL_GROUP]);
  assert.equal(groupOpen(collapsed, LOCAL_GROUP, ""), false);
  assert.equal(groupOpen(collapsed, LOCAL_GROUP, "  "), false);
  assert.equal(groupOpen(collapsed, LOCAL_GROUP, "app"), true);
  assert.equal(groupOpen(collapsed, machineGroup("a"), ""), true);
  assert.notEqual(machineGroup("local"), LOCAL_GROUP, "a machine can never be this PC's group");
});

test("a toggle is remembered even where there is no storage", () => {
  // `node --test` has no localStorage: both the read and the write fail.
  assert.equal(collapsedGroups().has("machine:z"), false);
  toggleGroup("machine:z");
  assert.equal(collapsedGroups().has("machine:z"), true);
  toggleGroup("machine:z");
  assert.equal(collapsedGroups().has("machine:z"), false);
});
