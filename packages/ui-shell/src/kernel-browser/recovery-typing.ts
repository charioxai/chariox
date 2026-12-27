// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { browserKeyInput, browserLetterKey } from "./input.js"
import { mirrorChordKey, mirrorPageShortcut } from "./page-shortcuts.js"
import { registerBrowserKeyboardTarget, subscribePhoneKeyboardActive } from "./phone-keyboard-sink.js"
import { locateNode } from "../kernel/mirror-locator.js"
import type { FocusAction, NodeLocator, PagePoint, Pin, TypingAction } from "../kernel/mirror-typing-hold.js"

/** Where an element sits in its document, so the replacement mirror can find the same element (ids restart per snapshot). */
export const locateElement = (doc: Document, element: Element): NodeLocator | null => locateNode(doc, element)

/** an inert preserved iframe cannot receive keys. Keep the
 * user's keyboard focus in an owned sink until its replacement can take it. */
const recoveryClicks = new WeakMap<Element, (event: MouseEvent, windowPoint?: boolean) => boolean>()
const activeRecoverySinks = new Set<Element>()
const shiftedRecoveryKeys = new Set(['Tab', 'ArrowLeft', 'ArrowRight', 'ArrowUp', 'ArrowDown', 'Home', 'End', 'PageUp', 'PageDown'])

/** window pixels cover the held iframe during reconnect.
 * Route that real click into the same ordered queue as the surrounding keys. */
export function holdRecoveryClick(root: HTMLElement, event: MouseEvent): boolean {
  if (activeRecoverySinks.size === 0) return false
  for (const sink of activeRecoverySinks) {
    if (!root.contains(sink)) continue
    if (sink.closest('.kernel-browser-layer[data-background]')) continue
    if (recoveryClicks.get(sink)?.(event, true)) return true
  }
  return false
}

const RECOVERY_INTERACTIVE = "a,button,input,textarea,select,[role=button],[role=link],[tabindex]"
function deepActiveElement(doc: Document | null | undefined): HTMLElement | null {
  let active = doc?.activeElement as HTMLElement | null | undefined
  for (let depth = 0; active && depth < 64; depth++) {
    let nested = active.shadowRoot?.activeElement as HTMLElement | null | undefined
    if (!nested && active.localName === "iframe") {
      try { nested = (active as HTMLIFrameElement).contentDocument?.activeElement as HTMLElement | null | undefined } catch { nested = null }
    }
    if (!nested || nested === active) break
    active = nested
  }
  return active ?? null
}
function deepHit(doc: Document, x: number, y: number): { element: Element; x: number; y: number } | null {
  let curDoc: Document = doc
  let curX = x, curY = y
  let hit = curDoc.elementFromPoint(curX, curY)
  for (let depth = 0; hit && depth < 64; depth++) {
    const sr = hit.shadowRoot as (ShadowRoot & { elementFromPoint?: (x: number, y: number) => Element | null }) | null | undefined
    if (sr && typeof sr.elementFromPoint === "function") {
      const inner = sr.elementFromPoint(curX, curY)
      if (inner && inner !== hit) { hit = inner; continue }
    }
    if (hit.localName === "iframe") {
      const childFrame = hit as HTMLIFrameElement
      let childDoc: Document | null = null
      try { childDoc = childFrame.contentDocument } catch { childDoc = null }
      const childWin = childDoc?.defaultView
      if (childDoc && childWin && childWin.innerWidth > 0 && childWin.innerHeight > 0) {
        const r = childFrame.getBoundingClientRect()
        const cs = curDoc.defaultView?.getComputedStyle(childFrame)
        const bl = parseFloat(cs?.borderLeftWidth ?? "") || 0
        const bt = parseFloat(cs?.borderTopWidth ?? "") || 0
        const br = parseFloat(cs?.borderRightWidth ?? "") || 0
        const bb = parseFloat(cs?.borderBottomWidth ?? "") || 0
        const pl = parseFloat(cs?.paddingLeft ?? "") || 0
        const pt = parseFloat(cs?.paddingTop ?? "") || 0
        const pr = parseFloat(cs?.paddingRight ?? "") || 0
        const pb = parseFloat(cs?.paddingBottom ?? "") || 0
        const sx = childFrame.offsetWidth > 0 ? r.width / childFrame.offsetWidth : 1
        const sy = childFrame.offsetHeight > 0 ? r.height / childFrame.offsetHeight : 1
        const contentW = r.width - (bl + br + pl + pr) * sx
        const contentH = r.height - (bt + bb + pt + pb) * sy
        if (contentW > 0 && contentH > 0) {
          const nextX = (curX - r.left - (bl + pl) * sx) * childWin.innerWidth / contentW
          const nextY = (curY - r.top - (bt + pt) * sy) * childWin.innerHeight / contentH
          if (nextX >= 0 && nextY >= 0 && nextX < childWin.innerWidth && nextY < childWin.innerHeight) {
            const inner = childDoc.elementFromPoint(nextX, nextY)
            if (inner) { curDoc = childDoc; curX = nextX; curY = nextY; hit = inner; continue }
          }
        }
      }
    }
    break
  }
  return hit ? { element: hit, x: curX, y: curY } : null
}
function aimedRecoveryTarget(hit: Element): Element {
  for (let cur: Element | null = hit, depth = 0; cur && depth < 512; depth++) {
    if (cur.matches?.(RECOVERY_INTERACTIVE)) return cur
    const root = cur.getRootNode?.() as (Node & { host?: Element }) | undefined
    cur = cur.assignedSlot ?? cur.parentElement ?? (root?.nodeType === 11 ? root.host ?? null : null)
  }
  return hit
}

/** A click known only by its place on the page: the element there is looked up in the copy that takes it. */
export const pinPagePoint = (at: PagePoint): Pin => (resolve, replacement) => {
  if (!replacement) return undefined
  const page = replacement.contentDocument, rect = replacement.getBoundingClientRect()
  if (!page || !rect.width || !rect.height) return undefined
  const hit = deepHit(page, at.x * replacement.offsetWidth, at.y * replacement.offsetHeight)
  // An inert or not-yet-laid-out replacement has no hit test. A native point names no old node that could be gone.
  if (!hit) return undefined
  const element = aimedRecoveryTarget(hit.element)
  const locator = locateElement(page, element), id = locator ? resolve(locator) : null
  const box = element.getBoundingClientRect()
  return id ? { kind: "click", node_id: id, x: hit.x - box.left, y: hit.y - box.top } : undefined
}

export type RecoveryCapture = ((replacement?: HTMLIFrameElement) => boolean) & { refocus(): void; focus(): void }
/** Where a button that is still down came down: in the page copy's own pixels, on the screen, and in which window. */
export type PressPlace = { x: number; y: number; screenX: number; screenY: number; view: Window | null }
/** `page` names the page the person sees; `pressedAt` is where a button that is still down came down in the page copy. */
export function captureRecoveryTyping(frame: HTMLIFrameElement, container: HTMLElement, hold: (action: TypingAction | FocusAction, pin?: Pin, at?: PagePoint, page?: string) => void, view: { page?(): string | undefined; pressedAt?(): PressPlace | undefined } = {}): RecoveryCapture {
  const doc = container.ownerDocument, framePage = frame.contentWindow
  let ownsFocus = doc.activeElement === frame
  const previous = deepActiveElement(frame.contentDocument)
  const sink = doc.createElement("textarea")
  sink.setAttribute("aria-label", "Browser recovery typing")
  sink.dataset.browserRecoveryTyping = ""
  sink.tabIndex = -1
  sink.style.cssText = "position:fixed;width:var(--px);height:var(--px);opacity:0;pointer-events:none;left:0;top:0"
  const onKey = (event: KeyboardEvent) => {
    if (event.isComposing || event.key === "Process") return
    let key=event.key
    // The mirror's key vocabulary uses named editing chords, not display modifier bits.
    if(event.ctrlKey||event.metaKey||event.altKey){
      const chord = mirrorPageShortcut(event)
      if (chord) key = mirrorChordKey(chord)
      else if(event.ctrlKey&&!event.metaKey&&!event.altKey&&(key==='Backspace'||key==='Delete'))key='Ctrl+'+key
      else return
    }else if(event.shiftKey&&shiftedRecoveryKeys.has(key))key='Shift+'+key
    const action = key.startsWith('Ctrl+')||key.startsWith('Shift+')?{kind:'key' as const,key}:browserLetterKey(key)??browserKeyInput(key)
    if (!action) return
    event.preventDefault(); hold(action)
  }
  const onBodyKey = (event: KeyboardEvent) => {
    if (ownsFocus && event.target === doc.body && !event.defaultPrevented) {
      sink.focus({ preventScroll: true }); onKey(event)
      // A replacement mirror also listens for body keys. This capture owns this key.
      if (event.defaultPrevented) event.stopImmediatePropagation()
    }
  }
  const onFocus = () => {
    const active = doc.activeElement
    if (active === sink || active === frame) ownsFocus = true
    else if (active && active !== doc.body && !container.contains(active)) ownsFocus = false
  }
  const onInput = (event: Event) => {
    if (event.type !== "compositionend" && (event as InputEvent).isComposing) return
    if (sink.value) hold({kind:"text",text:sink.value})
    sink.value = ""
  }
  // The held page ignores pointers (it is inert), so a click on it lands on the container: keep it as a click on the
  // element it aimed at, ordered with the typing around it, and keep the keyboard here for what is typed next.
  const inFrame = (event: MouseEvent) => {
    if (event.button !== 0 || event.ctrlKey || event.metaKey || event.altKey || event.shiftKey) return null
    const rect = frame.getBoundingClientRect()
    return rect.width > 0 && rect.height > 0
      && event.clientX >= rect.left && event.clientX < rect.right && event.clientY >= rect.top && event.clientY < rect.bottom ? rect : null
  }
  const pagePoint = (event: MouseEvent): PagePoint => {
    const rect = frame.getBoundingClientRect()
    return { x: (event.clientX - rect.left) / rect.width, y: (event.clientY - rect.top) / rect.height }
  }
  const onPress = (event: MouseEvent) => { if (inFrame(event)) { event.preventDefault(); ownsFocus = true; sink.focus({ preventScroll: true }) } }
  const clicks = new WeakSet<Event>()
  const onClick = (event: MouseEvent, windowPoint = false): boolean => {
    if (clicks.has(event)) return true
    if (windowPoint) {
      if (!inFrame(event)) return false
      const point = event
      clicks.add(event); event.preventDefault(); ownsFocus = true; sink.focus({ preventScroll: true })
      // The visible pixels are native, so the frozen document is not a hit-test
      // authority. Resolve this point when the replacement's layout has painted.
      const at = pagePoint(point)
      hold({ kind: "click", node_id: "", x: 0, y: 0 }, pinPagePoint(at), at)
      return true
    }
    const rect = inFrame(event)
    const click = rect && clickAt((event.clientX - rect.left) * frame.offsetWidth / rect.width, (event.clientY - rect.top) * frame.offsetHeight / rect.height)
    if (!click) return false
    clicks.add(event)
    event.preventDefault(); ownsFocus = true; sink.focus({ preventScroll: true })
    hold(...click)
    return true
  }
  /** A click at a place in the held page, on the element that is there now. */
  const clickAt = (x: number, y: number): [FocusAction, Pin, PagePoint] | null => {
    const page = frame.contentDocument, hit = page && deepHit(page, x, y)
    if (!page || !hit) return null
    const box = hit.element.getBoundingClientRect(), locator = locateElement(page, hit.element), offset = { x: hit.x - box.left, y: hit.y - box.top }
    return [{ kind: "click", node_id: "", ...offset }, resolve => { const id = locator ? resolve(locator) : null; return id ? { kind: "click", node_id: id, ...offset } : null }, { x: x / frame.offsetWidth, y: y / frame.offsetHeight }]
  }
  // A button that is down when the view changes comes up on another surface, and the browser then gives no click. The press
  // began on the page held here, so it stays a click on that page. The pointer capture brings the release back here also when
  // the next copy's frame, a document of its own, is under it. A finger's tap is aimed when it ends and needs none of this.
  type Press = { click: [FocusAction, Pin, PagePoint]; page: string | undefined; x: number; y: number }
  /** Makes the click when the button of a press comes up in one of these windows; `mine` is false when another view takes it. */
  const awaitRelease = (press: Press, windows: (Window | null | undefined)[], mine = () => true) => {
    const places = new Set<Window>()
    const stop = () => { for (const place of places) { place.removeEventListener("pointerup", up, true); place.removeEventListener("pointercancel", stop, true); place.removeEventListener("pointerdown", stop, true) }; places.clear() }
    const up = (event: PointerEvent) => {
      if (!event.isTrusted || event.pointerType === "touch" || event.button !== 0) return
      const ends = [...places]
      stop()
      // Moved: a drag, which has no page to end on any more.
      if (!mine() || Math.hypot(event.screenX - press.x, event.screenY - press.y) >= 5) return
      // Where the browser still gives a click of its own, this one is it.
      const swallow = (event: Event) => { event.preventDefault(); event.stopImmediatePropagation() }
      for (const place of ends) place.addEventListener("click", swallow, true)
      setTimeout(() => { for (const place of ends) place.removeEventListener("click", swallow, true) }, 0)
      hold(...press.click, press.page)
    }
    const add = (place: Window | null | undefined) => {
      if (!place?.addEventListener || places.has(place)) return
      places.add(place); place.addEventListener("pointerup", up, true); place.addEventListener("pointercancel", stop, true); place.addEventListener("pointerdown", stop, true)
    }
    windows.forEach(add)
    return { add, stop, get open() { return places.size > 0 } }
  }
  let press: Press | undefined
  const onPointerDown = (event: PointerEvent) => {
    press = undefined
    const rect = event.isPrimary && event.pointerType !== "touch" && (event.target as Node | null)?.contains?.(frame) ? inFrame(event) : null
    const click = rect && clickAt((event.clientX - rect.left) * frame.offsetWidth / rect.width, (event.clientY - rect.top) * frame.offsetHeight / rect.height)
    if (!click) return
    press = { click, page: view.page?.(), x: event.screenX, y: event.screenY }
    try { container.setPointerCapture(event.pointerId) } catch { /* the pointer is gone already */ }
  }
  const onPointerEnd = () => { press = undefined }
  // A button that came down in the live copy, which is held before it comes up: the release goes to the window it came down in
  // for as long as the copy's frame is there, also under the video. A copy that is live again ends its press itself.
  let live: ReturnType<typeof awaitRelease> | undefined
  const watchLive = () => {
    const from = view.pressedAt?.()
    if (!from || live?.open) return
    const click = clickAt(from.x, from.y)
    if (click) live = awaitRelease({ click, page: view.page?.(), x: from.screenX, y: from.screenY }, [doc.defaultView, framePage, from.view], () => !frame.isConnected || frame.inert)
  }
  watchLive()
  const finishPress = (next: HTMLIFrameElement | undefined) => {
    const place = next === frame ? null : next?.contentWindow
    if (press) awaitRelease(press, [doc.defaultView, place])
    else if (live?.open) live.add(place)
    press = undefined
  }
  recoveryClicks.set(sink, onClick)
  activeRecoverySinks.add(sink)
  doc.addEventListener("keydown", onBodyKey, true)
  doc.addEventListener("focusin", onFocus, true)
  sink.addEventListener("keydown", onKey)
  sink.addEventListener("input", onInput)
  // The last input of a composition still belongs to it; what was composed is complete only here.
  sink.addEventListener("compositionend", onInput)
  container.addEventListener("mousedown", onPress as EventListener, true)
  container.addEventListener("click", onClick, true)
  container.addEventListener("pointerdown", onPointerDown, true)
  container.addEventListener("pointerup", onPointerEnd, true)
  container.addEventListener("pointercancel", onPointerEnd, true)
  // A sibling stays focusable when the mirror's container is inert.
  container.parentElement?.append(sink)
  const unsubscribePhoneKeyboard = subscribePhoneKeyboardActive(active => {
    if (active) sink.setAttribute("inputmode", "none")
    else sink.removeAttribute("inputmode")
  })
  const unregisterPhoneTarget = registerBrowserKeyboardTarget(sink, {
    element: sink,
    sendText: value => { if (value) hold({ kind: "text", text: value }) },
    sendKey: key => hold({ kind: "key", key }),
    isConnected: () => sink.isConnected,
    isFocused: () => sink.isConnected && doc.activeElement === sink,
    dictationKey: "dictate",
    dismiss: () => sink.blur(),
  })
  if (ownsFocus) sink.focus({preventScroll:true})
  const off = (replacement?: HTMLIFrameElement) => {
    const restore = doc.activeElement === sink
    finishPress(replacement)
    unregisterPhoneTarget()
    unsubscribePhoneKeyboard()
    doc.removeEventListener("keydown", onBodyKey, true)
    doc.removeEventListener("focusin", onFocus, true)
    container.removeEventListener("mousedown", onPress as EventListener, true)
    container.removeEventListener("click", onClick, true)
    container.removeEventListener("pointerdown", onPointerDown, true)
    container.removeEventListener("pointerup", onPointerEnd, true)
    container.removeEventListener("pointercancel", onPointerEnd, true)
    recoveryClicks.delete(sink)
    activeRecoverySinks.delete(sink)
    sink.remove()
    // Never steal focus back from a person who moved to the URL bar/composer.
    if (restore && replacement) {
      replacement.contentWindow?.focus()
      if (replacement === frame && previous?.isConnected) {
        previous.ownerDocument?.defaultView?.focus?.()
        previous.focus?.({ preventScroll: true })
      }
    }
    return restore
  }
  // The held page may have taken the person's focus after the capture began (a click into a field before it went inert):
  // an inert frame loses it, so the keyboard comes back here.
  return Object.assign(off, { focus() {
    ownsFocus = true; sink.focus({ preventScroll: true })
  }, refocus() {
    watchLive()
    const active = doc.activeElement
    if (active === frame) ownsFocus = true
    else if (active && active !== sink && active !== doc.body && !container.contains(active)) ownsFocus = false
    if (ownsFocus && (active === doc.body || active === frame || !!active && container.contains(active))) sink.focus({ preventScroll: true })
  } })
}
