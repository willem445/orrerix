// Files dropped from the system's file manager onto the terminal of an SSH pane (#3979): each
// regular file is uploaded to the pane's machine and the remote paths are typed into the
// prompt, through the same run as an image paste (remotepaste.ts). DOM glue, validated by hand;
// the rules live in remotepastemodel.ts. Design note: docs/design/remote-image-paste.md.
//
// One subscription for the window, started by the first pane that registers. Each pane
// registers itself from its `PaneCompose` (panecompose.ts), so this module needs no list of
// panes from main.ts. The window does nothing else with a drop, so this module hit-tests the
// point itself: only a point on a pane's terminal counts. A point inside a visible pane view
// (`.git-overlay`) is left to that view: the Files view owns its own drops
// (`TransferView.onSystemDrop`), and the two must never both act on one drop.

import { onFileDrop } from "./transport.ts";
import { remoteImagePasteApplies } from "./remotepastemodel";
import { pasteFacts, refreshRemoteShells, runRemotePaste } from "./remotepaste";
import type { Pane } from "./pane";

/** The registered panes. A closed pane leaves at the next registration or the next drop. */
const panes = new Set<Pane>();
let started = false;

function prune(): void {
  for (const p of panes) if (p.disposed) panes.delete(p);
}

/** The pane whose terminal is at the point `x, y` (CSS pixels), or null. A hidden pane (a
 *  background tab) is never the element at a point, so every registered pane may be asked. */
function paneAt(x: number, y: number): Pane | null {
  const hit = document.elementFromPoint(x, y);
  if (!hit) return null;
  const overlay = hit.closest(".git-overlay");
  if (overlay instanceof HTMLElement && !overlay.hidden) return null;
  for (const p of panes) if (!p.disposed && p.termEl.contains(hit)) return p;
  return null;
}

/** Let drops on `pane`'s terminal reach the remote paste. The first call starts the one window
 *  listener, and reads every machine's shell once, so the first Alt+V of the session already
 *  knows a `cmd` machine. */
export function watchPaneForDrops(pane: Pane): void {
  prune();
  panes.add(pane);
  if (started) return;
  started = true;
  void refreshRemoteShells();
  void onFileDrop((drop) => {
    prune();
    const target = paneAt(drop.x, drop.y);
    if (target === null || !remoteImagePasteApplies(pasteFacts(target), "drop")) return;
    void runRemotePaste(target, { drop: drop.paths });
  });
}
