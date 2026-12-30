// The remote mark in a pane header (#3987): what an SSH pane's chip says, and when it shows
// only its glyph. Pure and DOM-free; `panebadges.ts` owns the element. The header's fold
// ladder: docs/design/pane-header.md.

import { rewriteDestination } from "./machinepowermodel.ts";
import type { SshProfile } from "./sshprofile.ts";

export const REMOTE_CHIP_GLYPH = "⇄";

/** The name shown while, or when, the saved machine cannot be read. */
export const REMOTE_CHIP_NO_NAME = "remote";

/** A header narrower than this shows the glyph alone. */
export const REMOTE_CHIP_NAME_MIN_HEADER_W = 340;

/** Whether a header of `width` px shows the glyph alone. Decided from the header's width
 *  only, never from the fold stage: the chip's own width is an input of the fold, and a chip
 *  that changed with the stage would make the fold flap. A width of 0 (a hidden tab) says
 *  nothing and reads as wide. */
export function remoteChipCompact(width: number): boolean {
  return width > 0 && width < REMOTE_CHIP_NAME_MIN_HEADER_W;
}

/** The address to show for `machine`: the one the last launch resolved, else the saved one.
 *  A machine with a resolve-host command has no saved address that means anything, so it
 *  shows none until a launch resolves it. */
export function remoteChipHost(machine: SshProfile, resolvedHost: string | null): string | null {
  if (resolvedHost !== null) return rewriteDestination(machine.destination, resolvedHost);
  return machine.resolveHost && machine.resolveHost.length > 0 ? null : machine.destination;
}

export interface RemoteChipView {
  label: string;
  title: string;
}

/** The chip of a remote pane: the machine's name, and a tooltip with its address. */
export function remoteChipView(name: string | null, host: string | null): RemoteChipView {
  const label = name?.trim() || REMOTE_CHIP_NO_NAME;
  const where = name?.trim() ? label : "a saved machine that could not be read";
  const address = host ? ` (${host})` : "";
  return { label, title: `Remote pane. It runs on ${where}${address}, not on this PC.` };
}
