// Typed forks (#3898, #3930): the DOM-side half of opening one: typing copilot's
// `/fork <marker>` or agy's `/fork` into a just-opened Solo fork pane, and deciding
// what happens to that pane from the backend's verdict. The pure half is
// `src/typedfork.ts` (copilot's marker) and `src/typedforkfate.ts` (the pane's fate);
// the backend door is `OrchRegistry::deliver_solo_fork`. Validated by hand, like the
// rest of the pane-open glue in `main.ts` (`openForkedPane`), which calls this.
//
// Design note: docs/design/session-fork.md, "copilot: a typed fork" and "The submit, and
// the command menu".

import { invoke } from "./transport.ts";
import type { Pane } from "./pane";
import { SOLO_GROUP, confirmSoloCopilotAutopilot, soloAdopt, soloBind } from "./orchestration";
import { programFromRestore, shouldWatchCopilotOnRestore } from "./panerestore";
import { typedForkNeedsIdentity, typingIdentityCall } from "./typedfork";
import { typedForkFate, type TypedForkState } from "./typedforkfate.ts";
import { followAgyConversation } from "./agyhooklearn.ts";
import { listSessions } from "./pty.ts";
import { showToast } from "./toast";

/** Type a typed fork's command into the pane, and return the backend's verdict on its
 *  submit (#3930). The backend waits for the submit, up to its bound, before it answers.
 *  It rejects when nothing was queued, so nothing was typed. */
const orchSoloForkDeliver = (agentId: string, parentSession: string, marker: string): Promise<TypedForkState> =>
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

/** Whether the typed fork's child is positively seen (#3930): for agy, the pane's record
 *  now names a conversation other than the parent; for copilot, a session carries the
 *  marker as its title. Any other CLI has no such evidence. */
async function childSeen(pane: Pane, marker: string): Promise<boolean> {
  if (pane.agentCli === "agy") return (await followAgyConversation(pane)) !== null;
  if (pane.agentCli === "copilot") return (await listSessions().catch(() => [])).some((s) => s.title === marker);
  return false;
}

/** What `typeForkInto` did with the pane (#3930): "confirmed" is a fork, "failed" closed
 *  it, and "unconfirmed" left it open and unrecorded. */
export type TypedForkOutcome = "confirmed" | "failed" | "unconfirmed";

/** Type `/fork <marker>` into THIS pane, never the source, once it is open, and settle
 *  the pane's fate.
 *
 *  The order is the contract: the solo bind is awaited, the copilot autopilot watcher
 *  starts for an autopilot line, and `noteTypedFork` stamps the marker and the
 *  reconciler's eligibility clock before the delivery is queued. The backend then
 *  answers with the submit's state. A refusal before anything was queued closes the pane.
 *  A "not-submitted" state closes it too. An "unconfirmed" state leaves the pane open, not
 *  recorded as the fork, unless its child is positively seen. Resolves once settled. */
export async function typeForkInto(
  pane: Pane,
  remint: { command?: string; argv?: string[]; channelAgent?: { agentId: string } },
  forkOf: string,
  marker: string,
  close: () => void
): Promise<TypedForkOutcome> {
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
    let state: TypedForkState | null = null;
    try {
      await soloBind(agentId, pane.ptyId);
      if (shouldWatchCopilotOnRestore(remint.command ?? null, remint.argv ?? null)) {
        void confirmSoloCopilotAutopilot(pane.ptyId, "copilot").catch(() => {
          /* best-effort — see confirmSoloCopilotAutopilot's own doc comment */
        });
      }
      pane.noteTypedFork(marker);
      state = await orchSoloForkDeliver(agentId, forkOf, marker);
    } catch (err) {
      why = `${String(err)}.`;
    }
    if (state !== null) {
      // Only an unconfirmed submit asks the record whether the child exists. A human who typed
      // into the pane has made the record's change, so that change is never read as the fork.
      const fate = typedForkFate(state, state === "unconfirmed" && (await childSeen(pane, marker)));
      if (fate === "fork") return "confirmed";
      if (fate === "close") {
        close();
        showToast("The /fork was not submitted, so the new pane was closed. The original is untouched.", "error");
        return "failed";
      }
      // It may have forked, and nothing confirms it. The pane is kept and is not recorded as
      // the fork's child (#3930). Its parent stays, so its saved command never resumes the
      // parent. Its marker stays too, so the reconciler binds only the child it names. A
      // human-typed pane drops the marker: nothing names it the child.
      pane.forkUnrecorded = true;
      if (state === "human-typed") pane.forkMarker = null;
      showToast(
        state === "human-typed"
          ? "The /fork could not be confirmed, because you typed into the new pane first. It is open and may still show the original conversation. It is not recorded as a fork."
          : "The /fork could not be confirmed. The new pane is open, and it may still show the original conversation. It is not recorded as a fork.",
        "error"
      );
      return "unconfirmed";
    }
  }
  close();
  showToast(`Fork failed: ${why} The new pane was closed; the original is untouched.`, "error");
  return "failed";
}
