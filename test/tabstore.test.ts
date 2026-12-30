// Persistence round-trip + validation for the project-tab set (#63 phase 5),
// extended for the #194 session-restore schema (layout tree, restorePref,
// schemaVersion). Pure (tabstore.ts) — the localStorage/backend wiring is
// validated by hand. `npm test`.
import { test } from "node:test";
import assert from "node:assert/strict";
import {
  encodeTabs,
  decodeTabs,
  persistedKindFor,
  keptSessionsOf,
  SCHEMA_VERSION,
  type PersistedTabs,
  type PersistedLayoutNode,
  type PersistedPane,
} from "../src/tabstore.ts";

test("encode → decode round-trips name / color / active index", () => {
  const state: PersistedTabs = {
    tabs: [
      { name: "loomux", color: "#9ece6a" },
      { name: "scratch", color: null },
    ],
    activeIndex: 1,
    restorePref: "restore",
  };
  const back = decodeTabs(encodeTabs(state));
  // Decode always resolves restorePref + schemaVersion (they drive Phase 4 boot).
  assert.deepEqual(back, { ...state, schemaVersion: SCHEMA_VERSION });
});

test("a tab written by an orchestration build decodes with its group fields ignored", () => {
  // Older builds bound a tab to one or more orchestration groups (`groupId` /
  // `groupIds`). Nothing reads those now. They must neither fail the tab nor
  // survive into the decoded value, or a re-save would carry dead ids forever.
  const back = decodeTabs(
    JSON.stringify({
      tabs: [{ name: "t", color: null, groupId: "g-1", groupIds: ["g-1", "g-2"] }],
      activeIndex: 0,
    })
  );
  assert.equal(back?.tabs.length, 1, "the tab survives (positive control)");
  assert.deepEqual(back?.tabs[0], { name: "t", color: null });
  assert.equal(decodeTabs(encodeTabs(back!))?.tabs[0].name, "t");
  assert.equal(encodeTabs(back!).includes("groupId"), false, "a re-save drops the dead binding");
});

test("docked panes round-trip (captured outside the layout tree, #194 P4)", () => {
  const state: PersistedTabs = {
    tabs: [
      {
        name: "loomux",
        color: null,
        docked: [
          {
            paneKind: "agent",
            name: "claude · fix",
            cwd: "/repo",
            command: "claude --session-id abc",
            argv: null,
            shellKind: null,
            sessionId: "abc",
            file: null,
            sshProfileId: null,
            forkOf: null,
            watched: false,
          },
        ],
      },
    ],
    activeIndex: 0,
    restorePref: "restore",
  };
  const back = decodeTabs(encodeTabs(state));
  assert.deepEqual(back?.tabs[0].docked, state.tabs[0].docked, "docked pane survives the round-trip");
});

test("an empty docked list is omitted (old-file shape preserved)", () => {
  const encoded = encodeTabs({
    tabs: [{ name: "a", color: null, docked: [] }],
    activeIndex: 0,
  });
  assert.equal(encoded.includes("docked"), false, "no docked key written for an empty list");
  assert.equal(decodeTabs(encoded)?.tabs[0].docked, undefined);
});

test("a malformed docked entry is dropped, not fatal to the tab", () => {
  const raw = JSON.stringify({
    tabs: [{ name: "a", color: null, docked: [{ paneKind: "bogus" }, { nope: 1 }] }],
    activeIndex: 0,
  });
  const back = decodeTabs(raw);
  assert.equal(back?.tabs.length, 1, "the tab survives");
  assert.equal(back?.tabs[0].docked, undefined, "all-malformed docked entries drop to no dock");
});

test("encode stamps the current schema version and defaults restorePref to ask", () => {
  // A pre-#194 snapshot object (no restorePref/schemaVersion) must still encode —
  // this is what lets main.ts keep calling encodeTabs(tabs.snapshot()) unchanged.
  const encoded = encodeTabs({ tabs: [{ name: "a", color: null }], activeIndex: 0 });
  const parsed = JSON.parse(encoded);
  assert.equal(parsed.schemaVersion, SCHEMA_VERSION);
  assert.equal(parsed.restorePref, "ask");
});

test("decode returns null for missing / non-JSON / shapeless input", () => {
  assert.equal(decodeTabs(null), null);
  assert.equal(decodeTabs(""), null);
  assert.equal(decodeTabs("not json {"), null);
  assert.equal(decodeTabs(JSON.stringify({ nope: 1 })), null, "no tabs array");
  assert.equal(decodeTabs(JSON.stringify({ tabs: [] })), null, "empty tab set → null (seed a fresh tab)");
});

test("decode drops malformed tab entries and coerces bad fields", () => {
  const raw = JSON.stringify({
    tabs: [
      { name: "keep", color: 123 }, // bad color → null
      { color: "#fff" }, // no name → dropped
      { name: "  " }, // blank name → dropped
      { name: "second", color: "#7aa2f7" },
    ],
    activeIndex: 0,
  });
  const back = decodeTabs(raw);
  assert.deepEqual(back, {
    tabs: [
      { name: "keep", color: null },
      { name: "second", color: "#7aa2f7" },
    ],
    activeIndex: 0,
    restorePref: "ask",
    schemaVersion: 1, // no version present → the pre-#194 v1 blob
  });
});

test("decode clamps an out-of-range or missing activeIndex to 0", () => {
  const mk = (activeIndex: unknown) =>
    JSON.stringify({ tabs: [{ name: "a", color: null }], activeIndex });
  assert.equal(decodeTabs(mk(9))?.activeIndex, 0, "beyond range → 0");
  assert.equal(decodeTabs(mk(-1))?.activeIndex, 0, "negative → 0");
  assert.equal(decodeTabs(mk("x"))?.activeIndex, 0, "non-number → 0");
  assert.equal(decodeTabs(mk(1.5))?.activeIndex, 0, "non-integer → 0");
});

// ---------- #194 migration: old files load cleanly ----------

test("an old (pre-#194) file decodes shells-only — no layout key, defaults applied", () => {
  // Exactly what a v1 file looks like: no schemaVersion, no restorePref, no layout.
  const raw = JSON.stringify({
    tabs: [{ name: "loomux", color: "#9ece6a" }],
    activeIndex: 0,
  });
  const back = decodeTabs(raw);
  assert.deepEqual(back, {
    tabs: [{ name: "loomux", color: "#9ece6a" }],
    activeIndex: 0,
    restorePref: "ask",
    schemaVersion: 1,
  });
  // Migration contract: no `layout` property is invented on an old tab.
  assert.ok(!("layout" in back!.tabs[0]), "old tab has no layout key");
});

// ---------- #194 layout tree ----------

const NESTED_LAYOUT: PersistedLayoutNode = {
  kind: "split",
  dir: "row",
  weight: 1,
  children: [
    {
      kind: "leaf",
      weight: 1,
      pane: {
        paneKind: "terminal",
        name: "shell",
        cwd: "/repo",
        command: null,
        argv: null,
        shellKind: "gitbash",
        sessionId: null,
        file: null,
        sshProfileId: null,
        forkOf: null,
        watched: false,
      },
    },
    {
      kind: "split",
      dir: "column",
      weight: 2,
      children: [
        {
          kind: "leaf",
          weight: 1,
          pane: {
            paneKind: "agent",
            name: "claude",
            cwd: "/repo",
            command: "claude",
            argv: ["claude", "--resume", "abc-123"],
            shellKind: null,
            sessionId: "abc-123",
            file: null,
            sshProfileId: null,
            forkOf: null,
            watched: false,
          },
        },
        {
          kind: "leaf",
          weight: 1,
          pane: {
            paneKind: "orch",
            name: "orchestrator",
            cwd: "/repo",
            command: null,
            argv: null,
            shellKind: null,
            sessionId: "orch-sess-9",
            file: null,
            sshProfileId: null,
            forkOf: null,
            watched: false,
          },
        },
        {
          // A file-explorer pane (#214): its root rides in `cwd`, and every
          // spawn-shaped field is null — it has no process to describe.
          kind: "leaf",
          weight: 1,
          pane: {
            paneKind: "files",
            name: "loomux",
            cwd: "C:/Projects/loomux",
            command: null,
            argv: null,
            shellKind: null,
            sessionId: null,
            file: null,
            sshProfileId: null,
            forkOf: null,
            watched: false,
          },
        },
      ],
    },
  ],
};

test("layout tree round-trips exactly (nested split, weights, all pane kinds)", () => {
  const state: PersistedTabs = {
    tabs: [{ name: "loomux", color: null, layout: NESTED_LAYOUT }],
    activeIndex: 0,
    restorePref: "restore",
  };
  const back = decodeTabs(encodeTabs(state));
  assert.deepEqual(back?.tabs[0].layout, NESTED_LAYOUT);
});

// ---------- #214 file-explorer leaves ----------

test("a files leaf round-trips its root — and needed NO new field or schema bump", () => {
  const files: PersistedPane = {
    paneKind: "files",
    name: "loomux",
    cwd: "C:/Projects/loomux",
    command: null,
    argv: null,
    shellKind: null,
    sessionId: null,
    file: null,
    sshProfileId: null,
    forkOf: null,
    watched: false,
  };
  const state: PersistedTabs = {
    tabs: [
      { name: "t", color: null, layout: { kind: "leaf", weight: 1, pane: files } },
    ],
    activeIndex: 0,
  };
  const back = decodeTabs(encodeTabs(state));
  const leaf = back?.tabs[0].layout;
  assert.ok(leaf?.kind === "leaf");
  assert.deepEqual(leaf.pane, files);
  // The root rides in the EXISTING `cwd`, as a file tree's root does —
  // so the decoder stays shape-driven and v2 files (which simply never contain a
  // "files" leaf) still decode unchanged. A bump here would be a false signal.
  assert.equal(back?.schemaVersion, 2);
});

test("a files leaf with no root decodes (null) rather than dropping the whole tab layout", () => {
  // The strict whole-tree fail-safe is for MALFORMED data. A rootless files leaf is
  // well-formed but unrestorable, and killing the entire tab's layout over it would
  // punish every sibling pane. It decodes, and restore fails soft in that ONE slot
  // (planPaneRestore → open-files with root null → main.ts opens the welcome form).
  const raw = JSON.stringify({
    tabs: [
      {
        name: "t",
        color: null,
        layout: {
          kind: "split",
          dir: "row",
          weight: 1,
          children: [
            { kind: "leaf", weight: 1, pane: { paneKind: "terminal", name: "shell" } },
            { kind: "leaf", weight: 1, pane: { paneKind: "files", name: "files" } }, // no cwd
          ],
        },
      },
    ],
    activeIndex: 0,
  });
  const layout = decodeTabs(raw)?.tabs[0].layout;
  assert.ok(layout?.kind === "split");
  assert.equal(layout.children.length, 2, "the sibling terminal survives");
  const filesLeaf = layout.children[1];
  assert.ok(filesLeaf.kind === "leaf");
  assert.equal(filesLeaf.pane.paneKind, "files");
  assert.equal(filesLeaf.pane.cwd, null);
});

// ---------- #217 editor + git leaves ----------

test("editor and git leaves round-trip their root — and the editor's open FILE", () => {
  // The third and fourth members of the same family (#214's files was the first). The
  // editor's FOLDER and the git pane's REPO both ride in the existing `cwd`; the editor
  // also carries the file it was showing — a PATH, never a buffer (#217). Both are
  // additive in exactly the way the files root was: a decoder that has never
  // heard of them is not needed, because old snapshots simply never carry them.
  const mk = (paneKind: PersistedPane["paneKind"], file: string | null = null): PersistedPane => ({
    paneKind,
    name: "loomux",
    cwd: "C:/Projects/loomux",
    command: null,
    argv: null,
    shellKind: null,
    sessionId: null,
    file,
    sshProfileId: null,
    forkOf: null,
    watched: false,
  });
  const state: PersistedTabs = {
    tabs: [
      {
        name: "t",
        color: null,
        layout: {
          kind: "split",
          dir: "row",
          weight: 1,
          children: [
            { kind: "leaf", weight: 1, pane: mk("editor", "src/pane.ts") },
            { kind: "leaf", weight: 1, pane: mk("git") },
          ],
        },
      },
    ],
    activeIndex: 0,
  };
  const back = decodeTabs(encodeTabs(state));
  const layout = back?.tabs[0].layout;
  assert.ok(layout?.kind === "split");
  assert.deepEqual(layout.children[0].kind === "leaf" && layout.children[0].pane, mk("editor", "src/pane.ts"));
  assert.deepEqual(layout.children[1].kind === "leaf" && layout.children[1].pane, mk("git"));
  assert.equal(back?.schemaVersion, 2, "additive — a bump here would be a false signal");
});

test("a rootless editor/git leaf decodes (null) rather than dropping the whole tab layout", () => {
  // Same fail-soft as the files leaf: well-formed but unrestorable is NOT malformed, and
  // killing the tab's whole layout over one such leaf would punish every sibling pane.
  const raw = JSON.stringify({
    tabs: [
      {
        name: "t",
        color: null,
        layout: {
          kind: "split",
          dir: "row",
          weight: 1,
          children: [
            { kind: "leaf", weight: 1, pane: { paneKind: "terminal", name: "shell" } },
            { kind: "leaf", weight: 1, pane: { paneKind: "editor", name: "editor" } }, // no cwd
            { kind: "leaf", weight: 1, pane: { paneKind: "git", name: "git" } }, // no cwd
          ],
        },
      },
    ],
    activeIndex: 0,
  });
  const layout = decodeTabs(raw)?.tabs[0].layout;
  assert.ok(layout?.kind === "split");
  assert.equal(layout.children.length, 3, "the sibling terminal survives");
  for (const [i, kind] of [
    [1, "editor"],
    [2, "git"],
  ] as const) {
    const leaf = layout.children[i];
    assert.ok(leaf.kind === "leaf");
    assert.equal(leaf.pane.paneKind, kind);
    assert.equal(leaf.pane.cwd, null);
  }
});

test("a malformed layout node degrades that tab's whole layout to null (not a throw)", () => {
  const raw = JSON.stringify({
    tabs: [
      {
        name: "loomux",
        color: null,
        layout: {
          kind: "split",
          dir: "row",
          weight: 1,
          children: [
            { kind: "leaf", weight: 1, pane: { paneKind: "terminal", name: "ok" } },
            { kind: "leaf", weight: 1, pane: { paneKind: "bogus", name: "bad" } }, // invalid kind
          ],
        },
      },
    ],
    activeIndex: 0,
  });
  const back = decodeTabs(raw);
  // The tab survives — only its layout drops to null (restores as a fresh shell).
  assert.equal(back?.tabs.length, 1);
  assert.equal(back?.tabs[0].layout, null);
});

test("a leaf with no pane, an empty split, and a bad root all degrade to null", () => {
  const mk = (layout: unknown) =>
    decodeTabs(JSON.stringify({ tabs: [{ name: "t", color: null, layout }], activeIndex: 0 }))
      ?.tabs[0].layout;
  assert.equal(mk({ kind: "leaf", weight: 1 }), null, "leaf missing pane");
  assert.equal(mk({ kind: "split", dir: "row", weight: 1, children: [] }), null, "empty split");
  assert.equal(mk({ kind: "split", dir: "sideways", weight: 1, children: [] }), null, "bad dir");
  assert.equal(mk({ kind: "nonsense" }), null, "unknown node kind");
});

test("malformed pane fields inside a valid leaf coerce to null, not a drop", () => {
  const layout = {
    kind: "leaf",
    weight: "heavy", // bad weight → default 1
    pane: {
      paneKind: "agent",
      name: "claude",
      cwd: 42, // bad → null
      command: "claude",
      argv: ["ok", 7], // non-string element → whole argv null
      shellKind: "fish", // unknown → null
      sessionId: null,
      file: 7, // non-string → null (#217)
    },
  };
  const back = decodeTabs(
    JSON.stringify({ tabs: [{ name: "t", color: null, layout }], activeIndex: 0 })
  );
  assert.deepEqual(back?.tabs[0].layout, {
    kind: "leaf",
    weight: 1,
    pane: {
      paneKind: "agent",
      name: "claude",
      cwd: null,
      command: "claude",
      argv: null,
      shellKind: null,
      sessionId: null,
      file: null,
      sshProfileId: null,
      forkOf: null,
      watched: false,
    },
  });
});

test("restorePref and schemaVersion coerce unknown values to safe defaults", () => {
  const mk = (extra: object) =>
    decodeTabs(JSON.stringify({ tabs: [{ name: "t", color: null }], activeIndex: 0, ...extra }));
  assert.equal(mk({ restorePref: "restore" })?.restorePref, "restore", "valid pref kept");
  assert.equal(mk({ restorePref: "fresh" })?.restorePref, "fresh", "valid pref kept");
  assert.equal(mk({ restorePref: "maybe" })?.restorePref, "ask", "unknown pref → ask");
  assert.equal(mk({ restorePref: 7 })?.restorePref, "ask", "non-string pref → ask");
  assert.equal(mk({ schemaVersion: 2 })?.schemaVersion, 2, "valid version kept");
  assert.equal(mk({ schemaVersion: "two" })?.schemaVersion, 1, "non-number version → 1");
});

// ---------- #887 S4: SSH pane leaves ----------

test("an ssh leaf round-trips its connection + recorded session, and carries NO command line", () => {
  // The whole restore record for an SSH pane: which saved connection it belongs
  // to, and the remote session id (claude only) a Reconnect can resume. The
  // command line is deliberately absent — reconnect re-derives it from the
  // profile, so a connection edited between boots reconnects with the edit and a
  // recorded `--session-id` is never replayed into the session it already made.
  const ssh: PersistedPane = {
    paneKind: "ssh",
    name: "build box",
    cwd: null,
    command: null,
    argv: null,
    shellKind: null,
    sessionId: "remote-sess-1",
    file: null,
    sshProfileId: "prof-7",
    forkOf: null,
    watched: false,
  };
  const state: PersistedTabs = {
    tabs: [
      { name: "t", color: null, layout: { kind: "leaf", weight: 1, pane: ssh } },
    ],
    activeIndex: 0,
  };
  const back = decodeTabs(encodeTabs(state));
  const leaf = back?.tabs[0].layout;
  assert.ok(leaf?.kind === "leaf", "the ssh leaf survives — an unknown kind would collapse the tab's layout");
  assert.deepEqual(leaf.pane, ssh);
  // Additive and shape-driven, exactly like the content kinds before it: a v2
  // file that predates SSH panes simply never carries one, so the version does
  // not move.
  assert.equal(back?.schemaVersion, SCHEMA_VERSION);
});

test("an ssh leaf with no recorded profile decodes to null rather than failing its tab", () => {
  // A hand-edited (or pre-S4) record naming no connection. Failing the ENTRY here
  // would take the whole tab's layout down with it (decodeLayout's whole-tree
  // fail-safe) — losing every other pane in the tab over one unreconnectable
  // card. It decodes, and restore renders a card that says it has nothing to
  // reconnect to.
  const raw = JSON.stringify({
    tabs: [
      {
        name: "t",
        color: null,
        layout: { kind: "leaf", weight: 1, pane: { paneKind: "ssh", name: "box" } },
      },
    ],
    activeIndex: 0,
  });
  const leaf = decodeTabs(raw)?.tabs[0].layout;
  assert.ok(leaf?.kind === "leaf");
  assert.equal(leaf.pane.paneKind, "ssh");
  assert.equal(leaf.pane.sshProfileId, null);
});

test("a blank sshProfileId reads as absent, never as an id that matches no profile", () => {
  // A blank value reads as absent: the value is looked up in a
  // store, and "" is not a lookup — it is a miss wearing the shape of a hit.
  const raw = JSON.stringify({
    tabs: [
      {
        name: "t",
        color: null,
        layout: {
          kind: "leaf",
          weight: 1,
          pane: { paneKind: "ssh", name: "box", sshProfileId: "   " },
        },
      },
    ],
    activeIndex: 0,
  });
  const leaf = decodeTabs(raw)?.tabs[0].layout;
  assert.ok(leaf?.kind === "leaf");
  assert.equal(leaf.pane.sshProfileId, null);
});

test("sshProfileId is null on every non-ssh leaf (nothing else grew a connection)", () => {
  const raw = JSON.stringify({
    tabs: [
      {
        name: "t",
        color: null,
        layout: {
          kind: "leaf",
          weight: 1,
          pane: { paneKind: "terminal", name: "shell", shellKind: "cmd" },
        },
      },
    ],
    activeIndex: 0,
  });
  const leaf = decodeTabs(raw)?.tabs[0].layout;
  assert.ok(leaf?.kind === "leaf");
  assert.equal(leaf.pane.sshProfileId, null);
});

// ---------- legacy pane kinds and fields written by an orchestration build ----------

const legacyLeaf = (pane: Record<string, unknown>) => ({
  kind: "leaf",
  weight: 1,
  pane: {
    name: "p",
    cwd: "/repo",
    command: null,
    argv: null,
    shellKind: null,
    sessionId: null,
    file: null,
    sshProfileId: null,
    ...pane,
  },
});
const decodeLeaf = (pane: Record<string, unknown>) => {
  const back = decodeTabs(
    JSON.stringify({ tabs: [{ name: "t", color: null, layout: legacyLeaf(pane) }], activeIndex: 0 })
  );
  const node = back?.tabs[0].layout;
  assert.equal(node?.kind, "leaf", "the leaf decoded at all (positive control)");
  return node?.kind === "leaf" ? node.pane : undefined;
};

test("the orch and workflow pane kinds still decode, so a saved layout is never lost", () => {
  // No build writes these any more. A snapshot from an earlier build still holds them, and a
  // decode that refused the kind would drop the WHOLE tab layout, siblings included.
  assert.equal(decodeLeaf({ paneKind: "orch", name: "grp" })?.paneKind, "orch");
  assert.equal(decodeLeaf({ paneKind: "workflow", name: "wf" })?.paneKind, "workflow");
  // A kind no build ever knew still degrades the way it always did: the layout is dropped.
  const unknown = decodeTabs(
    JSON.stringify({ tabs: [{ name: "t", color: null, layout: legacyLeaf({ paneKind: "bogus" }) }], activeIndex: 0 })
  );
  assert.equal(unknown?.tabs[0].layout, null);
});

test("a legacy orch leaf does not take its siblings down with it", () => {
  const raw = JSON.stringify({
    tabs: [
      {
        name: "t",
        color: null,
        layout: {
          kind: "split",
          dir: "row",
          weight: 1,
          children: [legacyLeaf({ paneKind: "orch", name: "grp", groupId: "g-1", role: "orchestrator" }), legacyLeaf({ paneKind: "agent", name: "solo", command: "claude" })],
        },
      },
    ],
    activeIndex: 0,
  });
  const layout = decodeTabs(raw)?.tabs[0].layout;
  assert.ok(layout?.kind === "split");
  assert.deepEqual(
    layout.children.map((c) => (c.kind === "leaf" ? c.pane.paneKind : "split")),
    ["orch", "agent"]
  );
});

test("the old group, role and embed fields on a pane are tolerated and dropped", () => {
  const pane = decodeLeaf({
    paneKind: "agent",
    name: "a",
    command: "claude",
    role: "worker",
    groupId: "g-1",
    embeds: [{ view: "group", side: "right", share: 0.6 }],
    taskEmbed: 0.4,
  });
  assert.ok(pane);
  for (const dead of ["role", "groupId", "embeds", "taskEmbed"]) {
    assert.equal(dead in pane, false, `${dead} must not survive a decode`);
  }
});

test("a lead flag is still read, and only an exact `true` is one", () => {
  // The restore turns a lead agent pane into a plain agent pane and strips its lead-only MCP
  // flags, so the record has to keep saying "this was a lead". Every value that is not the
  // boolean true reads as absent — a hand-edited string above all.
  assert.equal(decodeLeaf({ paneKind: "agent", lead: true })?.lead, true);
  for (const v of [false, undefined, "true", 1]) {
    assert.equal(decodeLeaf({ paneKind: "agent", lead: v })?.lead, undefined, `lead: ${String(v)}`);
  }
});

// ---------- `persistedKindFor`: what a live pane comes back AS ----------

const LIVE = {
  contentKind: null,
  ssh: false,
  launchedCommand: false,
} as const;

test("the persisted-kind ladder answers each rung, with the rung below it varied", () => {
  // Fixture-per-rung (#1182): each row differs from the one that would win
  // beneath it, so a rung deleted from the ladder reddens exactly its own row
  // rather than being masked by an arm further down.
  assert.equal(
    persistedKindFor({ ...LIVE, contentKind: "editor", ssh: true, launchedCommand: true }),
    "editor",
    "content outranks everything — it has no process at all"
  );
  assert.equal(
    persistedKindFor({ ...LIVE, ssh: true, launchedCommand: true }),
    "ssh",
    "ssh outranks agent: an ssh pane launches an argv, so `launchedCommand` is false for it in practice"
  );
  assert.equal(persistedKindFor({ ...LIVE, launchedCommand: true }), "agent");
  assert.equal(persistedKindFor(LIVE), "terminal", "a bare shell");
});

test("a todo leaf round-trips, and its workspace root rides in cwd (#3263 S4)", () => {
  // The sixth persisted kind, and the fifth PTY-less content one. Additive and
  // shape-driven like the four before it — the workspace ROOT rides in `cwd`
  // exactly as a file tree's root does — so SCHEMA_VERSION does not move.
  const todo: PersistedPane = {
    paneKind: "todo",
    name: "to-do",
    cwd: "C:\\Projects\\loomux",
    command: null,
    argv: null,
    shellKind: null,
    sessionId: null,
    file: null,
    sshProfileId: null,
    forkOf: null,
    watched: false,
  };
  const state: PersistedTabs = {
    tabs: [
      { name: "t", color: null, layout: { kind: "leaf", weight: 1, pane: todo } },
    ],
    activeIndex: 0,
  };
  const back = decodeTabs(encodeTabs(state));
  const leaf = back?.tabs[0].layout;
  assert.ok(leaf?.kind === "leaf", "the todo leaf survives — an unknown kind would collapse the tab");
  assert.deepEqual(leaf.pane, todo);
  assert.equal(back?.schemaVersion, SCHEMA_VERSION);
});

test("a ROOTLESS todo leaf survives, where a rootless content leaf is the unrestorable case", () => {
  // The divergence this slice introduces, pinned rather than described. Every
  // other content kind opens ON a directory, so a null root is unrestorable and
  // fails soft to the welcome form. A to-do pane opens on a LIST: a null root is
  // the GLOBAL list, a first-class scope. So the decode must keep the leaf —
  // dropping it, or refusing it, would delete a working pane.
  const todo: PersistedPane = {
    paneKind: "todo",
    name: "to-do",
    cwd: null,
    command: null,
    argv: null,
    shellKind: null,
    sessionId: null,
    file: null,
    sshProfileId: null,
    forkOf: null,
    watched: false,
  };
  const state: PersistedTabs = {
    tabs: [
      { name: "t", color: null, layout: { kind: "leaf", weight: 1, pane: todo } },
    ],
    activeIndex: 0,
  };
  const leaf = decodeTabs(encodeTabs(state))?.tabs[0].layout;
  assert.ok(leaf?.kind === "leaf");
  assert.equal(leaf.pane.cwd, null);
  assert.equal(leaf.pane.paneKind, "todo");
});

test("a kind from a NEWER build still degrades exactly as it always did (#3263 S4)", () => {
  // The other half of adding a kind, and the half nothing would otherwise
  // notice: "todo" decoding is only correct if an UNRECOGNISED kind still hits
  // the same fail-safe it hit before. The two are asserted together, against one
  // file, so a decode loosened to accept "todo" by accepting anything reddens
  // here rather than shipping a pane that spawns nothing under a stranger's name.
  const raw = {
    schemaVersion: SCHEMA_VERSION,
    activeIndex: 0,
    tabs: [
      {
        name: "known",
        color: null,
        layout: {
          kind: "leaf",
          weight: 1,
          pane: { paneKind: "todo", name: "to-do", cwd: null },
        },
      },
      {
        name: "newer",
        color: null,
        layout: {
          kind: "leaf",
          weight: 1,
          pane: { paneKind: "hologram", name: "from the future", cwd: null },
        },
      },
    ],
  };
  const back = decodeTabs(JSON.stringify(raw));
  assert.ok(back, "the file as a whole still decodes");
  assert.equal(back.tabs[0].layout?.kind, "leaf", "the todo leaf is understood");
  assert.equal(
    back.tabs[1].layout,
    null,
    "an unknown kind still collapses ITS tab's layout — unchanged by this slice, and " +
      "the reason the downgrade note on CONTENT_KINDS says what it says"
  );
});

test("persistedKindFor puts todo on the content rung, not on the ladder below it", () => {
  // The ladder's first rung is "content", and a to-do pane has to reach it: a
  // fallthrough would persist it as a plain terminal and it would come back next
  // boot as a shell wearing the pane's name — the exact failure the `ssh` rung
  // was added for.
  assert.equal(
    persistedKindFor({
      contentKind: "todo",
      structured: false,
      ssh: false,
      orchRole: null,
      orchGroup: null,
      launchedCommand: false,
    }),
    "todo"
  );
  // And it stays content even when the pane carries things the lower rungs key
  // on — the rung is a precedence ladder, not a set of independent tests.
  assert.equal(
    persistedKindFor({
      contentKind: "todo",
      structured: false,
      ssh: true,
      orchRole: "worker",
      orchGroup: "g-1",
      launchedCommand: true,
    }),
    "todo"
  );
});

// ---------- #3319: the human's watch ----------

test("#3319: a watch rides the restore record — set, saved, and read back set", () => {
  // AC3's "survives an app restart" half, at the layer that provides it: the
  // flag is on the pane's own record, so encode -> decode returns it. The
  // fixture watches ONE of two panes on purpose — a round-trip that set every
  // pane's flag the same way would pass against an encoder that dropped the
  // field and a decoder that defaulted it to that same value.
  const watched: PersistedPane = { ...FILES_LEAF, name: "the one I care about", watched: true };
  const unwatched: PersistedPane = { ...FILES_LEAF, name: "the other one", watched: false };
  const state: PersistedTabs = {
    tabs: [
      {
        name: "t",
        color: null,
        layout: {
          kind: "split",
          dir: "row",
          weight: 1,
          children: [
            { kind: "leaf", weight: 1, pane: watched },
            { kind: "leaf", weight: 1, pane: unwatched },
          ],
        },
      },
    ],
    activeIndex: 0,
  };
  const back = decodeTabs(encodeTabs(state));
  const layout = back?.tabs[0].layout;
  assert.ok(layout?.kind === "split");
  const [a, b] = layout.children;
  assert.ok(a.kind === "leaf" && b.kind === "leaf");
  assert.equal(a.pane.watched, true, "the watched pane came back unwatched");
  assert.equal(b.pane.watched, false, "an unwatched pane came back watched");
});

test("#3319: a pre-#3319 snapshot reads as unwatched, not as undefined", () => {
  // Forward compatibility, and the direction that matters: every snapshot
  // written before this feature has no `watched` key at all. It must decode to
  // a real `false` — not `undefined` — because `Pane.capture()` writes the
  // decoded value straight back out, and a record that round-tripped
  // `undefined` would grow a key with no value in `tabs.json`.
  const legacy = { ...FILES_LEAF } as Record<string, unknown>;
  delete legacy.watched;
  const state = {
    tabs: [{ name: "t", color: null, layout: { kind: "leaf", weight: 1, pane: legacy } }],
    activeIndex: 0,
  };
  const back = decodeTabs(JSON.stringify(state));
  const leaf = back?.tabs[0].layout;
  assert.ok(leaf?.kind === "leaf");
  assert.equal(leaf.pane.watched, false);
  assert.ok("watched" in leaf.pane, "the decoded record must CARRY the field, not merely lack it");
});

test("#3319: a malformed watch decodes off rather than on", () => {
  // Default-OFF polarity, the same `lead` takes. A snapshot that invented a
  // watch would put a violet bar on a pane nobody marked, and the human would
  // have to hunt it down to clear it — there is no auto-clear by design.
  for (const bad of ["true", 1, {}, null, "yes"]) {
    const state = {
      tabs: [
        {
          name: "t",
          color: null,
          layout: { kind: "leaf", weight: 1, pane: { ...FILES_LEAF, watched: bad } },
        },
      ],
      activeIndex: 0,
    };
    const back = decodeTabs(JSON.stringify(state));
    const leaf = back?.tabs[0].layout;
    assert.ok(leaf?.kind === "leaf");
    assert.equal(leaf.pane.watched, false, `${JSON.stringify(bad)} decoded as a watch`);
  }
  // The positive control: the same fixture with a REAL `true` does come back
  // watched, so the loop above is measuring the coercion and not a decoder
  // that answers `false` to everything.
  const good = {
    tabs: [
      {
        name: "t",
        color: null,
        layout: { kind: "leaf", weight: 1, pane: { ...FILES_LEAF, watched: true } },
      },
    ],
    activeIndex: 0,
  };
  const leaf = decodeTabs(JSON.stringify(good))?.tabs[0].layout;
  assert.ok(leaf?.kind === "leaf");
  assert.equal(leaf.pane.watched, true);
});

/** A minimal, kind-agnostic leaf for the watch tests above. `files` because it
 *  is the simplest kind with no launch state — and because the watch is NOT
 *  gated on kind (`Pane.capture`), which a fixture built on an agent pane
 *  would not have shown. */
const FILES_LEAF: PersistedPane = {
  paneKind: "files",
  name: "loomux",
  cwd: "C:/Projects/loomux",
  command: null,
  argv: null,
  shellKind: null,
  sessionId: null,
  file: null,
  sshProfileId: null,
  forkOf: null,
  watched: false,
};
// ---------- #3318 F1: a forked agent leaf ----------

test("#3318 F1: a forked agent leaf round-trips its parent session, and a legacy record reads as not-a-fork", () => {
  // `forkOf` is the record's provenance AND the gate that discharges the
  // one-shot `--fork-session` flag on every later capture (see
  // `PersistedPane.forkOf`), so losing it across a restart would silently turn a
  // fork back into an ordinary pane whose line happens to carry that flag.
  const parent = "11111111-2222-3333-4444-555555555555";
  const child = "99999999-8888-7777-6666-555555555555";
  const forked: PersistedPane = {
    paneKind: "agent",
    name: "claude (fork)",
    cwd: "C:/repo",
    // The DISCHARGED line: a fork is recorded as the child's own plain resume,
    // never as the fork line it booted with.
    command: `claude --resume ${child}`,
    argv: null,
    shellKind: null,
    sessionId: child,
    file: null,
    sshProfileId: null,
    watched: false,
    forkOf: parent,
  };
  const state: PersistedTabs = {
    tabs: [{ name: "t", color: null, layout: { kind: "leaf", weight: 1, pane: forked } }],
    activeIndex: 0,
  };
  const back = decodeTabs(encodeTabs(state));
  const leaf = back?.tabs[0].layout;
  assert.ok(leaf?.kind === "leaf");
  assert.deepEqual(leaf.pane, forked);
});

test("#3318 F1: a pre-F1 record, and a blank or malformed forkOf, all decode as not-a-fork", () => {
  // Blank is treated as absent for `sshProfileId`'s reason — a session id names
  // something in a store, and "" names nothing while reading as a value — and
  // here it would also arm the one-shot rewrite on a pane nothing forked.
  for (const raw of [undefined, "", "   ", 7, null, {}]) {
    const pane: Record<string, unknown> = { paneKind: "agent", name: "a", cwd: null, command: "claude" };
    if (raw !== undefined) pane.forkOf = raw;
    const decoded = decodeTabs(
      JSON.stringify({
        tabs: [{ name: "t", color: null, layout: { kind: "leaf", weight: 1, pane } }],
        activeIndex: 0,
      })
    );
    const leaf = decoded?.tabs[0].layout;
    assert.ok(leaf?.kind === "leaf", `forkOf: ${JSON.stringify(raw)}`);
    assert.equal(leaf.pane.forkOf, null, `forkOf: ${JSON.stringify(raw)} must not survive`);
  }
  // The control: a REAL id does survive the same decode, so the loop above is
  // measuring the coercion rather than a field that is always nulled.
  const ok = decodeTabs(
    JSON.stringify({
      tabs: [
        {
          name: "t",
          color: null,
          layout: { kind: "leaf", weight: 1, pane: { paneKind: "agent", name: "a", cwd: null, command: "claude", forkOf: "p-1" } },
        },
      ],
      activeIndex: 0,
    })
  );
  const okLeaf = ok?.tabs[0].layout;
  assert.equal(okLeaf?.kind === "leaf" ? okLeaf.pane.forkOf : null, "p-1");
});

// ---------- #3980: the kept session id on an ssh leaf ----------

function keptLeaf(over: Record<string, unknown>): PersistedPane {
  return {
    paneKind: "ssh",
    name: "gpu",
    cwd: null,
    command: null,
    argv: null,
    shellKind: null,
    sessionId: null,
    file: null,
    sshProfileId: "m1",
    watched: false,
    forkOf: null,
    ...over,
  } as PersistedPane;
}

function keptRoundTrip(pane: PersistedPane): PersistedPane {
  const back = decodeTabs(
    encodeTabs({ tabs: [{ name: "t", color: null, layout: { kind: "leaf", weight: 1, pane } }], activeIndex: 0 })
  );
  const node = back?.tabs[0].layout;
  assert.ok(node?.kind === "leaf", "the leaf survives");
  return node.pane;
}

test("#3980 sshKeepId round-trips on an ssh leaf", () => {
  assert.equal(keptRoundTrip(keptLeaf({ sshKeepId: "orx-0123456789abcdef" })).sshKeepId, "orx-0123456789abcdef");
});

test("#3980 a malformed sshKeepId reads as absent, and the leaf still restores", () => {
  for (const bad of ["orx-0123", "orx-0123456789ABCDEF", "x; rm -rf ~", 42, null, ""]) {
    const back = keptRoundTrip(keptLeaf({ sshKeepId: bad }));
    assert.equal("sshKeepId" in back, false, JSON.stringify(bad));
    assert.equal(back.sshProfileId, "m1", "the control: the rest of the leaf is kept");
  }
});

test("#3980 another kind never carries sshKeepId, and an old snapshot has none", () => {
  const terminal = keptRoundTrip(keptLeaf({ paneKind: "terminal", sshProfileId: null, sshKeepId: "orx-0123456789abcdef" }));
  assert.equal("sshKeepId" in terminal, false);
  assert.equal("sshKeepId" in keptRoundTrip(keptLeaf({})), false);
});

test("#3980 keptSessionsOf finds every kept ssh leaf, in the trees and the docks, and nothing else", () => {
  const kept = (machine: string, id: string) => keptLeaf({ sshProfileId: machine, sshKeepId: id });
  const state: PersistedTabs = {
    tabs: [
      {
        name: "a",
        color: null,
        layout: {
          kind: "split",
          dir: "row",
          weight: 1,
          children: [
            { kind: "leaf", weight: 1, pane: kept("m1", "orx-0000000000000001") },
            { kind: "leaf", weight: 1, pane: keptLeaf({}) }, // an ssh pane that was not kept
            { kind: "leaf", weight: 1, pane: keptLeaf({ paneKind: "terminal", sshProfileId: null, sshKeepId: "orx-0000000000000009" }) },
          ],
        },
        docked: [kept("m2", "orx-0000000000000002")],
      },
      { name: "b", color: null, layout: { kind: "leaf", weight: 1, pane: kept("m1", "orx-0000000000000003") } },
      { name: "c", color: null },
    ],
    activeIndex: 0,
  };
  assert.deepEqual(keptSessionsOf(state), [
    { machine: "m1", id: "orx-0000000000000001" },
    { machine: "m2", id: "orx-0000000000000002" },
    { machine: "m1", id: "orx-0000000000000003" },
  ]);
  assert.deepEqual(keptSessionsOf({ tabs: [], activeIndex: 0 }), []);
});
