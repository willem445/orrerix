// Typed bridge to the file transfer backend (#3962). The commands run the OpenSSH `sftp` client
// in batch mode and stream their progress as `remote-xfer` events (`remotexfer.rs`). Like
// `fileapi.ts` and `filemgr.ts`, this is the one place that names those commands; everything
// else calls the wrappers, which call the seam (`transport.ts`).
//
// The two directions take DIFFERENT path types (`LocalPath`, `RemotePath`), so a path of one
// side cannot be passed for the other: that is a compile error, not a review find.

import { invoke, listen, type UnlistenFn } from "./transport.ts";
import type { LocalPath, RemotePath, XferEventLike } from "./transfermodel.ts";

export type { XferEventLike };

/** The request the backend takes. Mirrors `XferRequest` in `remotexfer.rs`. */
interface XferRequest {
  kind: "upload" | "download" | "mkdir";
  hostArgs: string[];
  localDir: string;
  remoteDir: string;
  names: string[];
}

/** Monotonic job numbers, unique across every transfer view in the window, so the single
 *  `remote-xfer` event stream can be told apart by id. */
let xferSeq = 0;
export const nextXferId = (): number => ++xferSeq;

const start = (id: number, request: XferRequest): Promise<void> =>
  invoke<void>("remote_xfer_start", { id, request });

/** Start copying `names` from the local folder `localDir` into the remote folder `remoteDir`.
 *  Resolves as soon as the job is started; progress and the end arrive as events with this
 *  `id`. Rejects, with one paragraph, for a request that cannot run (a machine whose options
 *  the transfer cannot use, no `sftp` client). */
export const startUpload = (
  id: number,
  hostArgs: string[],
  localDir: LocalPath,
  remoteDir: RemotePath,
  names: string[]
): Promise<void> => start(id, { kind: "upload", hostArgs, localDir, remoteDir, names });

/** Start copying `names` from the remote folder `remoteDir` into the local folder `localDir`. */
export const startDownload = (
  id: number,
  hostArgs: string[],
  localDir: LocalPath,
  remoteDir: RemotePath,
  names: string[]
): Promise<void> => start(id, { kind: "download", hostArgs, localDir, remoteDir, names });

/** Start making the folder `name` inside the remote folder `remoteDir`. A name that exists
 *  fails the job. */
export const startMkdir = (id: number, hostArgs: string[], remoteDir: RemotePath, name: string): Promise<void> =>
  start(id, { kind: "mkdir", hostArgs, localDir: "", remoteDir, names: [name] });

/** Stop job `id`. Idempotent: a job that has ended is not found, which is fine. The job ends
 *  with an event that says it was cancelled. */
export const cancelXfer = (id: number): Promise<void> => invoke<void>("remote_xfer_cancel", { id });

/** The home folder of this PC, or null: where the local panel starts. */
export const xferHome = (): Promise<string | null> => invoke<string | null>("remote_xfer_home");

/** Subscribe to every job's events. Match them by `id`. */
export const onXferEvent = (cb: (e: XferEventLike) => void): Promise<UnlistenFn> =>
  listen<XferEventLike>("remote-xfer", (e) => cb(e.payload));
