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

export function originSourceLabel(origin: PersonInboxCardOriginInfo, roomTitle?: string | null): string {
  if (origin.kind === "assistant") {
    return origin.agentName?.trim() || origin.label
  }
  if (origin.kind === "app") {
    return origin.appName?.trim() || origin.label
  }
  if (origin.kind === "room_agent") {
    const agent = origin.agentName?.trim() || ""
    const room = (origin.roomTitle ?? roomTitle)?.trim() || ""
    if (agent && room && agent.toLowerCase() !== room.toLowerCase()) {
      return `${agent} · ${room}`
    }
    return origin.label || agent || room || "Agent"
  }
  return origin.label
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
  const label = originSourceLabel(origin, roomTitle)
  return (
    <span className="center-origin-badge" data-origin-kind={origin.kind} data-origin-app-id={origin.appId ?? undefined}>
      <span className="center-origin-head">
        {origin.kind === "app" && appIcon
          ? <AppIconArtwork src={appIcon} className="center-origin-icon center-origin-app-icon" />
          : <Icon name={icon} className="center-origin-icon" />}
        <span className="center-origin-label">{label}</span>
      </span>
      {showMachine && machineName ? (
        <>
          {" "}
          <span className="center-origin-machine-wrap">
            {kernelId && kernelsById ? <KernelStatusOf kernels={{ byId: kernelsById }} id={kernelId} name={machineName} /> : null}
            <MachineName name={machineName} className="center-origin-machine" />
          </span>
        </>
      ) : null}
    </span>
  )
})
