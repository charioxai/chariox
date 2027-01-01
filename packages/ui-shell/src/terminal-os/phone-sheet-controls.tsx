// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { memo, useEffect, useLayoutEffect, useRef } from "react"
import { ensureHeadStyle, warmHeadStyle } from "./head-style.js"
import { leaveMoving, stopLeaving } from "./phone-leave.js"
import { acquirePhoneOverlay } from "./phone-overlay.js"
import { createSheetDrag } from "./phone-sheet-drag.js"
import { ActionControl } from "./action-control.js"
import { phoneWorkSheetStyles } from "./phone-work-sheet-styles.js"
import { Icon } from "./icon.js"
import { outOfReach } from "./out-of-reach.js"

warmHeadStyle("phone-work-sheet", phoneWorkSheetStyles)

const controls = "button:not(:disabled), input:not(:disabled):not([type=hidden]), textarea:not(:disabled), select:not(:disabled), [href], [tabindex='0']"
const sheets: HTMLElement[] = []
const scrims = new Map<HTMLElement, HTMLDivElement>()
const covered = new Map<HTMLElement, () => void>()
let lastContainedFocus: HTMLElement | null = null
type PendingRestore = {
  readonly resolveTarget: () => HTMLElement | null
  readonly deferredFocus: Array<() => void>
}
const pendingRestores = new Set<PendingRestore>()

function coverBackground() {
  const next = new Set<HTMLElement>()
  const top = sheets.at(-1)
  if (top) {
    const isMenu = top.matches(".provider-menu[role=menu]")
    // Lightweight action menus (.provider-menu[role=menu]) absorb taps via .phone-menu-scrim and trap focus in JS,
    // so only mark shell siblings inert when a non-menu modal sheet is open (preserving shell inert across nested menus).
    let modalBase: HTMLElement | undefined = isMenu ? undefined : top
    if (isMenu) {
      for (let i = sheets.length - 2; i >= 0; i--) {
        if (!sheets[i]!.matches(".provider-menu[role=menu]")) { modalBase = sheets[i]; break }
      }
    }
    const shell = modalBase?.closest(".shell")
    for (let node: HTMLElement | undefined = modalBase; node && shell && node !== shell; node = node.parentElement ?? undefined) {
      for (const sibling of node.parentElement?.children ?? []) {
        const element = sibling as HTMLElement
        if (element === node || element.tagName === "STYLE" || element.hasAttribute("data-phone-field-dictation") || element.hasAttribute("data-phone-keyboard") || element.hasAttribute("data-notification-banner-layer") || element.contains(top)) continue
        next.add(element)
      }
    }
    if (isMenu) {
      for (const sheet of sheets) {
        if (sheet === top || sheet.contains(top)) continue
        next.add(sheet)
      }
    }
  }
  for (const [element, uncover] of covered) {
    if (!next.has(element)) {
      uncover()
      covered.delete(element)
    }
  }
  for (const element of next) if (!covered.has(element) && !element.inert) covered.set(element, cover(element, Boolean(top?.closest(".shell-overlay"))))
  for (const [sheet, scrim] of scrims) scrim.style.visibility = sheet === top ? "" : "hidden"
}

/**
 * Keeps what lies under a sheet out of reach, until the returned function is called. An overlay's layer takes every touch on the screen, and
 * any sheet lies over the whole Desk: a mark is enough there. `inert` would restyle every element under the sheet at each opening and closing.
 */
function cover(element: HTMLElement, overlaid: boolean): () => void {
  if (!overlaid && !element.matches(".desktop")) {
    element.inert = true
    return () => { element.inert = false }
  }
  element.dataset.underSheet = ""
  const exposed = !element.hasAttribute("aria-hidden")
  if (exposed) element.setAttribute("aria-hidden", "true")
  return () => {
    delete element.dataset.underSheet
    // A Desk that was left meanwhile stays hidden from assistive technology.
    if (exposed && element.dataset.deskActive !== "false") element.removeAttribute("aria-hidden")
  }
}

const isInert = (node: HTMLElement) => {
  for (let at: HTMLElement | null = node; at; at = at.parentElement) if (at.inert) return true
  return false
}

function resolveRestoreTarget(opener: HTMLElement | null | undefined): HTMLElement | null {
  if (!opener) return null
  const target = opener.matches("[data-phone-service-menu]")
    ? opener.closest(".shell")?.querySelector<HTMLElement>("[data-phone-window-menu]") ?? opener
    : opener
  if (!target.isConnected || target.closest(outOfReach) || isInert(target)) return null
  const top = sheets.at(-1)
  if (top && !top.contains(target)) return null
  return target
}

function findPendingRestoreFor(sheet: HTMLElement): PendingRestore | null {
  for (const pending of pendingRestores) {
    const target = pending.resolveTarget()
    if (target && sheet.contains(target)) return pending
  }
  return null
}

/** The existing dialog or picker keeps its contents, actions and caller. Only the top sheet takes keyboard input. */
const PhoneSheetControls = memo(function PhoneSheetControls({ back, onHome, opener, deferFocus = false }: { back?: (() => void) | undefined; onHome?: (() => void) | undefined; opener?: HTMLElement | null; deferFocus?: boolean | undefined }) {
  const grip = useRef<HTMLDivElement>(null)
  const scrimRef = useRef<HTMLDivElement | null>(null)
  const activeAtClose = useRef<Element | null>(null)
  const pendingRestoreRef = useRef<{ readonly opener: HTMLElement; readonly pending: PendingRestore } | null>(null)
  const backRef = useRef(back)
  backRef.current = back
  const onHomeRef = useRef(onHome)
  onHomeRef.current = onHome
  const dragRef = useRef<ReturnType<typeof createSheetDrag> | null>(null)
  if (!dragRef.current) {
    dragRef.current = createSheetDrag(
      () => (backRef.current ? { sheet: grip.current?.parentElement ?? null, scrim: scrimRef.current } : { sheet: null }),
      () => backRef.current?.(),
    )
  }
  useLayoutEffect(() => {
    if (pendingRestoreRef.current) {
      pendingRestores.delete(pendingRestoreRef.current.pending)
      pendingRestoreRef.current = null
    }
    const bar = grip.current, sheet = bar?.parentElement
    if (!bar || !sheet) return
    const doc = sheet.ownerDocument
    ensureHeadStyle(doc, "phone-work-sheet", phoneWorkSheetStyles)
    // A menu can lie in the layer of the sheet that opened it; that layer is not its own.
    const overlay = !sheet.matches(".provider-menu, .session-flyout-panel") && sheet.parentElement?.matches(".shell-overlay") ? sheet.parentElement : null
    const modal = sheet.matches(".ds-modal-inner") ? sheet.closest<HTMLElement>("dialog.ds-modal") : null
    const layer = sheet.matches("[aria-modal=true]") && overlay ? overlay : sheet
    const viewport = doc.defaultView?.visualViewport
    // Rely on CSS fallback (calc(100dvh - var(--phone-status-height, 0px))) on Frame 1; sync visualViewport on rAF and resize/scroll
    // so opening a phone sheet never forces a synchronous UpdateLayoutTree + Layout flush before first paint.
    let lastTop = "", lastHeight = ""
    const resize = () => {
      if (!viewport || doc.hidden) return
      // Only mutate custom properties when visualViewport differs from the CSS 100dvh default (e.g. OS soft keyboard open),
      // avoiding redundant Frame-2 inline style invalidations in the middle of the slide-up animation.
      const nextTop = viewport.offsetTop > 0 ? viewport.offsetTop + "px" : ""
      const viewH = view?.innerHeight ?? viewport.height
      const nextHeight = Math.abs(viewport.height - viewH) > 1 ? `calc(${viewport.height}px - var(--phone-status-height, 0px))` : ""
      if (nextTop !== lastTop) {
        lastTop = nextTop
        if (nextTop) sheet.style.setProperty("--phone-sheet-top", nextTop)
        else sheet.style.removeProperty("--phone-sheet-top")
      }
      if (nextHeight !== lastHeight) {
        lastHeight = nextHeight
        if (nextHeight) sheet.style.setProperty("--phone-sheet-height", nextHeight)
        else sheet.style.removeProperty("--phone-sheet-height")
      }
    }
    const short = sheet.matches(".short-sheet, .phone-machine-detail, .provider-menu[role=menu]")
    /** The look of a phone sheet at this level. */
    const dress = (at: number) => {
      sheet.dataset.phoneSheet = ""
      if (overlay) overlay.dataset.hasPhoneSheet = "true"
      if (modal) modal.dataset.hasPhoneSheet = "true"
      layer.style.setProperty("--phone-sheet-level", String(at))
      if (at >= 2) layer.dataset.phoneSheetNested = "true"
      else delete layer.dataset.phoneSheetNested
    }
    const undress = () => {
      delete sheet.dataset.phoneSheet
      delete sheet.dataset.phoneWindowSheet
      delete layer.dataset.phoneSheetNested
      if (overlay) delete overlay.dataset.hasPhoneSheet
      if (modal) delete modal.dataset.hasPhoneSheet
      for (const name of ["--phone-sheet-top", "--phone-sheet-height"]) sheet.style.removeProperty(name)
      layer.style.removeProperty("--phone-sheet-level")
    }
    stopLeaving(overlay ?? sheet)
    sheets.push(sheet)
    coverBackground()
    // A nested picker may be a sibling portal. Its layer belongs above its caller's overlay.
    const level = sheets.length
    dress(level)
    // Standalone sheets (not wrapped in Overlay) register themselves so the home edge lifts above them and home swipe dismisses them.
    const terminalHost = !overlay ? sheet.closest<HTMLElement>(".terminal-os") : null
    const releasePhoneOverlay = terminalHost
      ? acquirePhoneOverlay(terminalHost, () => { (onHomeRef.current ?? backRef.current)?.() })
      : null
    const shell = sheet.closest<HTMLElement>(".shell")
    let shellObserver: MutationObserver | null = null
    if (shell && sheet.matches(".short-sheet, .provider-menu[role=menu]")) {
      const syncWindowSheet = () => {
        if (shell.dataset.phoneWindow === "true") sheet.dataset.phoneWindowSheet = "true"
        else delete sheet.dataset.phoneWindowSheet
      }
      syncWindowSheet()
      const MO = doc.defaultView?.MutationObserver
      if (typeof MO === "function") {
        shellObserver = new MO(syncWindowSheet)
        shellObserver.observe(shell, { attributes: true, attributeFilter: ["data-phone-window"] })
      }
    }
    const view = doc.defaultView
    let fitFrame = 0
    if (viewport) {
      if (view?.requestAnimationFrame) fitFrame = view.requestAnimationFrame(() => { fitFrame = 0; resize() })
      else resize()
    }
    let scrim: HTMLDivElement | null = null
    if (sheet.matches(".provider-menu[role=menu]") && sheet.parentElement) {
      scrim = doc.createElement("div")
      scrim.className = "phone-menu-scrim"
      scrim.setAttribute("aria-hidden", "true")
      scrim.style.zIndex = "var(--z-sheet)"
      if (backRef.current) {
        scrim.dataset.phoneMenuScrim = "true"
        scrim.addEventListener("click", event => { event.stopPropagation(); backRef.current?.() })
      }
      // Append rather than insertBefore so Blink does not invalidate following .shell siblings;
      // the open menu sits on --z-menu, strictly above scrim's --z-sheet, preserving identical stacking order.
      sheet.parentElement.appendChild(scrim)
      scrims.set(sheet, scrim)
      coverBackground()
    }
    scrimRef.current = scrim
    viewport?.addEventListener("resize", resize)
    viewport?.addEventListener("scroll", resize, { passive: true })
    const focus = () => {
      const target = sheet.querySelector<HTMLElement>("[data-autofocus], [autofocus]") ?? sheet.querySelector<HTMLElement>(controls) ?? sheet
      target.focus({ preventScroll: true })
      return target
    }
    const contain = (event: FocusEvent) => {
      if (sheets.at(-1) === sheet && sheet.isConnected && !sheet.closest(outOfReach) && !sheet.contains(event.target as Node) && !(event.target as Element | null)?.closest?.("[data-phone-field-dictation]")) {
        const target = focus()
        lastContainedFocus = findPendingRestoreFor(sheet) || !target.matches("[data-autofocus], [autofocus]") ? target : null
      }
    }
    const tab = (event: KeyboardEvent) => {
      if (event.key !== "Tab" || sheets.at(-1) !== sheet || sheet.closest(outOfReach)) return
      const items = [...sheet.querySelectorAll<HTMLElement>(controls)].filter(item => !item.closest("[inert], [hidden]") && item.checkVisibility?.() !== false)
      const index = items.indexOf(doc.activeElement as HTMLElement)
      event.preventDefault()
      event.stopImmediatePropagation()
      const next = index < 0 ? (event.shiftKey ? items.length - 1 : 0) : (index + (event.shiftKey ? -1 : 1) + items.length) % items.length
      ;(items[next] ?? sheet).focus({ preventScroll: true })
    }
    doc.addEventListener("focusin", contain)
    doc.addEventListener("keydown", tab, true)
    return () => {
      dragRef.current?.cancel()
      scrimRef.current = null
      if (fitFrame) view?.cancelAnimationFrame(fitFrame)
      if (sheet.dataset.sheetGone === undefined) {
        const over = sheet.dataset.phoneWindowSheet, top = sheet.style.getPropertyValue("--phone-sheet-top"), height = sheet.style.getPropertyValue("--phone-sheet-height")
        // One level down it stays above the sheet that opened it and below one that opens now; the scrim goes back first, so it lies under its menu.
        if (scrim) leaveMoving(scrim)
        // A dialog's owner can take away all it stood in (the screenshot editor does).
        leaveMoving(overlay ?? modal ?? sheet, { scroller: sheet, ...(modal ? { topLayer: true, host: doc.body } : {}), dress: () => {
          dress(level - 1)
          if (over) sheet.dataset.phoneWindowSheet = over
          if (top) sheet.style.setProperty("--phone-sheet-top", top)
          // A short sheet stands on this height. A full one grows down behind the keyboard, which leaves too.
          if (height && short) sheet.style.setProperty("--phone-sheet-height", height)
          // Where the owner only hides the sheet, React has taken this bar out of it.
          if (bar.parentElement === sheet) return undress
          sheet.prepend(bar)
          return () => { bar.remove(); undress() }
        } })
      }
      delete sheet.dataset.sheetGone
      releasePhoneOverlay?.()
      scrims.delete(sheet)
      scrim?.remove()
      shellObserver?.disconnect()
      sheets.splice(sheets.indexOf(sheet), 1)
      coverBackground()
      undress()
      viewport?.removeEventListener("resize", resize)
      viewport?.removeEventListener("scroll", resize)
      doc.removeEventListener("focusin", contain)
      doc.removeEventListener("keydown", tab, true)
      lastContainedFocus = null
      activeAtClose.current = doc.activeElement
      if (opener) {
        const pending: PendingRestore = {
          resolveTarget: () => resolveRestoreTarget(opener),
          deferredFocus: [],
        }
        pendingRestoreRef.current = { opener, pending }
        pendingRestores.add(pending)
      }
    }
  }, [opener])
  // Restore opener focus after commitMutationEffects/resetAfterCommit so React 19's restoreSelection
  // cannot overwrite it when a deferred-focus sheet closes before its first animation frame, while
  // yielding to any newly mounted field that claimed focus in the same commit.
  useEffect(() => () => {
    if (grip.current) return
    const entry = pendingRestoreRef.current?.opener === opener ? pendingRestoreRef.current : null
    if (entry) {
      pendingRestoreRef.current = null
      pendingRestores.delete(entry.pending)
    }
    const runDeferredFocus = () => {
      if (!entry) return
      for (const fallback of entry.pending.deferredFocus.splice(0)) fallback()
    }
    const contained = lastContainedFocus
    lastContainedFocus = null
    const target = resolveRestoreTarget(opener)
    if (!target) {
      runDeferredFocus()
      return
    }
    const doc = target.ownerDocument
    const active = doc.activeElement as HTMLElement | null
    if (active === target) return
    if (!active || active === doc.body || active === doc.documentElement || active === activeAtClose.current || (contained !== null && active === contained)) {
      target.focus({ preventScroll: true })
    }
    const top = sheets.at(-1)
    if (top && !top.contains(doc.activeElement)) runDeferredFocus()
  }, [opener])
  // Defer initial sheet focus to a passive effect (or rAF when deferFocus is set) so mounting a phone sheet does not force synchronous UpdateLayoutTree + Layout inside click.
  useEffect(() => {
    const sheet = grip.current?.parentElement
    if (!sheet) return
    const applyFocus = () => {
      if (!sheet.isConnected || sheets.at(-1) !== sheet || sheet.closest(outOfReach)) return
      const doc = sheet.ownerDocument
      if (sheet.contains(doc.activeElement)) return
      const pending = findPendingRestoreFor(sheet)
      if (pending) {
        pending.deferredFocus.push(applyFocus)
        return
      }
      const keyboardOpener = (() => {
        if (!opener) return true
        try { return opener.matches(":focus-visible") } catch { return true }
      })()
      const target = sheet.querySelector<HTMLElement>("[data-autofocus], [autofocus]")
        ?? (keyboardOpener ? sheet.querySelector<HTMLElement>(controls) : null)
        ?? (sheet.hasAttribute("tabindex") ? sheet : sheet.querySelector<HTMLElement>(controls))
        ?? sheet
      target.focus({ preventScroll: true })
    }
    const view = sheet.ownerDocument.defaultView
    if (deferFocus && typeof view?.requestAnimationFrame === "function") {
      const frame = view.requestAnimationFrame(applyFocus)
      return () => view.cancelAnimationFrame(frame)
    }
    applyFocus()
  }, [opener, deferFocus])
  return <div ref={grip} className="phone-sheet-controls" data-has-back={back ? "true" : undefined}
      onPointerDown={dragRef.current.onPointerDown}
      onPointerMove={dragRef.current.onPointerMove}
      onPointerUp={dragRef.current.onPointerUp}
      onPointerCancel={dragRef.current.onPointerCancel}
      onLostPointerCapture={dragRef.current.onLostPointerCapture}>
      {back && <ActionControl action="window.focus_previous"><button type="button" aria-label="Back" data-sheet-back onClick={back}><Icon name="chevron" />Back</button></ActionControl>}
    </div>
})
export default PhoneSheetControls
