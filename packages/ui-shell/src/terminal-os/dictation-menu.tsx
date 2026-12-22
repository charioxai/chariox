// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The existing dictation menu and portal, shared by first-use and Settings choices.
import { PhoneSheet } from "./phone-sheet.js"
import { memo, useLayoutEffect, useRef, type ReactNode } from "react"
import { createPortal } from "react-dom"
import { useMenuKeys } from "./use-choice-menu.js"
import { useCompact } from "./use-compact.js"
import { useFastTouchTap } from "./use-fast-touch-tap.js"

function isPhoneSheet(panel: HTMLElement, view: Window): boolean {
  return panel.hasAttribute("data-phone-sheet") || (panel.matches(".provider-menu[role=menu]") && (view.matchMedia?.("(max-width: 700px)")?.matches ?? false))
}

export const DictationMenu = memo(function DictationMenu({ trigger, label, close, children, row = false, below = false, align = "right", busy = false, className }: { readonly trigger: HTMLElement; readonly label: string; readonly close: () => void; readonly children: ReactNode; readonly row?: boolean; readonly below?: boolean; readonly align?: "left" | "right"; readonly busy?: boolean; readonly className?: string }) {
  const menu = useRef<HTMLDivElement | null>(null)
  const compact = useCompact()
  useMenuKeys(trigger, menu, close)
  useFastTouchTap(menu, compact, "button:not(:disabled)", ".provider-menu")
  useLayoutEffect(() => {
    const panel = menu.current, view = trigger.ownerDocument.defaultView
    if (!panel || !view) return
    const scrollOptions = { capture: true, passive: true } as const
    const position = () => {
      const current = menu.current
      if (!current || isPhoneSheet(current, view)) return
      const rect = (row ? trigger.querySelector<HTMLElement>("[data-menu-anchor]") ?? trigger : trigger).getBoundingClientRect()
      const pw = current.offsetWidth, ph = current.offsetHeight, vw = view.innerWidth, vh = view.innerHeight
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
      current.style.left = `${Math.max(8, Math.min(left, vw - pw - 8))}px`
      current.style.top = `${top}px`
    }
    let observer: ResizeObserver | null = null
    let scrollAttached = false
    const attachDesktop = () => {
      const current = menu.current
      if (!observer && current && typeof view.ResizeObserver === "function") {
        observer = new view.ResizeObserver(position)
        observer.observe(current)
        observer.observe(trigger)
      }
      if (!scrollAttached) {
        trigger.ownerDocument.addEventListener("scroll", position, scrollOptions)
        scrollAttached = true
      }
    }
    const detachDesktop = () => {
      observer?.disconnect(); observer = null
      if (scrollAttached) {
        trigger.ownerDocument.removeEventListener("scroll", position, scrollOptions)
        scrollAttached = false
      }
    }
    const onResize = () => {
      const current = menu.current
      if (!current || isPhoneSheet(current, view)) { detachDesktop(); return }
      attachDesktop()
      position()
    }
    if (!isPhoneSheet(panel, view)) {
      position()
      attachDesktop()
    }
    view.addEventListener("resize", onResize)
    return () => { detachDesktop(); view.removeEventListener("resize", onResize) }
  }, [trigger, row, below, align, children])
  useLayoutEffect(() => {
    const panel = menu.current, view = trigger.ownerDocument.defaultView
    if (!panel || (view && isPhoneSheet(panel, view))) return
    const selected = panel.querySelector<HTMLButtonElement>("[aria-checked=true]")
    ;(selected ?? panel.querySelector<HTMLButtonElement>("button:not(:disabled)"))?.focus()
  }, [trigger])
  return createPortal(<div ref={menu} className={`provider-menu agent-row-options-menu${className ? ` ${className}` : ""}`} role="menu" aria-label={label} aria-busy={busy}><PhoneSheet back={close} opener={trigger} deferFocus={compact} />{children}</div>, trigger.closest<HTMLElement>(".shell") ?? trigger.ownerDocument.body)
})
