// The bridge's two calls (#3919): the command names and arguments the webview
// sends, and the shape it reads back. A fake transport records each call, so no
// Tauri runtime is needed.
import { test } from "node:test";
import assert from "node:assert/strict";
import { setEngineTransport, type EngineTransport } from "../src/transport.ts";
import { agyHookRead, agyPluginStatus } from "../src/agyhookbridge.ts";

/** A transport that records every invoke and answers from a canned table. */
function fakeTransport(answers: Record<string, unknown>): { calls: [string, unknown][]; restore: () => void } {
  const calls: [string, unknown][] = [];
  const transport = {
    invoke: async (cmd: string, args?: unknown) => {
      calls.push([cmd, args]);
      return answers[cmd];
    },
    listen: async () => () => {},
    hostVersion: async () => "0",
    pickDirectory: async () => null,
    onCloseRequested: async () => {},
    onFileDrop: async () => () => {},
  } as unknown as EngineTransport;
  const previous = setEngineTransport(transport);
  return { calls, restore: () => void setEngineTransport(previous) };
}

test("the status call names agy_plugin_status and returns the install line and the hook folder (#3919)", async () => {
  const fake = fakeTransport({
    agy_plugin_status: {
      pluginPath: "C:/o/agy-plugin/orrerix",
      hookDir: "C:/o/agy-hooks",
      installCommand: 'agy plugin install "C:/o/agy-plugin/orrerix"',
    },
  });
  try {
    const status = await agyPluginStatus();
    assert.deepEqual(fake.calls, [["agy_plugin_status", undefined]]);
    assert.equal(status.installCommand, 'agy plugin install "C:/o/agy-plugin/orrerix"');
    assert.equal(status.hookDir, "C:/o/agy-hooks");
  } finally {
    fake.restore();
  }
});

test("the record call names agy_hook_read with the pane's key and maps the wire record (#3919)", async () => {
  const fake = fakeTransport({ agy_hook_read: { state: "found", conversationId: "conv-1" } });
  try {
    const read = await agyHookRead("k-1");
    assert.deepEqual(fake.calls, [["agy_hook_read", { key: "k-1" }]]);
    assert.deepEqual(read, { state: "found", conversationId: "conv-1" });
  } finally {
    fake.restore();
  }
});
