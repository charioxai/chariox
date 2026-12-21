// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The kernel grants Room access and the collaboration host delivers its invitation address.
import type { Collaboration, CollaborationLevel } from "../control-plane/control-plane.js"
import type { KernelLink } from "../platform/kernel-link.js"
import { record, text } from "./room-state.js"

export interface RoomLinkRequest { readonly roomId: string; readonly displayName: string; readonly level: CollaborationLevel; readonly expiresInMs: number }

export async function createRoomInviteLink(link: KernelLink, collaboration: Collaboration | undefined, request: RoomLinkRequest, origin: string): Promise<string> {
  if (!collaboration?.crossAccountInvites) throw new Error("This connection cannot send collaboration invites.")
  const reply = await link.send<Record<string, unknown>>({ CreateSessionInvite: { session_id: request.roomId, expires_in_ms: request.expiresInMs, max_uses: 1, collaboration_level: request.level } })
  const created = record(reply.SessionInviteCreated), withToken = record(created?.invite), invite = record(withToken?.invite)
  const localInviteToken = text(withToken?.invite_token), inviteRef = text(invite?.invite_id)
  if (record(created?.session)?.id !== request.roomId || invite?.session_id !== request.roomId || !localInviteToken) throw new Error("The machine did not confirm an invite for this Room.")
  try {
    return await collaboration.inviteByLink({ sessionId: request.roomId, kernelId: link.kernelId, displayName: request.displayName, level: request.level, localInviteToken, expiresInMs: request.expiresInMs }, origin)
  } catch (error) {
    // A kernel invite without a link would stay open for anyone holding its token.
    if (inviteRef) await link.send({ RevokeSessionInvite: { session_id: request.roomId, invite_ref: inviteRef } }).catch(() => {})
    throw error
  }
}
