// A solo agent pane's backend identity (#271 W3 addendum, part A; per-repo since #3968).
//
// A solo pane is a standalone agent pane. It carries a channel-scoped MCP
// identity, and with the "Orrerix tools" toggle on, a per-repo task board and
// decision inbox. These wrappers mint, bind and adopt that identity: human-only
// Tauri commands, reached from the launcher's agent-pane spawn path
// (`soloPrepare`/`soloBind`) or from the pane-menu Connect gesture against a pane
// that has none yet (`soloAdopt`). See `OrchRegistry::solo_prepare`,
// `solo_bind` and `solo_adopt`.

import { reportHumanSession } from "./humansession";
import type { Pane } from "./pane";
import { invoke } from "./transport.ts";

/** The shared, board-less group a solo pane joins when it has no repo —
 *  solopane.rs's `SOLO_GROUP` (#271). */
export const SOLO_GROUP = "__solo__";

/** What `orch_solo_prepare` returns: the minted agent id, the per-CLI flag string
 *  to append to the launch line (empty for a delivery-only CLI), whether the pane
 *  is delivery-only, and its group: its repo's (#3968), or `__solo__` with none. */
export interface SoloPrepared {
  agent_id: string;
  mcp_args: string;
  delivery_only: boolean;
  group: string;
}

/** Mint a channel-scoped identity for a newly-launching standalone pane
 *  BEFORE it boots, so `mcp_args` can be appended to its command line. Call
 *  once per new agent pane, from the launcher's spawn path — never for
 *  terminal/content panes (#271 W3 addendum: "gate eager solo-prepare to
 *  agent panes only"). */
export const soloPrepare = (cli: string, cwd: string, name: string): Promise<SoloPrepared> =>
  invoke<SoloPrepared>("orch_solo_prepare", { cli, cwd, name });

/** Bind a just-spawned solo pane's pty to the `AgentEntry` `soloPrepare`
 *  created. Call right after `spawnPty` resolves. */
export const soloBind = (agentId: string, ptyId: number): Promise<void> =>
  invoke("orch_solo_bind", { agentId, ptyId });

/** Adopt an already-running pane (no channel identity yet — launched before
 *  this feature, or on a CLI the human didn't opt into channel tools for) as
 *  a delivery-only member, on its first Connect gesture. Idempotent by pty:
 *  re-adopting an already-adopted pty returns its existing agent id. */
export const soloAdopt = (
  ptyId: number,
  name: string,
  cwd: string,
  cli?: string | null,
  sessionId?: string | null
): Promise<{ agent_id: string }> =>
  invoke<{ agent_id: string }>("orch_solo_adopt", {
    ptyId,
    name,
    cwd,
    cli: cli ?? null,
    sessionId: sessionId ?? null,
  });

/** Start the solo-pane copilot autopilot consent watcher (#364): a copilot
 *  pane launched with `--autopilot` opens a blocking "Enable autopilot mode"
 *  dialog on its first message submit, and for a solo pane that's the human's
 *  own first Enter — nothing else would answer it. Call right after
 *  `spawnPty` resolves, whenever the pane is copilot AND the Autopilot
 *  checkbox was on (`AgentLaunchSpec.watchCopilotAutopilot`), independent of
 *  whether a channel identity (`soloBind`) was also minted for it. */
export const confirmSoloCopilotAutopilot = (ptyId: number, cli: string): Promise<void> =>
  invoke("orch_confirm_solo_copilot_autopilot", { ptyId, cli });

/** Adopt-on-connect (#271 W3 addendum, part A3): on the FIRST Connect gesture
 *  against an agent pane with no channel identity yet — launched before this
 *  feature, or on a CLI the launcher didn't eagerly mint one for — register it
 *  as a delivery-only member so it stops hitting `NOT_CAPABLE_REASON`. A no-op
 *  for a pane that already has an identity, and for a shell/content pane
 *  (`!pane.isAgentPane`) — those stay not-capable, per the addendum's
 *  Worker-split note. Best-effort: a failed adopt just leaves the menu showing
 *  `NOT_CAPABLE_REASON` this time, retried on the next right-click. */
export async function adoptIfEligible(pane: Pane): Promise<void> {
  if (pane.channelAgentAgentId) return;
  if (!pane.isAgentPane || pane.ptyId === null) return;
  try {
    // The pane's CLI and session go with the adoption, so the usage row reads the
    // pane's own transcript store rather than the class default (#3837 review N1).
    const { agent_id } = await soloAdopt(pane.ptyId, pane.name, pane.workdir ?? "", pane.agentCli, pane.sessionId);
    // Adopted panes are ALWAYS delivery-only (soloAdopt mints no token) — see
    // `OrchRegistry::solo_adopt`.
    pane.setChannelAgent({ group: SOLO_GROUP, agentId: agent_id, role: "solo", canSend: false });
    reportHumanSession(pane);
  } catch {
    /* best-effort — falls back to NOT_CAPABLE this time */
  }
}
