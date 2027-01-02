// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import type { KernelLink } from "../platform/kernel-link.js"
import { getSessionHistoryBlobContentRequest, getSessionHistoryBlobContentsRequest, type SessionHistoryBlobContent, type SessionHistoryOutlineBlob } from "@chariox/kernel-transport/session-history-requests"
import { parseSessionHistoryBlobContentResponse } from "./history.js"
import { sharedOutlineFitLoader, type OutlineFitLoader } from "./load-outline-fit.js"

type Read = { readonly blobId: string; readonly estimatedBytes: number; readonly resolve: (blob: SessionHistoryBlobContent) => void; readonly reject: (error: unknown) => void }

const maxBatchEntries = 64
// Leave room under the relay's 1 MiB cap for JSON escaping and per-entry metadata.
const maxBatchBytes = 768 * 1024

/** A pane asks for its visible outputs together, in batches the relay can carry. */
export function historyBlobReader(
  link: Pick<KernelLink, "send">,
  sessionId: string,
  outlineFitLoader: OutlineFitLoader = sharedOutlineFitLoader,
) {
  const queued = new Map<string, Read[]>()
  const flush = async () => {
    const agents = [...queued]
    queued.clear()
    await Promise.all(agents.flatMap(([agentId, reads]) => {
      const batches: Read[][] = []
      let batch: Read[] = [], bytes = 0
      for (const read of reads) {
        if (batch.length && (batch.length === maxBatchEntries || bytes + read.estimatedBytes > maxBatchBytes)) {
          batches.push(batch)
          batch = []; bytes = 0
        }
        batch.push(read); bytes += read.estimatedBytes
      }
      if (batch.length) batches.push(batch)
      const sendBatch = async (currentBatch: Read[]): Promise<void> => {
        try {
          const ids = currentBatch.map(read => read.blobId)
          const response = await link.send<Record<string, unknown>>(currentBatch.length === 1
            ? getSessionHistoryBlobContentRequest(sessionId, agentId, ids[0]!)
            : getSessionHistoryBlobContentsRequest(sessionId, agentId, ids))
          const payload = response.SessionHistoryBlobContents as { readonly blobs?: unknown } | undefined
          const pages = payload?.blobs
          const blobs = currentBatch.length === 1 ? [parseSessionHistoryBlobContentResponse(response, ids[0]!)]
            : Array.isArray(pages) && pages.length === currentBatch.length
              ? currentBatch.map(read => parseSessionHistoryBlobContentResponse({ SessionHistoryBlobContent: pages.find((blob: SessionHistoryBlobContent) => blob?.blob_id === read.blobId) }, read.blobId))
              : null
          if (!blobs) throw new Error("The machine returned incomplete history outputs.")
          currentBatch.forEach((read, i) => read.resolve(blobs[i]!))
        } catch (error) {
          if (currentBatch.length > 1) {
            const fit = await outlineFitLoader.load().catch(() => null)
            if (fit?.isReplyTooLargeError(error)) {
              const mid = Math.ceil(currentBatch.length / 2)
              await Promise.all([sendBatch(currentBatch.slice(0, mid)), sendBatch(currentBatch.slice(mid))])
              return
            }
          }
          currentBatch.forEach(read => read.reject(error))
        }
      }
      return batches.map(sendBatch)
    }))
  }
  return (agentId: string, blob: SessionHistoryOutlineBlob) => new Promise<SessionHistoryBlobContent>((resolve, reject) => {
    if (queued.size === 0) queueMicrotask(() => { void flush() })
    const reads = queued.get(agentId) ?? []
    reads.push({ blobId: blob.blob_id, estimatedBytes: blob.total_chars * 6 + blob.entry_count * 256, resolve, reject })
    queued.set(agentId, reads)
  })
}
