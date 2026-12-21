// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The existing dictation menu and portal, shared by first-use and Settings choices.
import { PhoneSheet } from "./phone-sheet.js"
import { useLayoutEffect, useRef, type ReactNode } from "react"
import { createPortal } from "react-dom"
import { useMenuKeys } from "./use-choice-menu.js"

export function DictationMenu({ trigger, label, close, children, row = false, below = false, align = "right", busy = false, className }: { readonly trigger: HTMLElement; readonly label: string; readonly close: () => void; readonly children: ReactNode; readonly row?: boolean; readonly below?: boolean; readonly align?: "left" | "right"; readonly busy?: boolean; readonly className?: string }) {
  const menu = useRef<HTMLDivElement | null>(null)
  useMenuKeys(trigger, menu, close)
  useLayoutEffect(() => {
    const scrollOptions = { capture: true, passive: true } as const
    const position = () => {
      const panel = menu.current, view = trigger.ownerDocument.defaultView
      if (!panel || !view) return
      const rect = (row ? trigger.querySelector<HTMLElement>("[data-menu-anchor]") ?? trigger : trigger).getBoundingClientRect()
      const pw = panel.offsetWidth, ph = panel.offsetHeight, vw = view.innerWidth, vh = view.innerHeight
      const left = below && align === "left"
        ? rect.left
        : row
          ? rect.right + 6 + pw <= vw - 8 ? rect.right + 6 : rect.left - pw - 6
          : rect.right - pw
      const top = below
        ? (rect.bottom + 6 + ph <= vh - 8 ? rect.bottom + 6 : Math.max(8, rect.top - ph - 6))
        : row
          ? Math.max(8, Math.min(rect.top, vh - ph - 8))
          : Math.max(8, rect.top - ph - 6)
      panel.style.left = `${Math.max(8, Math.min(left, vw - pw - 8))}px`
      panel.style.top = `${top}px`
    }
    position()
    const view = trigger.ownerDocument.defaultView
    const observer = view && typeof view.ResizeObserver === "function" ? new view.ResizeObserver(position) : null
    if (menu.current) observer?.observe(menu.current)
    observer?.observe(trigger)
    view?.addEventListener("resize", position)
    trigger.ownerDocument.addEventListener("scroll", position, scrollOptions)
    return () => { observer?.disconnect(); view?.removeEventListener("resize", position); trigger.ownerDocument.removeEventListener("scroll", position, scrollOptions) }
  }, [trigger, row, below, align, children])
  useLayoutEffect(() => {
    const panel = menu.current
    const selected = panel?.querySelector<HTMLButtonElement>("[aria-checked=true]")
    ;(selected ?? panel?.querySelector<HTMLButtonElement>("button:not(:disabled)"))?.focus()
  }, [trigger])
  return createPortal(<div ref={menu} className={`provider-menu agent-row-options-menu${className ? ` ${className}` : ""}`} role="menu" aria-label={label} aria-busy={busy}><PhoneSheet back={close} opener={trigger} />{children}</div>, trigger.closest<HTMLElement>(".shell") ?? trigger.ownerDocument.body)
}
