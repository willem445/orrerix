// Typed forks (#3898): the DOM-side half of opening one — typing copilot's
// `/fork <marker>` into a just-opened Solo fork pane. The pure half (the
// marker) is `src/typedfork.ts`; the backend door is
// `OrchRegistry::deliver_solo_fork`. Validated by hand, like the rest of the
// pane-open glue in `main.ts` (`openForkedPane`), which calls this.
//
// Design note: docs/design/session-fork.md, "copilot: a typed fork".

import { invoke } from "./transport.ts";
import type { Pane } from "./pane";
import { SOLO_GROUP, confirmSoloCopilotAutopilot, soloAdopt, soloBind } from "./orchestration";
import { programFromRestore, shouldWatchCopilotOnRestore } from "./panerestore";
import { typedForkNeedsIdentity, typingIdentityCall } from "./typedfork";
import { showToast } from "./toast";

/** Type a typed fork's command into a just-opened Solo fork pane, through the
 *  backend's delivery pipeline (readiness wait, copilot's focus-in prefix, echo
 *  check, submit confirm) rather than a raw pty write. The backend builds the
 *  text from its own row and refuses anything but a bound Solo pane on a
 *  typed-fork CLI and a marker in `forkMarker`'s grammar. Resolves once the submit
 *  is confirmed. It rejects when the submit is not confirmed within the backend's
 *  bound (#3930), so the caller closes the pane instead of leaving it on the parent.
 *  Module-private: `typeForkInto` is its only caller. */
const orchSoloForkDeliver = (agentId: string, parentSession: string, marker: string): Promise<void> =>
  invoke("orch_solo_fork_deliver", { agentId, parentSession, marker });

/** A delivery-only Solo identity for a typed fork's pane, minted when the re-mint
 *  gave none. It adopts the pane's pty and mints no token, so the pane can never be
 *  a channel sender. Null when there is nothing to adopt or the adopt fails, which
 *  leaves `typeForkInto` to close the pane and say why. */
async function mintTypingIdentity(
  pane: Pane,
  program: string
): Promise<{ group: string; agentId: string; role: string; canSend: boolean } | null> {
  const call = typingIdentityCall({ ptyId: pane.ptyId, name: pane.name, cwd: pane.cwdForRooting }, program);
  if (!call) return null;
  try {
    const { agent_id } = await soloAdopt(call.ptyId, call.name, call.cwd, call.cli, call.sessionId);
    return { group: SOLO_GROUP, agentId: agent_id, role: "solo", canSend: false };
  } catch {
    return null;
  }
}

/** Type `/fork <marker>` into THIS pane — never the source — once it is open.
 *
 *  The order is the contract: the solo bind is AWAITED here, and is the typed
 *  fork's only bind (`openForkedPane` skips the remint's fire-and-forget `bind`
 *  thunk for a typed fork, since the backend refuses to type into an agent with
 *  no pty and a race with that thunk would be a second, unordered bind); the copilot autopilot watcher starts for an autopilot line exactly
 *  as a restored pane's does (the consent dialog opens on the first submit, and
 *  this `/fork` is that submit); and `noteTypedFork` stamps the marker and the
 *  reconciler's eligibility clock BEFORE the delivery is queued — the child
 *  cannot exist earlier, and must not be missed because the clock was late.
 *
 *  On any failure nothing was queued, so the pane is resuming the parent and
 *  will never be told to fork: `close` removes it rather than leave two panes
 *  in one session, and the human is told. That includes a pane whose Solo
 *  identity could not be minted — best-effort for every other fork, but here
 *  the identity is the only thing that can type the `/fork`, so without one
 *  the "fork" would be a second pane in the parent's session. Resolves once the
 *  fork is confirmed (#3930): a typed fork's submit is waited for, not assumed. */
export async function typeForkInto(
  pane: Pane,
  remint: { command?: string; argv?: string[]; channelAgent?: { agentId: string } },
  forkOf: string,
  marker: string,
  close: () => void
): Promise<boolean> {
  // #3919: the re-mint gives an identity only for a line with an MCP flag, so an
  // agy line, or a copilot line launched with Channel tools off, has none. Mint a
  // delivery-only one and give it to the pane. No MCP arguments are appended, so the
  // pane keeps no channel tools.
  const program = programFromRestore(remint.command ?? null, remint.argv ?? null);
  const minted = typedForkNeedsIdentity(true, remint.channelAgent !== undefined, program)
    ? await mintTypingIdentity(pane, program ?? "")
    : null;
  if (minted) pane.setChannelAgent(minted);
  const agentId = (minted ?? remint.channelAgent)?.agentId;
  let why = "the new pane has no terminal identity to type /fork through.";
  if (agentId && pane.ptyId !== null) {
    try {
      await soloBind(agentId, pane.ptyId);
      if (shouldWatchCopilotOnRestore(remint.command ?? null, remint.argv ?? null)) {
        void confirmSoloCopilotAutopilot(pane.ptyId, "copilot").catch(() => {
          /* best-effort — see confirmSoloCopilotAutopilot's own doc comment */
        });
      }
      pane.noteTypedFork(marker);
      await orchSoloForkDeliver(agentId, forkOf, marker);
      return true;
    } catch (err) {
      why = `${String(err)}.`;
    }
  }
  close();
  showToast(`Fork failed: ${why} The new pane was closed; the original is untouched.`, "error");
  return false;
}
