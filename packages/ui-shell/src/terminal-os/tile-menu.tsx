// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "./press-styles.js"
import { memo, useLayoutEffect, useRef, useState, type CSSProperties } from "react"
import { createPortal } from "react-dom"

import { MenuRow } from "../design-system/MenuRow.js"
import { ActionControl } from "./action-control.js"
import { dockMenuId, type DockMenu } from "./dock.js"
import { Icon } from "./icon.js"
import { isSystemAppId } from "./machine-apps.js"
import { useMenuKeys } from "./use-choice-menu.js"
import { useCompact } from "./use-compact.js"
import { useFastTouchTap } from "./use-fast-touch-tap.js"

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
