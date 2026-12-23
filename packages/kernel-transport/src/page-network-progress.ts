// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
// one page-wide answer to "are bytes still arriving?". Boot and slow-link states judge a stall by
// silence, never by a fixed deadline: a slow link that keeps delivering is working, not failing.
import { pageRuntimeState } from "./page-runtime-state.js"

const state = pageRuntimeState("network-progress", () => ({ at: -Infinity }))

/** Bytes arrived (a relay chunk, a finished request). */
export function notePageNetworkProgress(at = performance.now()): void {
  if (!Number.isNaN(at)) state.at = at
}
export const pageNetworkProgressAt = (): number => state.at

// A heartbeat or a small answer says the socket lives; it moves nothing a slow link is waiting for.
const transferFrameBytes = 1024
/** A frame of a real transfer (a chunk, a large answer) arrived. */
export function notePageFrameBytes(data: unknown): void {
  const size = typeof data === "string"
    ? data.length
    : data instanceof ArrayBuffer
      ? data.byteLength
      : ArrayBuffer.isView(data)
        ? data.byteLength
        : typeof Blob !== "undefined" && data instanceof Blob
          ? data.size
          : 0
  if (size >= transferFrameBytes) notePageNetworkProgress()
}
