// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Origin icon + name badge for every Notification Center card (Row 1225 / plan section 17.1).
import { memo } from "react"
import { BUILTIN_MAIL_APP_ID, BUILTIN_MESSAGES_APP_ID, BUILTIN_PHONE_APP_ID, type OutlineKernel, type PersonInboxCardOriginInfo } from "@chariox/terminal-domain"
import { AppIconArtwork } from "../app-icon.js"
import { Icon } from "../icon.js"
import { KernelStatusOf } from "../kernel-status.js"
import { MachineName } from "../machine-name.js"

export function originIconName(origin: PersonInboxCardOriginInfo): string {
  switch (origin.kind) {
    case "room_agent": return "agent"
    case "assistant": return "star"
    case "chariox": return "bolt"
    case "app": {
      if (origin.appId === BUILTIN_PHONE_APP_ID) return "phone"
      if (origin.appId === BUILTIN_MESSAGES_APP_ID) return "messages"
      if (origin.appId === BUILTIN_MAIL_APP_ID) return "send"
      const hint = `${origin.appId ?? ""} ${origin.appName ?? origin.label}`.toLowerCase()
      if (hint.includes("todo")) return "check"
      return "grid"
    }
  }
}

export function originPrimaryLabel(origin: PersonInboxCardOriginInfo): string {
  if (origin.kind === "assistant") {
    return origin.agentName?.trim() || origin.label
  }
  if (origin.kind === "app") {
    return origin.appName?.trim() || origin.label
  }
  if (origin.kind === "room_agent") {
    return origin.agentName?.trim() || origin.label || "Agent"
  }
  return origin.label
}

export function originRoomLabel(origin: PersonInboxCardOriginInfo, roomTitle?: string | null): string | null {
  if (origin.kind !== "room_agent") return null
  const room = (origin.roomTitle ?? roomTitle)?.trim() || ""
  if (!room) return null
  const primary = originPrimaryLabel(origin)
  return room.toLowerCase() === primary.toLowerCase() ? null : room
}

export function originSourceLabel(origin: PersonInboxCardOriginInfo, roomTitle?: string | null): string {
  const primary = originPrimaryLabel(origin)
  const room = originRoomLabel(origin, roomTitle)
  return room ? `${primary} · ${room}` : primary
}

export const OriginBadge = memo(function OriginBadge({ origin, machineName, kernelId, kernelsById, roomTitle, appIcon, showMachine = true }: {
  readonly origin: PersonInboxCardOriginInfo
  readonly machineName?: string | null
  readonly kernelId?: string
  readonly kernelsById?: Readonly<Record<string, OutlineKernel | undefined>>
  readonly roomTitle?: string | null
  readonly appIcon?: string | null
  readonly showMachine?: boolean
}) {
  const icon = originIconName(origin)
  const primary = originPrimaryLabel(origin)
  const room = originRoomLabel(origin, roomTitle)
  const machine = showMachine && machineName?.trim() ? machineName.trim() : null
  return (
    <span className="center-origin-badge" data-origin-kind={origin.kind} data-origin-app-id={origin.appId ?? undefined}>
      <span className="center-origin-head">
        {origin.kind === "app" && appIcon
          ? <AppIconArtwork src={appIcon} className="center-origin-icon center-origin-app-icon" />
          : <Icon name={icon} className="center-origin-icon" />}
        <span className="center-origin-label">{primary}</span>
      </span>
      {room || machine ? (
        <span className="center-origin-context" data-origin-context data-has-machine={machine ? "true" : undefined}>
          {room ? <span className="center-origin-room" data-origin-room title={room}>{room}</span> : null}
          {room && machine ? <span className="center-origin-sep" aria-hidden="true">·</span> : null}
          {machine ? (
            <span className="center-origin-machine-wrap" data-origin-machine title={machine}>
              {kernelId && kernelsById ? <KernelStatusOf kernels={{ byId: kernelsById }} id={kernelId} name={machine} /> : null}
              <MachineName className="center-origin-machine" name={machine} />
            </span>
          ) : null}
        </span>
      ) : null}
    </span>
  )
})
