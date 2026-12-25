// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// A modal panel over the shell. It takes keyboard focus when it opens, keeps
// Tab inside, closes on Escape, and gives focus back to what had it.
import { useBackdropDismiss } from "./dismiss-gesture.js"
import { PhoneSheet } from "./phone-sheet.js"
import { usePhoneOverlay } from "./phone-overlay.js"
import { useCompact } from "./use-compact.js"
import { memo, useEffect, useRef, type ComponentProps, type ComponentType, type KeyboardEvent as ReactKeyboardEvent, type ReactNode } from "react"
import { createPortal } from "react-dom"
import { outOfReach } from "./out-of-reach.js"

export const focusable = "button, [href], input, select, textarea, [tabindex]:not([tabindex='-1'])"

/** A window frame and the Prompt bar contain their fixed children, so an overlay lives on the shell itself. */
const shellHost = () => document.querySelector<HTMLElement>(".terminal-os .shell") ?? document.body

/** Where focus came from outside each open overlay: the fallback when one overlay hands straight off to another (Rooms list -> New Room) and its own opener is gone. */
const overlayOutsideOpeners = new WeakMap<Element, HTMLElement | null>()

function outsideOpenerOf(active: HTMLElement | null): HTMLElement | null {
  const parentOverlay = active?.closest("[aria-modal='true']")
  return parentOverlay && overlayOutsideOpeners.has(parentOverlay) ? (overlayOutsideOpeners.get(parentOverlay) ?? null) : null
}

/** Controls a closing overlay is about to return focus to on the next frame; a parent overlay's delayed initial focus yields to them. */
const pendingFocusReturns = new Set<HTMLElement>()

/** A target inside an unfocused window behind the front one would pull that window back in front on focus(). */
function inUnfocusedWindow(node: Element): boolean {
  const frame = node.closest<HTMLElement>(".window-frame[data-focused]")
  return frame !== null && frame.dataset.focused !== "true"
}

function focusedWindowFrame(): HTMLElement | null {
  return document.querySelector<HTMLElement>(".desktop[data-desk-active='true'] .window-frame[data-focused='true']")
    ?? document.querySelector<HTMLElement>(".window-frame[data-focused='true']")
}

/** The page behind the top sheet takes no input. A browser that does not know `inert` has it only as a property. */
function takesNoInput(node: Element): boolean {
  if (node.closest(outOfReach)) return true
  for (let at = node as HTMLElement | null; at; at = at.parentElement) if (at.inert) return true
  return false
}

/** Whether another open modal overlay remains behind `current` and should keep focus when `current` closes. */
function hasOtherOpenModal(current: Element | null): boolean {
  for (const node of document.querySelectorAll(".shell-overlay > [aria-modal='true']")) {
    if (node !== current && !node.closest("[hidden]")) return true
  }
  return false
}

export const Overlay = memo(function Overlay({ label, className, layer = "", host, open = true, dismissible = true, scoped = false, beside = false, deferFocus = false, prewarm = false, Sheet = PhoneSheet, onClose, onHome, children }: { readonly label: string; readonly className: string; readonly layer?: string; readonly open?: boolean; readonly dismissible?: boolean; readonly scoped?: boolean; /** Waits beside what the person does: it takes no focus and a press outside it does not close it. */ readonly beside?: boolean; readonly deferFocus?: boolean | "after-transition"; readonly prewarm?: boolean; readonly Sheet?: ComponentType<ComponentProps<typeof PhoneSheet>>; readonly host?: HTMLElement; readonly onClose: () => void; readonly onHome?: () => void; readonly children: ReactNode }) {
  const compact = useCompact()
  const active = open && !prewarm
  const panel = useRef<HTMLDivElement | null>(null)
  const opener = useRef(document.activeElement as HTMLElement | null)
  const outsideOpener = useRef(outsideOpenerOf(opener.current))
  const originStack = useRef(opener.current?.closest<HTMLElement>("[data-agent-work-stack]"))
  const previousActive = useRef(active)
  if (active && !previousActive.current) { opener.current = document.activeElement as HTMLElement | null; outsideOpener.current = outsideOpenerOf(opener.current) }
  previousActive.current = active
  const close = useRef(onClose)
  close.current = onClose
  const home = useRef(onHome)
  home.current = onHome
  usePhoneOverlay(
    () => panel.current ?? host ?? null,
    active && compact && !scoped && !beside,
    dismissible ? () => (home.current ?? close.current)() : undefined,
  )
  const backdropDismiss = useBackdropDismiss(() => close.current(), { enabled: active && !beside })
  // A provider can replace a focused startup control. Dismissal still belongs to its modal.
  const key = (event: KeyboardEvent | ReactKeyboardEvent) => {
    if (event.defaultPrevented || !active || !panel.current || takesNoInput(panel.current)) return
    if (scoped) {
      if (!panel.current.contains(document.activeElement)) return
    } else {
      const focusedSheet = document.activeElement?.closest("[data-phone-sheet]")
      // A revisited inspector can precede its opener in DOM order while it is the active sheet.
      // A sheet that has just opened takes the focus a frame later: until then the focus is still in the one below, which takes no input.
      const top = focusedSheet && !takesNoInput(focusedSheet) ? focusedSheet : [...document.querySelectorAll(".shell-overlay > [aria-modal='true']")].filter(node => !takesNoInput(node)).at(-1)
      if (top !== panel.current) return
    }
    if (event.key === "Escape") { event.preventDefault(); event.stopPropagation(); close.current(); return }
    if (event.key !== "Tab") return
    const items = [...panel.current.querySelectorAll<HTMLElement>(focusable)].filter(item => !item.hasAttribute("disabled"))
    const first = items[0], last = items.at(-1)
    if (!panel.current.contains(document.activeElement) || items.length === 0) { event.preventDefault(); (event.shiftKey ? last : first)?.focus(); if (!items.length) panel.current.focus() }
    else if (event.shiftKey && document.activeElement === first) { event.preventDefault(); last?.focus() }
    else if (!event.shiftKey && document.activeElement === last) { event.preventDefault(); first?.focus() }
  }
  useEffect(() => {
    if (!active) return
    const before = opener.current
    const outside = outsideOpener.current
    const dialog = panel.current
    if (dialog) overlayOutsideOpeners.set(dialog, outside ?? before)
    let focusFrame = 0
    let focusTimer: ReturnType<typeof setTimeout> | null = null
    let focusTransitionCleanup: (() => void) | null = null
    const applyFocus = () => {
      focusFrame = 0
      if (!dialog?.isConnected || takesNoInput(dialog)) return
      for (const target of pendingFocusReturns) {
        if (!target.isConnected) pendingFocusReturns.delete(target)
        else if (dialog.contains(target)) return
      }
      const first = dialog.querySelector<HTMLElement>("[data-autofocus]") ?? dialog.querySelector<HTMLElement>(focusable)
      if (!dialog.contains(document.activeElement)) (first ?? dialog).focus({ preventScroll: true })
    }
    const view = dialog?.ownerDocument.defaultView
    const overlayLayer = dialog?.parentElement
    if (!beside) {
      if (deferFocus === "after-transition" && typeof view?.requestAnimationFrame === "function" && overlayLayer && view.matchMedia?.("(prefers-reduced-motion: no-preference)")?.matches) {
        let settled = false
        const settle = () => {
          if (settled) return
          settled = true
          focusTransitionCleanup?.()
          focusTransitionCleanup = null
          focusFrame = view.requestAnimationFrame(applyFocus)
        }
        const onEnd = (event: TransitionEvent) => { if (event.target === overlayLayer && event.propertyName === "opacity") settle() }
        overlayLayer.addEventListener("transitionend", onEnd)
        focusTimer = setTimeout(settle, 400)
        focusTransitionCleanup = () => {
          overlayLayer.removeEventListener("transitionend", onEnd)
          if (focusTimer !== null) { clearTimeout(focusTimer); focusTimer = null }
        }
      } else if (deferFocus && typeof view?.requestAnimationFrame === "function") focusFrame = view.requestAnimationFrame(applyFocus)
      else applyFocus()
    }
    if (!scoped) document.addEventListener("keydown", key)
    return () => {
      focusTransitionCleanup?.()
      focusTransitionCleanup = null
      if (focusTimer !== null) { clearTimeout(focusTimer); focusTimer = null }
      if (focusFrame && typeof view?.cancelAnimationFrame === "function") view.cancelAnimationFrame(focusFrame)
      if (!scoped) document.removeEventListener("keydown", key)
      // A chosen window may already have taken focus during the same commit.
      const focused = document.activeElement
      if (focused && focused !== document.body && !dialog?.contains(focused)) return
      // A nested overlay returns to the control that opened it; one that replaced its opener's overlay returns to where that came from.
      // Never return focus into a window behind the newly focused front window (row 2263): WindowView onFocus would pull that old window back in front.
      const candidate = before?.isConnected ? before : outside?.isConnected ? outside : originStack.current
      if (!candidate) return
      const target = inUnfocusedWindow(candidate) ? focusedWindowFrame() : candidate
      if (!target) return
      if (deferFocus === "after-transition" && typeof view?.requestAnimationFrame === "function") {
        pendingFocusReturns.add(target)
        view.requestAnimationFrame(() => {
          pendingFocusReturns.delete(target)
          const activeNow = document.activeElement
          if (activeNow && activeNow !== document.body && !dialog?.contains(activeNow)) return
          const destination = inUnfocusedWindow(target) ? focusedWindowFrame() : target
          if (destination && destination.isConnected && !takesNoInput(destination)) destination.focus({ preventScroll: true })
        })
      } else if (!takesNoInput(target)) {
        target.focus({ preventScroll: true })
      }
    }
  }, [active, scoped, beside, deferFocus])
  return createPortal(
    <div hidden={!open} inert={prewarm || undefined} data-phone-prewarm={prewarm ? "true" : undefined} className={`shell-overlay ${layer}`.trim()} onPointerDown={event => { if (active && !beside && event.target === event.currentTarget && hasOtherOpenModal(panel.current)) event.preventDefault() }} {...backdropDismiss}>
      <div ref={panel} tabIndex={-1} className={className} role={prewarm ? undefined : "dialog"} aria-modal={scoped || prewarm ? undefined : (open || undefined)} aria-hidden={prewarm || undefined} aria-label={label} onKeyDown={key}>
        {active && !scoped && className !== "phone-switcher" && <Sheet back={dismissible ? onClose : undefined} deferFocus={Boolean(deferFocus)} />}
        {children}
      </div>
    </div>,
    host ?? shellHost(),
  )
})
