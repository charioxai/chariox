// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// One prototype tooltip, including controls mounted after the shell and the person's current bindings.
import { memo, useEffect, useRef } from "react"
import { createTooltipHover, formatShortcut, type KeyPlatform, type ShortcutAction, type ShortcutBindings } from "@chariox/terminal-os-model"

export function tooltipHasVisibleOverflow(target: HTMLElement): boolean {
  if (!target.hasAttribute("data-tooltip-overflow")) return true
  const selector = target.dataset.tooltipOverflow
  // React serializes boolean JSX `data-tooltip-overflow` as "true", so treat both "" and "true" as self-measured.
  const labels = selector && selector !== "true" ? [...target.querySelectorAll<HTMLElement>(selector)] : [target]
  return labels.some(text => text.clientWidth > 0 ? text.scrollWidth > text.clientWidth : target.hasAttribute("data-tooltip-icon-only") && target.clientWidth > 0)
}

export const Tooltip = memo(function Tooltip({ bindings, platform }: { readonly bindings: ShortcutBindings; readonly platform: KeyPlatform }) {
  const tip = useRef<HTMLDivElement>(null)
  useEffect(() => {
    const element = tip.current, doc = element?.ownerDocument, view = doc?.defaultView
    if (!element || !doc || !view) return
    const root = element.closest<HTMLElement>(".shell")!
    let active: HTMLElement | null = null
    let shownBounds: DOMRect | null = null
    let observing = false
    const trigger = (node: EventTarget | null) => node instanceof view.Element ? node.closest<HTMLElement>("[data-tooltip]") : null
    const detached = new view.MutationObserver(() => {
      if (!active) return
      if (!active.isConnected) { hide(); return }
      if (!shownBounds) return
      const bounds = active.getBoundingClientRect()
      if (bounds.x !== shownBounds.x || bounds.y !== shownBounds.y || bounds.width !== shownBounds.width || bounds.height !== shownBounds.height) hide()
    })
    const watch = () => {
      if (observing) return
      observing = true
      detached.observe(root, { childList: true, subtree: true })
    }
    const unwatch = () => {
      if (!observing) return
      observing = false
      detached.disconnect()
    }
    const hide = () => {
      hover.cancel()
      unwatch()
      if (!active && !shownBounds && !element.classList.contains("visible")) return
      active = null
      shownBounds = null
      element.classList.remove("visible")
      element.setAttribute("aria-hidden", "true")
    }
    const hover = createTooltipHover<HTMLElement, number>({
      setTimer: (callback, ms) => view.setTimeout(callback, ms), clearTimer: timer => view.clearTimeout(timer), hide,
      show: target => {
        if (!tooltipHasVisibleOverflow(target)) { hide(); return }
        const action = target.dataset.tooltipShortcut as ShortcutAction | undefined
        const binding = action && bindings[action]
        element.classList.toggle("multiline", Boolean(target.dataset.tooltip?.includes("\n")))
        element.textContent = `${target.dataset.tooltip}${binding ? ` · ${formatShortcut(binding, platform, "compact")}` : ""}`
        element.dataset.placement = target.dataset.tooltipPlacement ?? "top"
        element.classList.add("visible"); element.setAttribute("aria-hidden", "false")
        const rect = target.getBoundingClientRect(), size = element.getBoundingClientRect()
        shownBounds = rect
        const gap = Number.parseFloat(view.getComputedStyle(root).getPropertyValue("--tooltip-offset")) || 5
        let placement = element.dataset.placement
        if (placement === "top" && rect.top - size.height - gap < 4) placement = "bottom"
        else if (placement === "bottom" && rect.bottom + size.height + gap > view.innerHeight - 4) placement = "top"
        else if (placement === "right" && rect.right + size.width + gap > view.innerWidth - 4) placement = rect.left - size.width - gap >= 4 ? "left" : rect.top - size.height - gap >= 4 ? "top" : "bottom"
        else if (placement === "left" && rect.left - size.width - gap < 4) placement = rect.right + size.width + gap <= view.innerWidth - 4 ? "right" : rect.top - size.height - gap >= 4 ? "top" : "bottom"
        element.dataset.placement = placement
        let left = rect.left + (rect.width - size.width) / 2, top = rect.top - size.height - gap
        if (placement === "bottom") top = rect.bottom + gap
        if (target.dataset.tooltipAlign === "end" && (placement === "top" || placement === "bottom")) left = rect.right - size.width
        if (placement === "right") { left = rect.right + gap; top = rect.top + (rect.height - size.height) / 2 }
        if (placement === "left") { left = rect.left - size.width - gap; top = rect.top + (rect.height - size.height) / 2 }
        element.style.left = `${Math.max(4, Math.min(view.innerWidth - size.width - 4, left))}px`
        element.style.top = `${Math.max(4, Math.min(view.innerHeight - size.height - 4, top))}px`
      },
    })
    const over = (event: PointerEvent) => {
      // Touch taps emit pointerover right before pointerdown; skip hover tooltip checks, layout reads, and shell observers for touch (Row 1394).
      if (event.pointerType === "touch") return
      const target = trigger(event.target)
      if (!target || target === trigger(event.relatedTarget)) return
      if (event.buttons || !tooltipHasVisibleOverflow(target)) { hide(); return }
      hover.schedule(target, () => active === target)
      active = target
      watch()
    }
    const out = (event: PointerEvent) => {
      if (event.pointerType === "touch") return
      if (trigger(event.target) !== trigger(event.relatedTarget)) hide()
    }
    const focus = (event: FocusEvent) => {
      const target = trigger(event.target)
      if (target?.matches(":focus-visible")) {
        // The keyboard that comes back here because a panel closed was not moved by the person: its hint would lie over what they return to.
        const from = event.relatedTarget as Node | null
        hover.schedule(target, () => target.contains(doc.activeElement) && from?.isConnected !== false)
        active = target
        watch()
      }
    }
    const key = (event: KeyboardEvent) => { if (event.key === "Escape") hide() }
    root.addEventListener("pointerover", over, { passive: true }); root.addEventListener("pointerout", out, { passive: true })
    root.addEventListener("focusin", focus); root.addEventListener("focusout", hide)
    doc.addEventListener("pointerdown", hide, { passive: true }); doc.addEventListener("keydown", key)
    view.addEventListener("blur", hide); view.addEventListener("resize", hide); doc.addEventListener("scroll", hide, { capture: true, passive: true })
    return () => {
      hide()
      root.removeEventListener("pointerover", over); root.removeEventListener("pointerout", out)
      root.removeEventListener("focusin", focus); root.removeEventListener("focusout", hide)
      doc.removeEventListener("pointerdown", hide); doc.removeEventListener("keydown", key)
      view.removeEventListener("blur", hide); view.removeEventListener("resize", hide); doc.removeEventListener("scroll", hide, true)
    }
  }, [bindings, platform])
  return <div ref={tip} className="app-tooltip" role="tooltip" aria-hidden="true" />
})
