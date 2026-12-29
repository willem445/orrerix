// The wiring between the remote section of the Sessions tab (#3987) and the window: which
// panes are on a machine, how to show one and how to open one. `main.ts` supplies the
// window's own functions, so no decision lives here.

import type { Pane, PaneEvents } from "./pane";
import type { PaneRef } from "./remotelistmodel.ts";
import type { RemoteSectionHost } from "./remoteopen";
import type { Workspace } from "./workspace";

export interface RemoteHostDeps {
  /** Every tab, read at each call. */
  workspaces(): readonly Workspace[];
  active(): Workspace;
  events(ws: Workspace): PaneEvents;
  /** Show a pane, in its tab: a human click. */
  reveal(ws: Workspace, pane: Pane): void;
  /** A pane was opened: handle a process that has already exited. */
  opened(ws: Workspace, pane: Pane): void;
}

export function remoteSectionHost(deps: RemoteHostDeps): RemoteSectionHost {
  return {
    panes(): PaneRef[] {
      return deps.workspaces().flatMap((ws) =>
        ws.grid.allPanes().flatMap((pane) => {
          // A restored card nobody has reconnected holds its ids in its record.
          const machine = pane.sshProfile ?? pane.dormantRecord?.sshProfileId ?? null;
          if (machine === null) return [];
          return [
            {
              key: pane.key,
              machine,
              keepId: pane.keptSession?.id ?? null,
              sessionId: pane.facts().sessionId ?? pane.dormantRecord?.sessionId ?? null,
              live: !pane.isDormant && !pane.exited,
            },
          ];
        })
      );
    },
    showPane(key) {
      for (const ws of deps.workspaces()) {
        const pane = ws.grid.allPanes().find((p) => p.key === key);
        if (pane) return deps.reveal(ws, pane);
      }
    },
    async openPane(opts) {
      const ws = deps.active();
      const pane = await ws.grid.openPane(opts, deps.events(ws), ws.grid.paneCount >= 2 ? "column" : "row");
      deps.opened(ws, pane);
    },
  };
}
