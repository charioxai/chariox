// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { NavRowButton } from "../design-system/NavRowButton.js"
import { PhoneSheet } from "./phone-sheet.js"
import { memo, useEffect, useRef, useState } from "react"
import { createPortal } from "react-dom"
import { roomsOf, type Navigator, type KernelId, type NotificationSource } from "@chariox/terminal-domain"
import { ActionControl } from "./action-control.js"
import { reportBackgroundReadError, reportUiError } from "./ui-error.js"
import { useChoiceMenu } from "./use-choice-menu.js"
import { useCompact } from "./use-compact.js"
import { useFastTouchTap } from "./use-fast-touch-tap.js"
import { notificationMenuStyles } from "./notification-menu-styles.js"
import { installNotificationMenuStyles } from "./shell-sheets.js"

installNotificationMenuStyles(notificationMenuStyles)

/** The same rows serve the entry-point Add button and the prompt's Notifications submenu. */
export const NotificationSourceMenu = memo(function NotificationSourceMenu({ anchor, load, choose, close, beside = false, label, returnFocus }: { readonly anchor: HTMLElement; readonly load: () => Promise<readonly NotificationSource[]>; readonly choose: (source: NotificationSource) => Promise<void>; readonly close: () => void; readonly beside?: boolean; readonly label?: (source: NotificationSource) => string; readonly returnFocus?: HTMLElement | null }) {
  const panel = useRef<HTMLDivElement>(null)
  const compact = useCompact()
  const [sources, setSources] = useState<readonly NotificationSource[]>([]), [search, setSearch] = useState("")
  const [busy, setBusy] = useState(false)
  useEffect(() => { let live = true; void load().then(rows => { if (live) setSources(rows) }, error => { if (live) reportBackgroundReadError("notification.sources", error) }); return () => { live = false } }, [anchor])
  const positionAnchor = beside ? anchor : anchor.closest<HTMLElement>(".workflow-node-field-actions") ?? anchor
  // On phone, [data-phone-sheet] sets width: 100% via CSS; skip synchronous getBoundingClientRect() during render (Row 1394).
  const width = !beside && !compact ? positionAnchor.getBoundingClientRect().width : 0
  const focusTarget = returnFocus ?? anchor
  useChoiceMenu(positionAnchor, panel, () => { close(); focusTarget.focus() }, [sources.length, search], beside ? "beside-bottom" : "auto", false, false, focusTarget)
  useFastTouchTap(panel, compact, ".notification-source-row", ".notification-source-menu")
  const pick = async (source: NotificationSource) => { setBusy(true); try { await choose(source); close() } catch (error) { reportUiError("notification.subscribe", error) } finally { setBusy(false) } }
  return createPortal(<div ref={panel} className="provider-menu notification-source-menu" style={width > 0 ? { width } : undefined} role="menu" aria-label="Notification sources" tabIndex={-1}>
    <PhoneSheet back={close} opener={anchor} deferFocus={compact} />
    <input className="notification-source-search" aria-label="Search notification sources" placeholder="Search" value={search} onChange={event => setSearch(event.target.value)} autoFocus={!compact} />
    {(["Apps", "Workflows"] as const).map(group => {
      const rows = sources.filter(source => source.group === group && `${source.name} ${label?.(source) ?? source.kernelId}`.toLowerCase().includes(search.toLowerCase()))
      return rows.length ? <div key={group}><div className="notification-menu-label">{group}</div>{rows.map(source => <ActionControl key={source.id} action="notifications.subscribe_source"><NavRowButton role="menuitem" className="nav-row-primary notification-source-row" disabled={!source.available || busy} onClick={() => { void pick(source) }}><span data-tooltip={source.name} data-tooltip-overflow="">{source.name}</span><span className="notification-source-location">{source.available ? label?.(source) ?? source.kernelId : "offline"}</span></NavRowButton></ActionControl>)}</div> : null
    })}
  </div>, anchor.closest(".shell") ?? anchor.ownerDocument.body)
})

export function notificationSourcePlace(navigator: Navigator, homeKernel: KernelId, source: Pick<NotificationSource, "kernelId" | "roomId" | "group">): string {
  const kernelId = (source.kernelId || homeKernel) as KernelId
  const kernel = navigator.kernels.get().byId[kernelId]
  if (source.group === "Apps") return kernel?.name || kernelId
  const room = roomsOf(navigator.rooms.get(), kernelId).rooms.find(room => room.id === source.roomId)
  return [room?.title || source.roomId, kernel?.name || kernelId].filter(Boolean).join(" · ")
}
