// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { NavRowButton } from "../design-system/NavRowButton.js"
import { PhoneSheet } from "./phone-sheet.js"
import { memo, useContext, useEffect, useMemo, useRef, useState } from "react"
import { createPortal } from "react-dom"
import { NOTIFICATION_SOURCE_GROUPS, roomsOf, type Navigator, type KernelId, type NotificationSource, type NotificationSourceGroup } from "@chariox/terminal-domain"
import { ActionControl } from "./action-control.js"
import { AppIconArtwork } from "./app-icon.js"
import { Icon } from "./icon.js"
import { reportBackgroundReadError, reportUiError } from "./ui-error.js"
import { useChoiceMenu } from "./use-choice-menu.js"
import { useCompact } from "./use-compact.js"
import { useFastTouchTap } from "./use-fast-touch-tap.js"
import { WindowAppIcons } from "./window-icon.js"
import { notificationMenuStyles } from "./notification-menu-styles.js"
import { installNotificationMenuStyles } from "./shell-sheets.js"

installNotificationMenuStyles(notificationMenuStyles)

const RAW_KERNEL_ID = /^kernel-[0-9a-f-]{8,}$/i
const DISPLAY_GROUPS: readonly NotificationSourceGroup[] = ["Feeds", ...NOTIFICATION_SOURCE_GROUPS]

function usableDisplayText(value: string | undefined, rawId?: string): string {
  const trimmed = value?.trim() ?? ""
  if (!trimmed) return ""
  if (rawId && trimmed === rawId) return ""
  if (RAW_KERNEL_ID.test(trimmed)) return ""
  return trimmed
}

function appRowParts(source: NotificationSource): { readonly title: string; readonly event: string } {
  if (source.appName) return { title: source.appName, event: source.eventLabel ?? "" }
  const sep = source.name.indexOf(" · ")
  if (sep > 0) return { title: source.name.slice(0, sep), event: source.name.slice(sep + 3) }
  return { title: source.name, event: source.eventLabel ?? "" }
}

interface MachineEntry {
  readonly key: string
  readonly kernelId: string
  readonly name: string
  readonly available: boolean
  readonly sources: readonly NotificationSource[]
}

/** The same rows serve the entry-point Add button and the prompt's Notifications submenu. */
export const NotificationSourceMenu = memo(function NotificationSourceMenu({ anchor, load, choose, close, beside = false, label, returnFocus }: { readonly anchor: HTMLElement; readonly load: () => Promise<readonly NotificationSource[]>; readonly choose: (source: NotificationSource) => Promise<void>; readonly close: () => void; readonly beside?: boolean; readonly label?: (source: NotificationSource) => string; readonly returnFocus?: HTMLElement | null }) {
  const panel = useRef<HTMLDivElement>(null)
  const compact = useCompact()
  const windowAppIcons = useContext(WindowAppIcons)
  const [sources, setSources] = useState<readonly NotificationSource[]>([])
  const [search, setSearch] = useState("")
  const [selectedMachine, setSelectedMachine] = useState<string | null>(null)
  const [busy, setBusy] = useState(false)
  useEffect(() => {
    let live = true
    void load().then(
      rows => { if (live) setSources(rows) },
      error => { if (live) reportBackgroundReadError("notification.sources", error) },
    )
    return () => { live = false }
  }, [anchor])

  const machines = useMemo<readonly MachineEntry[]>(() => {
    const order: string[] = []
    const byKey = new Map<string, { kernelId: string; name: string; available: boolean; sources: NotificationSource[] }>()
    for (const source of sources) {
      if (source.group !== "Machines") continue
      const key = source.kernelId || "__home__"
      const resolved = usableDisplayText(label?.(source), source.kernelId) || usableDisplayText(source.kernelName, source.kernelId)
      let entry = byKey.get(key)
      if (!entry) {
        entry = { kernelId: source.kernelId, name: resolved, available: false, sources: [] }
        byKey.set(key, entry)
        order.push(key)
      }
      if (!entry.name && resolved) entry.name = resolved
      if (source.available) entry.available = true
      entry.sources.push(source)
    }
    const list = order.map(key => {
      const entry = byKey.get(key)!
      return {
        key,
        kernelId: entry.kernelId,
        name: entry.name || "Unnamed machine",
        available: entry.available,
        sources: entry.sources,
      }
    })
    list.sort((a, b) => Number(b.available) - Number(a.available))
    return list
  }, [sources, label])

  const activeMachine = selectedMachine ? machines.find(machine => machine.key === selectedMachine) ?? null : null
  const positionAnchor = beside ? anchor : anchor.closest<HTMLElement>(".workflow-node-field-actions") ?? anchor
  // On phone, [data-phone-sheet] sets width: 100% via CSS; skip synchronous getBoundingClientRect() during render (Row 1394).
  const width = !beside && !compact ? positionAnchor.getBoundingClientRect().width : 0
  const focusTarget = returnFocus ?? anchor
  useChoiceMenu(positionAnchor, panel, () => { close(); focusTarget.focus() }, [sources.length, search, selectedMachine], beside ? "beside-bottom" : "auto", false, false, focusTarget)
  useFastTouchTap(panel, compact, ".notification-source-row, .notification-source-back", ".notification-source-menu")

  const pick = async (source: NotificationSource) => {
    setBusy(true)
    try {
      await choose(source)
      close()
    } catch (error) {
      reportUiError("notification.subscribe", error)
    } finally {
      setBusy(false)
    }
  }

  const query = search.trim().toLowerCase()
  const placeOf = (source: NotificationSource) => usableDisplayText(label?.(source), source.kernelId) || usableDisplayText(source.kernelName, source.kernelId)

  return createPortal(
    <div
      ref={panel}
      className="provider-menu notification-source-menu"
      data-machine-detail={activeMachine ? "true" : undefined}
      style={width > 0 ? { width } : undefined}
      role="menu"
      aria-label="Notification sources"
      tabIndex={-1}
    >
      <PhoneSheet back={activeMachine ? () => setSelectedMachine(null) : close} opener={anchor} deferFocus={compact} />
      {activeMachine ? (
        <div className="notification-source-detail">
          {!compact ? (
            <button type="button" className="nav-row nav-row-primary notification-source-back" onClick={() => setSelectedMachine(null)}>
              <Icon name="arrow-left" />
              <span>Machines</span>
            </button>
          ) : null}
          <div className="notification-source-machine-head">
            <Icon name="desktop" />
            <span>{activeMachine.name}</span>
          </div>
          <div className="notification-source-scroll">
            {activeMachine.sources.map(source => (
              <ActionControl key={source.id} action="notifications.subscribe_source">
                <NavRowButton
                  role="menuitem"
                  className="nav-row-primary notification-source-row notification-source-row-compact"
                  disabled={!source.available || busy}
                  onClick={() => { void pick(source) }}
                >
                  <span className="notification-source-title">{source.name}</span>
                </NavRowButton>
              </ActionControl>
            ))}
          </div>
        </div>
      ) : (
        <>
          <div className="notification-source-search-wrap">
            <input
              className="notification-source-search"
              aria-label="Search notification sources"
              placeholder="Search notifications"
              value={search}
              onChange={event => setSearch(event.target.value)}
              autoFocus={!compact}
            />
          </div>
          <div className="notification-source-scroll">
            {DISPLAY_GROUPS.map(group => {
              if (group === "Machines") {
                const matched = machines.filter(machine =>
                  !query
                  || machine.name.toLowerCase().includes(query)
                  || machine.sources.some(source => source.name.toLowerCase().includes(query)),
                )
                if (!matched.length) return null
                return (
                  <div key={group} className="notification-source-group" data-group="Machines">
                    <div className="notification-menu-label">{group}</div>
                    {matched.map(machine => (
                      <NavRowButton
                        key={machine.key}
                        role="menuitem"
                        className="nav-row-primary notification-source-row notification-source-machine-row"
                        data-machine-row={machine.kernelId || machine.key}
                        disabled={!machine.available || busy}
                        onClick={() => setSelectedMachine(machine.key)}
                      >
                        <Icon name="desktop" className="notification-source-icon" />
                        <span className="notification-source-title">{machine.name}</span>
                        {machine.available
                          ? <Icon name="chevron" className="notification-source-chevron" />
                          : <span className="notification-source-offline">Offline</span>}
                      </NavRowButton>
                    ))}
                  </div>
                )
              }
              const rows = sources.filter(source => {
                if (source.group !== group) return false
                if (!query) return true
                return `${source.name} ${source.appName ?? ""} ${source.eventLabel ?? ""} ${placeOf(source)}`.toLowerCase().includes(query)
              })
              if (!rows.length) return null
              return (
                <div key={group} className="notification-source-group" data-group={group}>
                  <div className="notification-menu-label">{group}</div>
                  {rows.map(source => {
                    const place = placeOf(source)
                    const isApp = group === "Apps"
                    const app = isApp ? appRowParts(source) : null
                    const title = app ? app.title : source.name
                    const subtitle = isApp
                      ? [app?.event, place, source.available ? "" : "Offline"].filter(Boolean).join(" · ")
                      : [place, source.available ? "" : "Offline"].filter(Boolean).join(" · ")
                    const appIcon = isApp
                      ? (source.icon
                        || (source.kernelId && source.roomId ? windowAppIcons.get(`${source.kernelId}:${source.roomId}`) : undefined)
                        || (source.source && "app" in source.source && source.kernelId ? windowAppIcons.get(`${source.kernelId}:${source.source.app.installation_id}`) : undefined))
                      : undefined
                    const leading = isApp
                      ? (appIcon
                        ? <AppIconArtwork src={appIcon} className="notification-source-app-icon" />
                        : <Icon name="chariox-app" className="notification-source-icon" />)
                      : group === "Feeds"
                        ? <Icon name="bell" className="notification-source-icon" />
                        : <Icon name="workflow" className="notification-source-icon" />
                    return (
                      <ActionControl key={source.id} action="notifications.subscribe_source">
                        <NavRowButton
                          role="menuitem"
                          className="nav-row-primary notification-source-row notification-source-row-stacked"
                          disabled={!source.available || busy}
                          onClick={() => { void pick(source) }}
                        >
                          <span className="notification-source-leading">{leading}</span>
                          <span className="notification-source-copy">
                            <span className="notification-source-title">{title}</span>
                            {subtitle ? <small className="notification-source-sub">{subtitle}</small> : null}
                          </span>
                        </NavRowButton>
                      </ActionControl>
                    )
                  })}
                </div>
              )
            })}
          </div>
        </>
      )}
    </div>,
    anchor.closest(".shell") ?? anchor.ownerDocument.body,
  )
})

export function notificationSourcePlace(
  navigator: Navigator,
  homeKernel: KernelId,
  source: Pick<NotificationSource, "kernelId" | "roomId" | "group"> & Partial<Pick<NotificationSource, "kernelName" | "roomTitle">>,
): string {
  const kernelId = (source.kernelId || homeKernel) as KernelId
  const kernel = navigator.kernels.get().byId[kernelId]
  const machineName = usableDisplayText(kernel?.name, kernelId) || usableDisplayText(source.kernelName, kernelId)
  if (source.group === "Apps" || source.group === "Machines" || source.group === "Feeds") return machineName
  const room = roomsOf(navigator.rooms.get(), kernelId).rooms.find(entry => entry.id === source.roomId)
  const roomTitle = usableDisplayText(room?.title, source.roomId) || usableDisplayText(source.roomTitle, source.roomId)
  return [roomTitle, machineName].filter(Boolean).join(" · ")
}
