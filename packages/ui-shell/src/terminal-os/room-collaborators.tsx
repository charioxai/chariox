// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// the Collaborators panel of a Room: who is in it, and Invite for the Room's owner.
import { ActionButton } from "../design-system/ActionButton.js"
import { memo, useState } from "react"
import type { KernelId, Navigator } from "@chariox/terminal-domain"
import { ActionControl } from "./action-control.js"
import { Overlay } from "./overlay.js"
import { RoomInvite } from "./room-invite.js"
import "./press-styles.js"

export const RoomCollaborators = memo(function RoomCollaborators({ navigator, kernelId, roomId, title, names, canInvite, inviteAvailable = true }: { readonly navigator: Navigator; readonly kernelId: KernelId; readonly roomId: string; readonly title: string; readonly names: readonly string[] | null; readonly canInvite: boolean; readonly inviteAvailable?: boolean }) {
  const [inviting, setInviting] = useState(false)
  const offerInvite = canInvite && inviteAvailable
  return <div className="room-view-list room-collaborators">
    {offerInvite ? <div className="room-collaborators-actions"><ActionControl action="room.invite"><ActionButton kind="secondary" data-action="invite-collaborator" aria-haspopup="dialog" aria-expanded={inviting} onClick={() => setInviting(true)}>Invite</ActionButton></ActionControl></div> : null}
    {names === null
      ? <p className="room-collaborators-empty" role="status" data-collaborators-loading data-deferred-loading="true">Loading collaborators…</p>
      : names.length === 0
        ? <p className="room-collaborators-empty" data-collaborators-empty>No collaborators yet.</p>
        : names.map((name, index) => <div key={index} className="status-row"><span className="mini-avatar">{name[0]}</span><span>{name}</span></div>)}
    {inviting && offerInvite ? <RoomInvite navigator={navigator} kernelId={kernelId} roomId={roomId} title={title} close={() => setInviting(false)} /> : null}
  </div>
})
