// The omp live-session follow (#3983): an omp rewind, edit or retry moves a pane
// to a new session id, and the pane must take it. The rules are pure
// (`src/ompfollow.ts`); `src/main.ts` is DOM glue with no unit test, so each
// call that makes a follow happen is pinned as source text, as
// `test/agyfollowwiring.test.ts` does for Antigravity.
import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { followOmpPane, followOmpPanes, restoredOmpSession, type OmpFollowable } from "../src/ompfollow.ts";

/** A pane as the follow sees one, counting the moves it takes. */
function pane(agentCli: string | null, sessionId: string | null): OmpFollowable & { moves: string[] } {
  const p = {
    agentCli,
    sessionId,
    workdir: "/r",
    moves: [] as string[],
    adoptMovedSessionId(id: string): boolean {
      p.moves.push(id);
      p.sessionId = id;
      return true;
    },
  };
  return p;
}

const answers = (id: string | null) => async () => id;

test("an omp pane takes the id its session moved to", async () => {
  const p = pane("omp", "old");
  const asked: [string, string | null][] = [];
  const moved = await followOmpPane(p, async (id, cwd) => {
    asked.push([id, cwd]);
    return "new";
  });
  assert.equal(moved, "new");
  assert.equal(p.sessionId, "new");
  assert.deepEqual(asked, [["old", "/r"]]);
});

test("nothing moves without a move to report", async () => {
  for (const read of [answers("old"), answers(null), async () => Promise.reject(new Error("no"))]) {
    const p = pane("omp", "old");
    assert.equal(await followOmpPane(p, read), null);
    assert.deepEqual(p.moves, []);
  }
});

test("only an omp pane with a session is read", async () => {
  let reads = 0;
  const read = async () => {
    reads++;
    return "new";
  };
  await followOmpPanes([pane("pi", "a"), pane("claude", "b"), pane(null, "c"), pane("omp", null)], read);
  assert.equal(reads, 0);
  await followOmpPanes([pane("omp", "d")], read);
  assert.equal(reads, 1, "control: an omp pane is read");
});

test("a pane that changed session while the read was in flight keeps what it has", async () => {
  const p = pane("omp", "old") as { sessionId: string | null; moves: string[] } & OmpFollowable;
  const moved = await followOmpPane(p, async () => {
    p.sessionId = "respawned";
    return "new";
  });
  assert.equal(moved, null);
  assert.equal(p.sessionId, "respawned");
});

test("a restored omp pane resumes where its session went; every other pane keeps its id", async () => {
  const omp = { command: "omp --yolo --session-id old", argv: null, cwd: "/r" };
  assert.equal(await restoredOmpSession(omp, "old", answers("new")), "new");
  assert.equal(await restoredOmpSession(omp, "old", answers(null)), "old");
  assert.equal(await restoredOmpSession(omp, "old", async () => Promise.reject(new Error("no"))), "old");
  const claude = { command: "claude --session-id old", argv: null, cwd: "/r" };
  assert.equal(await restoredOmpSession(claude, "old", answers("new")), "old");
});

test("main.ts and channels.ts follow at each point a pane's session id is used", () => {
  const read = (rel: string) => readFileSync(new URL(`../${rel}`, import.meta.url), "utf8").replace(/\r\n/g, "\n");
  const main = read("src/main.ts");
  assert.match(main, /const sessionId = await restoredOmp\(a, /, "a restore resolves before its resume line is built");
  assert.match(main, /setInterval\(\(\) => void Promise\.all\(\[reconcileSessionIds\(\), followLiveOmpPanes\(/);
  assert.match(main, /void followOmp\(pane\);/, "the exit takes the last move");
  assert.match(read("src/channels.ts"), /\?\? \(await followOmp\(pane\)\) \?\?/, "Fork session forks the live session");
  assert.match(read("src/panefollow.ts"), /invoke<string \| null>\("omp_live_session", \{ sessionId, cwd \}\)/);
});
