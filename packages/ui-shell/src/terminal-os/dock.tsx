// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { OpenArea } from "../design-system/OpenArea.js"
import { MenuRow } from "../design-system/MenuRow.js"
import { useAppVisibility } from "./data/use-messages-unread.js"
import { useStableVisibleOrder } from "./data/use-machine-services.js"
// The dock down the left side: the apps the person keeps, as small Desktop tiles in the person's order, then the open apps
// that are not kept after a divider, and Settings and Start at its foot. A tile opens its app; its menu (right click) keeps or
// removes it; tiles are dragged onto the dock, along it and off it. Hidden from the top bar, the dock slides in over the content
// while the pointer rests at the left screen edge.
import { memo, useCallback, useEffect, useLayoutEffect, useRef, useState, type CSSProperties, type RefObject } from "react"
import { createPortal } from "react-dom"

import type { PersonAgentTotals } from "@chariox/terminal-domain"

import { installedAppDockId, isSystemAppId, type MachineAppEntry } from "./machine-apps.js"
import { ActionControl } from "./action-control.js"
import { dockApp, removableFromDock, settingsApp, type DockApp } from "./dock-apps.js"
import { preloadPhoneFeatureChunk } from "./programs/program-windows-chunk.js"
import type { DockDrag } from "./use-dock-drag.js"
import { Icon } from "./icon.js"
import { AppIconArtwork } from "./app-icon.js"
import { useCompact } from "./use-compact.js"
import { StartButton } from "./start-button.js"
import { useMenuKeys } from "./use-choice-menu.js"
import { cachedViewMarks } from "../platform/os-view-cache-window.js"
import { useTileLongPress } from "./use-tile-long-press.js"
import { prewarmHiddenPhoneFeature, useFastTouchTap } from "./use-fast-touch-tap.js"

/** A tile's menu, opened at the pointer from the dock, Desktop, or Apps launcher. */
export type DockMenu =
  | { readonly kind?: "builtin"; readonly app: DockApp; readonly x: number; readonly y: number; readonly anchor: HTMLElement; readonly place: "dock" | "desktop" }
  | { readonly kind: "installed"; readonly app: MachineAppEntry; readonly x: number; readonly y: number; readonly anchor: HTMLElement; readonly place: "dock" | "desktop" }

export const dockMenuId = (menu: DockMenu): string =>
  menu.kind === "installed" ? installedAppDockId(menu.app.kernelId, menu.app.installationId) : menu.app.id

/** The app's artwork: the Desktop's own tile bubble with the app's icon. */
export const AppTile = memo(function AppTile({ app }: { readonly app: DockApp }) {
  return <span className="desktop-icon-bubble desktop-app-icon" data-tile={app.id}><Icon name={app.icon} /></span>
})

/** An installed Chariox App's tile artwork: its signed PNG/SVG icon, or the Chariox App fallback icon (never a letter monogram). */
export const InstalledAppIcon = memo(function InstalledAppIcon({ icon, compact = false }: { readonly icon: string | null; readonly compact?: boolean }) {
  return <span className={`desktop-icon-bubble desktop-app-icon${compact ? " settings-app-icon" : ""}`} data-fallback-icon={icon ? undefined : "true"}>{icon ? <AppIconArtwork src={icon} /> : <Icon name="chariox-app" />}</span>
})

/** The count on an app's tile, Settings row, or machine picker row: a circle that grows into a pill; nothing at zero. */
export const TileBadge = memo(function TileBadge({ count, inline = false }: { readonly count: number; readonly inline?: boolean }) {
  if (count <= 0) return null
  const shown = count > 99 ? "99+" : String(count)
  return <span className={`app-tile-badge${shown.length > 1 ? " pill" : ""}${inline ? " inline" : ""}`} data-tile-badge={count} aria-hidden="true">{shown}</span>
})

/** The label of a tile with a count, so the count is read with the app's name. */
export const tileLabel = (app: DockApp, count: number, playingAudio = false, shown = app.label) => {
  const base = count > 0
    ? app.id === settingsApp.id ? `${shown}, ${count} ${count === 1 ? "update" : "updates"}` : `${shown}, ${count} unread`
    : shown
  return playingAudio ? `${base}, playing audio` : base
}

export const Dock = memo(function Dock({ list, element, kept, open, badges, audioApps, totals, panelOpen, drag, hidden, revealed, installedApps = [], onOpen, onOpenInstalled, onSettings, onStart, onMenu, beginDrag, onEnter, onLeave }: {
  /** The kept tiles' list, where a dragged tile lands. */
  readonly list: RefObject<HTMLUListElement | null>
  readonly element: RefObject<HTMLElement | null>
  readonly kept: readonly string[]
  readonly open: ReadonlySet<string>
  /** The count each app shows on its tile (the Notification center's unread, Settings' updates that wait). */
  readonly badges: Readonly<Record<string, number>>
  /** Row 1264: built-in apps currently playing audio (e.g. "browser" on a hidden desk). */
  readonly audioApps?: ReadonlySet<string> | undefined
  readonly totals: PersonAgentTotals
  readonly panelOpen: boolean
  readonly drag: DockDrag | null
  readonly hidden: boolean
  readonly revealed: boolean
  readonly installedApps?: readonly MachineAppEntry[]
  readonly onOpen: (app: DockApp) => void
  readonly onOpenInstalled?: (app: MachineAppEntry) => void
  /** Opens Settings directly. */
  readonly onSettings: () => void
  readonly onStart: () => void
  readonly onMenu: (menu: DockMenu) => void
  readonly beginDrag: (app: DockApp, from: "dock" | "desktop", event: React.PointerEvent) => void
  readonly onEnter: () => void
  readonly onLeave: () => void
}) {
  const installedById = new Map(installedApps.map(app => [installedAppDockId(app.kernelId, app.installationId), app]))
  type DockEntry =
    | { readonly kind: "builtin"; readonly id: string; readonly app: DockApp }
    | { readonly kind: "installed"; readonly id: string; readonly app: MachineAppEntry }
  const resolve = (id: string): DockEntry | null => {
    const builtin = dockApp(id)
    if (builtin) return { kind: "builtin", id, app: builtin }
    const installed = installedById.get(id)
    return installed ? { kind: "installed", id, app: installed } : null
  }
  // A tile dragged along the dock leaves its place, and a gap opens where it would land.
  const visible = useAppVisibility()
  const isVisible = (entry: DockEntry) => entry.kind === "installed" || visible(entry.app)
  const filteredShown = kept.filter(id => id !== settingsApp.id && !(drag?.from === "dock" && drag.app.id === id)).flatMap(id => resolve(id) ?? []).filter(isVisible)
  const shown = useStableVisibleOrder(filteredShown, entry => entry.id, kept.join("\0"))
  const transient = [...open].filter(id => !kept.includes(id) && id !== settingsApp.id && id !== drag?.app.id).flatMap(id => resolve(id) ?? []).filter(isVisible)
  const gapAt = drag?.overDock ? drag.index : -1
  const compact = useCompact()
  const prewarmDockWindow = useCallback((target: HTMLElement) => {
    if (target.hasAttribute("data-dock-app")) return
    const feature = target.dataset.dockItem
    if (!feature) return
    preloadPhoneFeatureChunk(feature)
    const shell = target.closest<HTMLElement>(".shell")
    const desktop = shell?.querySelector<HTMLElement>(":scope > .desktop[data-desk-active='true']")
      ?? shell?.querySelector<HTMLElement>(":scope > .desktop:not([data-desk-active='false'])")
      ?? null
    return prewarmHiddenPhoneFeature(desktop, feature)
  }, [])
  useFastTouchTap(element, compact, ".dock-tile", ".dock-list", prewarmDockWindow)
  const handleOpenInstalled = useCallback((app: MachineAppEntry) => { onOpenInstalled?.(app) }, [onOpenInstalled])
  const prefetchSettings = useCallback(() => { preloadPhoneFeatureChunk(settingsApp.id) }, [])
  const updates = badges[settingsApp.id] ?? 0
  const settings = <li className="dock-row">
          <OpenArea className="dock-tile" data-dock-item="settings" data-open={open.has(settingsApp.id) ? "true" : undefined} aria-label={tileLabel(settingsApp, updates)} data-tooltip={settingsApp.label} data-tooltip-placement="right" onPointerEnter={prefetchSettings} onFocus={prefetchSettings} onClick={onSettings}>
            <AppTile app={settingsApp} />
            <TileBadge count={updates} />
            {open.has(settingsApp.id) ? <span className="dock-open-mark" aria-hidden="true" /> : null}
          </OpenArea>
        </li>
  return (
    <aside ref={element} className={`dock${hidden ? " auto-hidden" : ""}${revealed ? " revealed" : ""}`} aria-label="Dock" data-dock data-dock-hidden={hidden} data-dock-revealed={revealed} {...cachedViewMarks("dock", true)} onPointerEnter={onEnter} onPointerLeave={onLeave}>
      <ul ref={list} className="dock-list" data-dock-kept>
        {shown.map((entry, index) => entry.kind === "builtin"
          ? <DockTile key={entry.id} app={entry.app} badge={badges[entry.id] ?? 0} playingAudio={Boolean(audioApps?.has(entry.app.id))} open={open.has(entry.id)} gapBefore={gapAt === index} onOpen={onOpen} onMenu={onMenu} beginDrag={compact ? null : beginDrag} />
          : <InstalledDockTile key={entry.id} dockId={entry.id} app={entry.app} open={open.has(entry.id)} gapBefore={gapAt === index} onOpen={handleOpenInstalled} onMenu={onMenu} />)}
        <li className={`dock-drop-gap${gapAt === shown.length ? " open" : ""}`} aria-hidden="true" />
        {transient.length ? <li className="dock-divider" aria-hidden="true" /> : null}
        {transient.map(entry => entry.kind === "builtin"
          ? <DockTile key={entry.id} app={entry.app} badge={badges[entry.id] ?? 0} playingAudio={Boolean(audioApps?.has(entry.app.id))} open gapBefore={false} onOpen={onOpen} onMenu={onMenu} beginDrag={null} transient />
          : <InstalledDockTile key={entry.id} dockId={entry.id} app={entry.app} open gapBefore={false} onOpen={handleOpenInstalled} onMenu={onMenu} transient />)}
      </ul>
      <ul className="dock-list dock-bottom">
        {settings}
        <li className="dock-row"><StartButton variant={compact ? "phone" : "dock"} totals={totals} open={panelOpen} onClick={onStart} /></li>
      </ul>
    </aside>
  )
})

const InstalledDockTile = memo(function InstalledDockTile({ dockId, app, open, gapBefore, onOpen, onMenu, transient = false }: {
  readonly dockId: string
  readonly app: MachineAppEntry
  readonly open: boolean
  readonly gapBefore: boolean
  readonly onOpen: (app: MachineAppEntry) => void
  readonly onMenu: (menu: DockMenu) => void
  readonly transient?: boolean
}) {
  const press = useTileLongPress(({ x, y, anchor }) => onMenu({ kind: "installed", app, x, y, anchor, place: "dock" }))
  return <>
    <li className={`dock-drop-gap${gapBefore ? " open" : ""}`} aria-hidden="true" />
    <li className={`dock-row${transient ? " transient" : ""}`}>
      <ActionControl action="app.open"><OpenArea className="dock-tile" data-dock-item={dockId} data-dock-app={app.installationId} data-kept={!transient} data-open={open ? "true" : undefined} aria-label={app.name} data-tooltip={app.name} data-tooltip-placement="right"
        onClick={() => { if (!press.consumeClick()) onOpen(app) }}
        onPointerDown={press.onPointerDown}
        onPointerMove={press.onPointerMove}
        onPointerUp={press.onPointerUp}
        onPointerCancel={press.onPointerCancel}
        onPointerLeave={press.onPointerLeave}
        onContextMenu={press.onContextMenu}>
        <InstalledAppIcon icon={app.icon} />
        {open ? <span className="dock-open-mark" aria-hidden="true" /> : null}
      </OpenArea></ActionControl>
    </li>
  </>
})

const DockTile = memo(function DockTile({ app, badge, playingAudio = false, open, gapBefore, onOpen, onMenu, beginDrag, transient = false }: {
  readonly app: DockApp
  readonly badge: number
  readonly playingAudio?: boolean
  readonly open: boolean
  readonly gapBefore: boolean
  readonly onOpen: (app: DockApp) => void
  readonly onMenu: (menu: DockMenu) => void
  readonly beginDrag: ((app: DockApp, from: "dock", event: React.PointerEvent) => void) | null
  readonly transient?: boolean
}) {
  const hold = useRef<ReturnType<typeof setTimeout> | null>(null)
  const origin = useRef({ x: 0, y: 0 })
  const held = useRef(false)
  const cancel = () => { if (hold.current !== null) clearTimeout(hold.current); hold.current = null }
  useEffect(() => cancel, [])
  const prefetch = () => preloadPhoneFeatureChunk(app.id)
  return <>
    <li className={`dock-drop-gap${gapBefore ? " open" : ""}`} aria-hidden="true" />
    <li className={`dock-row${transient ? " transient" : ""}`}>
      <ActionControl action="app.open"><OpenArea className="dock-tile" data-dock-item={app.id} data-kept={!transient} data-open={open ? "true" : undefined} aria-label={tileLabel(app, badge, playingAudio)} data-tooltip={playingAudio ? `${app.label} · Playing audio` : app.label} data-tooltip-placement="right"
        onPointerEnter={prefetch}
        onFocus={prefetch}
        onClick={() => { if (!held.current) onOpen(app); held.current = false }}
        onPointerDown={event => {
          held.current = false
          if (beginDrag) { beginDrag(app, "dock", event); return }
          if (event.pointerType !== "touch") return
          const anchor = event.currentTarget, x = event.clientX, y = event.clientY
          origin.current = { x, y }
          cancel()
          hold.current = setTimeout(() => { held.current = true; onMenu({ app, x, y, anchor, place: "dock" }) }, 450)
        }}
        onPointerMove={event => { if (Math.hypot(event.clientX - origin.current.x, event.clientY - origin.current.y) > 6) cancel() }}
        onPointerUp={cancel} onPointerCancel={cancel} onPointerLeave={cancel}
        onContextMenu={event => { event.preventDefault(); onMenu({ app, x: event.clientX, y: event.clientY, anchor: event.currentTarget, place: "dock" }) }}>
        <AppTile app={app} />
        <TileBadge count={badge} />
        {playingAudio ? <span className="dock-audio-badge" data-dock-audio="playing" aria-hidden="true"><Icon name="speaker" /></span> : null}
        {open ? <span className="dock-open-mark" aria-hidden="true" /> : null}
      </OpenArea></ActionControl>
    </li>
  </>
})

/** A tile's menu: Open (Show when open), Keep in dock / Remove from dock, and Delete for non-system installed Apps. */
export const TileMenu = memo(function TileMenu({ menu, host, kept, removable, open, onOpen, onKeep, onRemove, onDelete, onClose, order, move }: {
  readonly order?: readonly string[]
  readonly move?: (id: string, index: number) => void
  readonly menu: DockMenu
  readonly host: HTMLElement
  readonly kept: boolean
  /** The Desktop and Apps stay in the dock: their menu has no Remove. */
  readonly removable: boolean
  readonly open: boolean
  readonly onOpen: () => void
  readonly onKeep: () => void
  readonly onRemove: () => void
  readonly onDelete?: () => void
  readonly onClose: () => void
}) {
  const compact = useCompact()
  const id = dockMenuId(menu)
  const label = menu.kind === "installed" ? menu.app.name : menu.app.label
  const canDelete = menu.kind === "installed" && !isSystemAppId(menu.app.appId) && onDelete !== undefined
  const index = order?.indexOf(id) ?? -1
  const panel = useRef<HTMLDivElement>(null)
  const [place, setPlace] = useState<CSSProperties>({ left: menu.x, top: menu.y, visibility: "hidden" })
  useLayoutEffect(() => {
    const element = panel.current!, view = element.ownerDocument.defaultView!
    element.style.left = "0px"
    element.style.top = "0px"
    const origin = element.getBoundingClientRect()
    const left = Math.max(8, Math.min(menu.x + 2, view.innerWidth - element.offsetWidth - 8)) - origin.left
    const top = Math.max(8, Math.min(menu.y + 2, view.innerHeight - element.offsetHeight - 8)) - origin.top
    // Make the menu visible before focusing so browsers don't ignore focus() on a hidden element and leave focus on another tile.
    element.style.left = `${left}px`
    element.style.top = `${top}px`
    element.style.visibility = ""
    setPlace({ left, top })
    menu.anchor.setAttribute("data-tile-menu-open", "true")
    element.querySelector<HTMLElement>("button")?.focus({ preventScroll: true })
    return () => { menu.anchor.removeAttribute("data-tile-menu-open") }
  }, [menu, host])
  useMenuKeys(menu.anchor, panel, onClose)
  useFastTouchTap(panel, compact, 'button[role="menuitem"]:not(:disabled)', ".dock-tile-menu")
  const choose = (action: () => void) => () => { onClose(); action() }
  return createPortal(<div ref={panel} className="provider-menu agent-options-menu agent-row-options-menu dock-tile-menu" role="menu" aria-label={`${label} options`} style={place}>
    <div className="agent-option-list">
      <ActionControl action="app.open"><MenuRow className="agent-management-option" role="menuitem" data-action="tile-open" onClick={choose(onOpen)}><span>{open ? "Show" : "Open"}</span><Icon name="popout" /></MenuRow></ActionControl>
      {kept
        ? removable ? <ActionControl action="dock.remove"><MenuRow className="agent-management-option" role="menuitem" data-action="tile-remove" onClick={choose(onRemove)}><span>Remove from dock</span><Icon name="minus" /></MenuRow></ActionControl> : null
        : <ActionControl action="dock.keep"><MenuRow className="agent-management-option" role="menuitem" data-action="tile-keep" onClick={choose(onKeep)}><span>Keep in dock</span><Icon name="pin" /></MenuRow></ActionControl>}
      {compact && move && order && index >= 0 && [-1, 1].map(step => <ActionControl key={step} action="dock.reorder"><MenuRow role="menuitem" disabled={index + step < 0 || index + step >= order.length} onClick={choose(() => move(id, index + step))}>{step < 0 ? "Move earlier" : "Move later"}</MenuRow></ActionControl>)}
      {canDelete ? <MenuRow className="agent-management-option" role="menuitem" data-action="tile-delete" onClick={choose(onDelete)}><span>Uninstall</span><Icon name="trash" /></MenuRow> : null}
    </div>
  </div>, host)
})

/** The tile under the pointer while it is dragged; a kept tile off the dock fades and says it will be removed. */
export const DragGhost = memo(function DragGhost({ drag, host }: { readonly drag: DockDrag; readonly host: HTMLElement }) {
  useEffect(() => {
    host.classList.add("dock-drag")
    return () => host.classList.remove("dock-drag")
  }, [host])
  const removing = drag.from === "dock" && !drag.overDock && removableFromDock(drag.app.id)
  return createPortal(<div className={`dock-drag-ghost${drag.overDock ? " over-dock" : ""}${removing ? " removing" : ""}`} style={{ transform: `translate(${drag.x}px, ${drag.y}px)` }} aria-hidden="true" data-dock-drag-ghost>
    <AppTile app={drag.app} />{removing ? <span className="app-tooltip visible dock-remove-label">Remove</span> : null}
  </div>, host)
})
