// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { memo, useEffect, useLayoutEffect, useRef, useState, type RefObject } from "react"
import type { PersonAgentTotals } from "@chariox/terminal-domain"
import { activeTabForFrame, visibleDeskWindows, type Desk, type WindowTab } from "@chariox/terminal-os-model"
import { ActionControl } from "./action-control.js"
import { Icon } from "./icon.js"
import { Overlay } from "./overlay.js"
import { StartButton } from "./start-button.js"
import { windowIcon, windowTitle } from "./window-title.js"
import { usePhoneScreenBack } from "./use-phone-screen-back.js"
import { leaveMoving } from "./phone-leave.js"
import { useFastTouchTap } from "./use-fast-touch-tap.js"
import { afterPicture } from "./after-picture.js"
import { useWindowPreviews } from "./use-window-previews.js"
import { isDeliberateSwipeUp, isUpwardSwipeLock, SWIPE_CANCEL_X_PX, useOverviewSwipeClose } from "./use-overview-swipe-close.js"

const PhoneWindowSwitcherActiveEffects = memo(function PhoneWindowSwitcherActiveEffects({ surface, track, desk, hasOpenPhoneWindow, dismiss, closeWindow, onDeskRef, swallowed }: {
  readonly surface: RefObject<HTMLDivElement | null>
  readonly track: RefObject<HTMLDivElement | null>
  readonly desk: Desk
  readonly hasOpenPhoneWindow: boolean
  readonly dismiss: () => void
  readonly closeWindow: (id: string) => void
  readonly onDeskRef: RefObject<() => void>
  readonly swallowed: RefObject<boolean>
}) {
  usePhoneScreenBack(dismiss)
  useLayoutEffect(() => {
    const shell = surface.current?.closest<HTMLElement>(".shell")
    if (!shell) return
    // Mark only the floating chrome children (not .desktop) so opening/closing the switcher avoids
    // recalculating styles across the entire app DOM and keeps the window visible under the zoom-in exit.
    // When a phone window is already open, .dock is off-screen with content-visibility: hidden
    // (excluded from focus, hit-testing, and accessibility); skip mutating inert across ~98 dock nodes.
    const hidden: HTMLElement[] = []
    const marked: HTMLElement[] = []
    for (const child of shell.children) {
      const el = child as HTMLElement
      const isChrome = el.classList.contains("prompt-bar") || (!hasOpenPhoneWindow && el.classList.contains("dock"))
      if (isChrome) {
        el.setAttribute("data-phone-switcher", "true")
        hidden.push(el)
        if (!el.inert) {
          el.inert = true
          marked.push(el)
        }
      }
    }
    return () => {
      for (const el of hidden) el.removeAttribute("data-phone-switcher")
      for (const el of marked) el.inert = false
    }
  }, [surface, hasOpenPhoneWindow])
  useOverviewSwipeClose(surface, track, closeWindow, () => onDeskRef.current(), swallowed)
  useFastTouchTap(surface, true, ".phone-switch-desk, .phone-switcher-start")
  return null
})

const PhoneWindowSwitcherPreviews = memo(function PhoneWindowSwitcherPreviews({ track, desk, still }: { readonly track: RefObject<HTMLDivElement | null>; readonly desk: Desk; readonly still: RefObject<boolean> }) {
  useWindowPreviews(track, desk, { defer: true, still })
  return null
})

export type PhoneWindowSwitcherProps = {
  desk: Desk; name: string; onDesk: () => void; onChoose: (id: string, tab: string) => void; closeWindow: (id: string) => void
  dismiss: () => void; start: () => void; totals: PersonAgentTotals; status: (tab: WindowTab) => string | undefined; prewarm?: boolean
  /** A window was chosen: the list lets everything go at once but is taken away later, when that holds no movement up. */
  leaving?: boolean
}

export const PhoneWindowSwitcher = memo(function PhoneWindowSwitcher({ desk: current, name, onDesk, onChoose, closeWindow, dismiss, start, totals, status, prewarm = false, leaving = false }: PhoneWindowSwitcherProps) {
  const surface = useRef<HTMLDivElement>(null)
  const track = useRef<HTMLDivElement>(null)
  // The leaving list stays as it was: with the chosen window's Desk it would copy every page again.
  const deskRef = useRef(current)
  if (!leaving) deskRef.current = current
  const desk = deskRef.current
  const windows = visibleDeskWindows(desk)
  const initial = useRef(windows.find(win => win.id === desk.focusedWindowId)?.id ?? windows[0]?.id ?? null)
  const [selected, setSelected] = useState<string | null>(initial.current)
  const prevWindowCount = useRef(windows.length)
  const onDeskRef = useRef(onDesk)
  onDeskRef.current = onDesk
  const closingRef = useRef(false)
  const closeCleanupRef = useRef<(() => void) | null>(null)
  const scrollRafRef = useRef<{ readonly view: Window; readonly id: number } | null>(null)
  useEffect(() => () => {
    closeCleanupRef.current?.()
    closeCleanupRef.current = null
    if (scrollRafRef.current) {
      scrollRafRef.current.view.cancelAnimationFrame(scrollRafRef.current.id)
      scrollRafRef.current = null
    }
  }, [])
  const chooseCard = (winId: string, tabId: string, cardEl: HTMLElement | null) => {
    if (closingRef.current) return
    closingRef.current = true
    const layer = surface.current?.closest<HTMLElement>(".phone-switcher-layer") ?? null
    const view = layer?.ownerDocument.defaultView
    const motion = Boolean(
      layer
      && cardEl
      && layer.isConnected
      && !layer.hidden
      && !layer.inert
      && view?.matchMedia?.("(prefers-reduced-motion: no-preference)")?.matches,
    )
    if (!motion || !layer || !cardEl) {
      onChoose(winId, tabId)
      return
    }
    const ZOOM_MS = 115
    // From its first picture on the zoom runs by itself: the window is built meanwhile and comes in below it.
    closeCleanupRef.current = afterPicture(view ?? null, () => onChoose(winId, tabId))
    cardEl.style.transition = `transform ${ZOOM_MS}ms cubic-bezier(0.22, 1, 0.36, 1)`
    cardEl.style.transform = "scale(1.22)"
    layer.style.transition = `opacity ${ZOOM_MS}ms ease-out`
    layer.style.opacity = "0"
  }
  const centerCard = (index: number) => {
    const row = track.current, card = row?.children[index] as HTMLElement | undefined
    if (!row || !card) return
    row.scrollLeft = card.offsetLeft - (row.clientWidth - card.offsetWidth) / 2
    setSelected(card.dataset.phoneCard ?? null)
  }
  const centered = (): { readonly card: HTMLElement; readonly index: number } | undefined => {
    const row = track.current
    if (!row || row.children.length === 0) return undefined
    const center = row.scrollLeft + row.clientWidth / 2
    const children = row.children
    let best = children[0] as HTMLElement
    let bestIndex = 0
    let bestDist = Math.abs(best.offsetLeft + best.offsetWidth / 2 - center)
    for (let i = 1; i < children.length; i++) {
      const card = children[i] as HTMLElement
      const dist = Math.abs(card.offsetLeft + card.offsetWidth / 2 - center)
      if (dist < bestDist) { best = card; bestIndex = i; bestDist = dist }
    }
    return { card: best, index: bestIndex }
  }
  // Where the list was opened from may be gone by now: a key must not reach a card nobody sees.
  useLayoutEffect(() => {
    const focused = surface.current?.ownerDocument.activeElement as HTMLElement | null | undefined
    if (leaving && focused && surface.current?.contains(focused)) focused.blur()
  }, [leaving])
  const hasOpenPhoneWindow = Boolean(desk.focusedWindowId && !desk.windows.find(win => win.id === desk.focusedWindowId)?.minimized)
  useLayoutEffect(() => {
    const row = track.current
    if (!row || !initial.current) return
    const children = row.children
    let targetIndex = -1
    for (let i = 0; i < children.length; i++) {
      if ((children[i] as HTMLElement).dataset.phoneCard === initial.current) {
        targetIndex = i
        break
      }
    }
    // Card 0 is already centered at scrollLeft = 0 by CSS padding (14vw) and scroll-snap; avoid forced offsetLeft reflow on open.
    if (targetIndex <= 0) return
    const view = row.ownerDocument.defaultView
    const vw = view?.innerWidth ?? 0
    if (vw > 0) row.scrollLeft = Math.round(targetIndex * vw * 0.76)
    else {
      const card = children[targetIndex] as HTMLElement
      row.scrollLeft = card.offsetLeft - (row.clientWidth - card.offsetWidth) / 2
    }
  }, [])
  useLayoutEffect(() => {
    const previous = prevWindowCount.current
    prevWindowCount.current = windows.length
    if (prewarm) return
    if (previous > 0 && windows.length === 0) {
      onDeskRef.current()
      return
    }
    if (selected && !windows.some(win => win.id === selected)) {
      setSelected(centered()?.card.dataset.phoneCard ?? null)
    }
  }, [windows, selected, prewarm])
  // A chosen card has already moved into its window.
  useLayoutEffect(() => {
    const layer = prewarm ? null : surface.current?.closest<HTMLElement>(".phone-switcher-layer")
    return () => { if (layer && !closingRef.current) leaveMoving(layer) }
  }, [prewarm])

  useLayoutEffect(() => {
    const layer = leaving ? surface.current?.closest<HTMLElement>(".phone-switcher-layer") : null
    if (layer) Object.assign(layer.style, { opacity: "0", pointerEvents: "none" })
  }, [leaving])

  const swallowed = useRef(false)

  // Non-touch pointer drag (mouse/pen) shares the same deliberate upward swipe rule.
  const drag = useRef<{ id: number; x: number; y: number; left: number; card: HTMLElement; axis?: "x" | "y" } | null>(null)
  const finishMouseDrag = (event: React.PointerEvent, cancel: boolean) => {
    if (event.pointerType === "touch") return
    const press = drag.current
    if (!press || press.id !== event.pointerId) return
    drag.current = null
    const row = track.current!
    row.removeAttribute("data-dragging")
    press.card.style.removeProperty("translate")
    press.card.style.removeProperty("opacity")
    delete press.card.dataset.swipingUp
    if (!press.axis) return
    swallowed.current = true
    const dx = event.clientX - press.x, dy = event.clientY - press.y
    if (press.axis === "y" && !cancel && isDeliberateSwipeUp(dx, dy)) {
      closeWindow(press.card.dataset.phoneCard!)
    } else if (press.axis === "x" && !cancel && Math.abs(dx) > 36) {
      const width = press.card.offsetWidth
      const original = Math.round(press.left / (width + (row.clientWidth * .04)))
      centerCard(Math.max(0, Math.min(row.children.length - 1, original + (dx < 0 ? 1 : -1))))
    } else {
      const current = centered()
      if (current) centerCard(current.index)
    }
  }
  const onSurfaceClick = (event: React.MouseEvent<HTMLDivElement>) => {
    if (swallowed.current) { swallowed.current = false; return }
    const target = event.target as Element | null
    if (!target || target.closest("[data-phone-card], button")) return
    onDesk()
  }
  const onTrackScroll = () => {
    const row = track.current
    if (!row || row.children.length <= 1) return
    const sync = () => {
      scrollRafRef.current = null
      const id = centered()?.card.dataset.phoneCard
      if (id) setSelected(prev => prev === id ? prev : id)
    }
    const view = row.ownerDocument.defaultView
    if (typeof view?.requestAnimationFrame !== "function") {
      sync()
      return
    }
    if (scrollRafRef.current) return
    scrollRafRef.current = { view, id: view.requestAnimationFrame(sync) }
  }
  return <Overlay label="All windows" className="phone-switcher" layer="phone-switcher-layer" deferFocus="after-transition" prewarm={prewarm} leaving={leaving} onClose={dismiss}>
    <div className="phone-switcher-surface" ref={surface} onClick={onSurfaceClick}>
      <ActionControl action="app.open"><button type="button" className="phone-switch-desk" onClick={onDesk}><Icon name="desktop" />{name}</button></ActionControl>
      <div className="phone-cards" ref={track} onScroll={onTrackScroll}
        onPointerDown={e => {
          if (e.pointerType === "touch" || !e.isPrimary || e.button !== 0) return
          const card = (e.target as HTMLElement).closest<HTMLElement>("[data-phone-card]")
          if (!card) return
          swallowed.current = false
          drag.current = { id: e.pointerId, x: e.clientX, y: e.clientY, left: e.currentTarget.scrollLeft, card }
        }}
        onPointerMove={e => {
          if (e.pointerType === "touch") return
          const press = drag.current
          if (!press || e.pointerId !== press.id) return
          const dx = e.clientX - press.x, dy = e.clientY - press.y
          if (!press.axis) {
            if (isUpwardSwipeLock(dx, dy)) {
              press.axis = "y"
              press.card.dataset.swipingUp = "true"
            } else if (Math.abs(dx) >= SWIPE_CANCEL_X_PX && Math.abs(dx) >= Math.abs(dy)) {
              press.axis = "x"
            } else return
            e.currentTarget.setPointerCapture(e.pointerId)
            e.currentTarget.dataset.dragging = "true"
          }
          if (press.axis === "x") e.currentTarget.scrollLeft = press.left - dx
          else {
            const lift = Math.min(0, dy)
            press.card.style.translate = `0 ${lift}px`
            press.card.style.opacity = String(Math.max(0.25, 1 + lift / 240))
          }
        }}
        onPointerUp={e => finishMouseDrag(e, false)} onPointerCancel={e => finishMouseDrag(e, true)}
        onClickCapture={e => { if (e.detail && swallowed.current) { e.stopPropagation(); swallowed.current = false } }}>
        {windows.map(win => {
          const tab = activeTabForFrame(win)
          const title = windowTitle(win)
          const detail = win.minimized ? "Minimized" : status(tab)
          return <article className="phone-card" key={win.id} data-phone-card={win.id} data-origin={win.id === initial.current || undefined}>
            <header className="phone-card-head" onClick={event => chooseCard(win.id, tab.id, event.currentTarget.closest<HTMLElement>("[data-phone-card]"))}>
              <span className="phone-card-icon" aria-hidden="true"><Icon name={windowIcon(tab)} /></span>
              <span className="phone-card-title"><strong>{title}</strong>{detail ? <small>{detail}</small> : null}</span>
            </header>
            <div className="phone-card-screen">
              <div className="phone-card-preview" inert aria-hidden="true"><Icon name={windowIcon(tab)} /><div data-preview-window={win.id} /></div>
              <ActionControl action="window.focus"><button type="button" className="phone-card-open" data-autofocus={win.id === desk.focusedWindowId || undefined} data-reveal-window={win.id} aria-label={detail ? `${title}, ${detail}` : title} aria-current={win.id === selected || undefined}
                onClick={event => chooseCard(win.id, tab.id, event.currentTarget.closest<HTMLElement>("[data-phone-card]"))}
                onKeyDown={event => { if (event.key === "Delete" || event.key === "Backspace") { event.preventDefault(); closeWindow(win.id) } }} /></ActionControl>
            </div>
          </article>
        })}
      </div>
      {windows.length === 0 ? <p className="phone-switcher-empty">No open windows</p> : null}
      <StartButton totals={totals} open={false} onClick={start} variant="overview" />
    </div>
    {!prewarm && <PhoneWindowSwitcherPreviews track={track} desk={desk} still={closingRef} />}
    {!prewarm && !leaving && <PhoneWindowSwitcherActiveEffects surface={surface} track={track} desk={desk} hasOpenPhoneWindow={hasOpenPhoneWindow} dismiss={dismiss} closeWindow={closeWindow} onDeskRef={onDeskRef} swallowed={swallowed} />}
  </Overlay>
})
