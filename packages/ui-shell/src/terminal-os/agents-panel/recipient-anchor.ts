// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { useLayoutEffect, type RefObject } from "react"
import { useHeadStyle } from "../head-style.js"
import type { AppKnownAgent } from "../programs/app-view-chrome-bridge.js"

const styles = `
.terminal-os .agent-picker-scrim[data-field-picker] { background: transparent; }
.terminal-os .recipient-menu {
  --field-gap: var(--density-pad-block);
  --menu-width: min(max(var(--field-width), var(--panel-compact)), 100% - var(--density-pad-inline) * 2);
  position: absolute; z-index: var(--z-chrome); display: flex; flex-direction: column;
  left: clamp(var(--density-pad-inline), var(--field-left), 100% - var(--menu-width) - var(--density-pad-inline));
  width: var(--menu-width); max-height: calc(100% - var(--field-edge) - var(--density-gap) * 2);
  overflow: hidden; background: var(--panel); color: var(--ink); border: var(--rule);
  border-radius: var(--density-radius); box-shadow: var(--lift); outline: none;
}
.terminal-os .recipient-menu[data-anchor=below] { top: calc(var(--field-edge) + var(--field-gap)); }
.terminal-os .recipient-menu[data-anchor=above] { bottom: calc(var(--field-edge) + var(--field-gap)); }
`

/** Coordinates come from the opaque page as fractions of its viewport. Keep the menu inside the host. */
export function useRecipientAnchor(dialog: RefObject<HTMLDivElement | null>, anchor: AppKnownAgent["anchor"]) {
  useHeadStyle("recipient-anchor", styles)
  useLayoutEffect(() => {
    const menu = dialog.current
    if (!anchor || !menu) return
    const parent = menu.offsetParent ?? menu.parentElement
    if (!parent) return
    const frame = parent.querySelector('.app-view-frame[data-app-view-slot="active"] > iframe') ?? parent
    const position = () => {
      const area = parent.getBoundingClientRect(), page = frame.getBoundingClientRect()
      const x = (n: number) => area.width ? (page.left - area.left + n * page.width) / area.width : n
      const y = (n: number) => area.height ? (page.top - area.top + n * page.height) / area.height : n
      const above = y(anchor.top) > 1 - y(anchor.bottom)
      menu.dataset.anchor = above ? "above" : "below"
      menu.style.setProperty("--field-edge", ((above ? 1 - y(anchor.top) : y(anchor.bottom)) * 100) + "%")
      menu.style.setProperty("--field-left", (x(anchor.left) * 100) + "%")
      menu.style.setProperty("--field-width", ((x(anchor.right) - x(anchor.left)) * 100) + "%")
    }
    position()
    if (typeof ResizeObserver === "undefined") return
    const observer = new ResizeObserver(position)
    observer.observe(parent)
    observer.observe(frame)
    return () => observer.disconnect()
  }, [dialog, anchor])
}
