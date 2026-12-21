// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Attaching to an ended (archived) Room reopens it on the kernel, so a client that lost its attachment asks first whether the
// Room has ended: a read of the state never reopens one.
import type { KernelLink } from "../platform/kernel-link.js"
import { record } from "./room-state.js"

/** A read that failed is asked again after these pauses (a link that just came back often drops the first request). */
export const endedReadPauses = [250, 750]

/**
 * True when the kernel says this Room has ended. A failed read is never "not ended": it is asked again, and a Room whose state
 * stays unreadable rejects with the last failure, so the caller waits and asks again instead of attaching.
 */
export async function roomEnded(link: Pick<KernelLink, "send">, roomId: string): Promise<boolean> {
  for (let attempt = 0; ; attempt++) {
    try {
      const reply = await link.send<Record<string, unknown>>({ GetSessionState: { session_id: roomId } })
      return record(record(reply.SessionState)?.session)?.status === "Ended"
    } catch (error) {
      const pause = endedReadPauses[attempt]
      if (pause === undefined) throw error
      await new Promise(resolve => setTimeout(resolve, pause))
    }
  }
}
