// Capturing a live pane as its persisted record (#194), split out of pane.ts
// (#3498 F1). `Pane.capture()` delegates here; panerestore.ts decides what each
// record becomes on restore, and this module is its other half — what goes INTO
// the record. Reads only the retained launch inputs plus the live cwd — no
// geometry, no PTY — so it is safe under the no-resize invariant.
//
// Not DOM-free (it reads a live `Pane`), so it stays out of panerestore.ts, whose
// DOM-free contract is what lets test/panerestore.test.ts run under node.
// Design note: docs/design/session-restore.md; layout conventions:
// docs/design/module-layout.md.

import { type PersistedPane } from "./tabstore";
import { forkRecordCommand } from "./panerestore";
import type { Pane } from "./pane";

/** Capture this pane as a serializable record for the persisted layout (#194).
 *  Reads only the retained launch inputs plus the live cwd — no geometry, no
 *  PTY — so it is safe under the no-resize invariant and works even on a hidden
 *  tab. Returns null for a welcome (setup-state) pane: it has no chosen kind
 *  yet, so there is nothing to restore. main.ts pairs these with the flex
 *  weights from grid.layoutSnapshot() to build the PersistedLayoutNode tree;
 *  panerestore.ts decides what each record becomes on restore. */
export function capturePane(pane: Pane): PersistedPane | null {
  if (pane.isWelcome) return null;
  // A dormant restore placeholder persists exactly as it came in, so a session
  // closed without resuming offers the identical restore next boot.
  // …except for the watch (#3319), which is the human's and not the dormant
  // session's: a Reconnect card is exactly the kind of pane someone marks
  // ("come back and resume this one"), and re-emitting the record verbatim
  // would drop that mark on the next capture with nothing to show for it.
  // `isWatched` is seeded FROM this record on restore, so a placeholder
  // nobody touched re-emits the identical value.
  if (pane.dormantRecord) return { ...pane.dormantRecord, watched: pane.watched };
  const kind = pane.liveKind();
  const forked = forkRecordCommand(pane.spawnCommand, pane.spawnArgv, pane.agentSessionId, pane.forkOf);
  return {
    paneKind: kind,
    name: pane.name,
    // An SSH pane records NO cwd (#887 S4). Its local working directory is
    // deliberately home (the repo is on the far end and no local path stands
    // for it — plan part 4a), and its remote directory is the profile's, not a
    // field of this record. A captured local cwd could only ever be a folder
    // the human never picked, restored into a pane that hides it.
    cwd: kind === "ssh" ? null : pane.cwdRaw,
    // #3318 F1: an agent pane's line goes through the one-shot fork
    // discharge on its way into the record. For every pane that is not
    // loomux's own fork — which is every pane but one gesture's output —
    // `forkRecordCommand` returns both halves byte-identical, so this is the
    // same capture it always was. For a fork, it is what stops the record
    // re-forking on the next restart (see `PersistedPane.forkOf`).
    command: kind === "agent" ? forked.command : null,
    argv: kind === "agent" ? forked.argv : null,
    shellKind: kind === "terminal" ? pane.spawnShellKind : null,
    // Captured for an SSH pane too (#887 S4), where it is the id loomux minted for a
    // REMOTE claude — the one session mechanism that survives the trip through
    // ssh, because it travels on the command line rather than in a local store
    // (`sshMintsSessionId`). A remote copilot/opencode pane captures null here
    // and reconnects to a fresh conversation, honestly.
    sessionId: kind === "agent" || kind === "ssh" ? pane.agentSessionId : null,
    // #3930: the spawn's hook key, so a restore can read the pane's record (an
    // Antigravity pane only). Absent, not null, for every other pane.
    ...(kind === "agent" && pane.agyHookKey ? { agyHookKey: pane.agyHookKey } : {}),
    // An editor pane's OPEN FILE (#217) — a path, never a buffer. Without it a pane
    // opened on `src/pane.ts` (and titled after it) restores as a bare tree that
    // names a file it isn't showing. The file is re-read from disk on restore; what
    // was typed and not saved is deliberately not persisted (panerestore.ts).
    file: kind === "editor" ? pane.editorPaneView?.openPathRel ?? null : null,
    // The saved CONNECTION an ssh pane belongs to (#887 S4) — the whole of what
    // a reconnect needs, alongside the session id above. Not a command line:
    // see `PersistedPane.sshProfileId` for why the profile is what gets
    // re-derived and a captured argv would be actively wrong to replay.
    sshProfileId: kind === "ssh" ? pane.sshProfileId : null,
    // #3951: what a Run on launch ran there, so Reconnect rebuilds the same line.
    ...(kind === "ssh" && pane.sshRemote ? { sshRemote: pane.sshRemote } : {}),
    // #3980: the kept session, so a restore attaches to it and a close ends it.
    ...(kind === "ssh" && pane.sshKeepId ? { sshKeepId: pane.sshKeepId } : {}),
    // The human's watch (#3319). Deliberately NOT gated on `kind`, unlike
    // every field above it: those are per-kind launch inputs that would be
    // meaningless or actively wrong on another kind's record, and this is a
    // mark the human puts on a PANE. Someone who marks the editor pane
    // holding the file they were mid-way through means it, and a gate would
    // silently drop that watch on restart rather than refuse it visibly.
    watched: pane.watched,
    // #3318 F1. Gated on the agent kind, and recorded even after the fork flag it
    // gates has been discharged out of the command line above: it is this pane's
    // provenance, and the gate that keeps the discharge idempotent across every
    // later capture.
    forkOf: kind === "agent" ? pane.forkedFrom : null,
  };
}
