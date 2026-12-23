// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import type { KernelLink } from "../platform/kernel-link.js"
import { record, roomCollaborators } from "./room-state.js"

/** The Room flyout lists the kernel's members, excluding its owner. */
export async function readRoomCollaborators(link: KernelLink, roomId: string): Promise<readonly string[]> {
  const response = await link.send({ GetSessionState: { session_id: roomId } })
  const session = record(record(record(response)?.SessionState)?.session)
  if (session?.id !== roomId) throw new Error("The machine did not return this Room. Reopen it from the Navigator.")
  return roomCollaborators(session)
}
