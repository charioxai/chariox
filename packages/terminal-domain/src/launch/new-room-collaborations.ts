// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Kernel invites grant Room access; the control plane delivers each invite to the selected person.
import type { Collaboration } from "../control-plane/control-plane.js"
import type { KernelLink } from "../platform/kernel-link.js"
import { record, text } from "../room/room-state.js"
import type { NewRoomCollaborator } from "./new-room-form.js"

export async function inviteRoomCollaborators(link: KernelLink, sessionId: string, displayName: string, people: readonly NewRoomCollaborator[], collaboration?: Collaboration): Promise<readonly string[]> {
  const failures: string[] = []
  for (const person of people) {
    let inviteRef: string | null = null
    try {
      if (!collaboration?.crossAccountInvites) throw new Error("This connection cannot send collaboration invites.")
      const reply = await link.send<Record<string, unknown>>({ CreateSessionInvite: { session_id: sessionId, expires_in_ms: null, max_uses: 1, collaboration_level: person.level } })
      const created = record(reply.SessionInviteCreated), recordWithToken = record(created?.invite), invite = record(recordWithToken?.invite)
      inviteRef = text(invite?.invite_id) || null
      if (record(created?.session)?.id !== sessionId || invite?.session_id !== sessionId || !text(recordWithToken?.invite_token)) throw new Error("The machine did not confirm an invite for this Room.")
      await collaboration.invite({ sessionId, kernelId: link.kernelId, displayName, userId: person.userId, level: person.level, localInviteToken: text(recordWithToken?.invite_token) })
    } catch (error) {
      failures.push(`Invite to ${person.name} failed: ${error instanceof Error ? error.message : String(error)}`)
      if (inviteRef) {
        try {
          const reply = await link.send<Record<string, unknown>>({ RevokeSessionInvite: { session_id: sessionId, invite_ref: inviteRef } })
          if (!reply.SessionInviteRevoked) throw new Error("The machine did not confirm revocation.")
        } catch { failures.push(`The unused invite for ${person.name} could not be revoked. Revoke it from the Room's collaborations before retrying.`) }
      }
    }
  }
  return failures
}
