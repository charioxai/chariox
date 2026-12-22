// SPDX-License-Identifier: AGPL-3.0-only
import { browserKeyInput } from "./input.js"
import { registerBrowserKeyboardTarget, subscribePhoneKeyboardActive } from "./phone-keyboard-sink.js"
import { locateNode } from "../kernel/mirror-locator.js"
import type { FocusAction, NodeLocator, Pin, TypingAction } from "../kernel/mirror-typing-hold.js"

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

const INTERACTIVE_SELECTOR = 'a,button,input,textarea,select,[role=button],[role=link],[tabindex]'
const MAX_DOM_DEPTH = 64

function deepActiveElement(doc: Document | null | undefined): HTMLElement | null {
  let active = doc?.activeElement as Element | null | undefined
  for (let depth = 0; active && depth < MAX_DOM_DEPTH; depth++) {
    const innerShadow = active.shadowRoot?.activeElement
    if (innerShadow && innerShadow !== active) { active = innerShadow; continue }
    if (active.localName === 'iframe') {
      let innerDoc: Document | null = null
      try { innerDoc = (active as HTMLIFrameElement).contentDocument } catch { innerDoc = null }
      const inner = innerDoc?.activeElement
      if (inner && inner !== active) { active = inner; continue }
    }
    break
  }
  return (active as HTMLElement | null) ?? null
}

function deepElementFromPoint(doc: Document, pointX: number, pointY: number): { element: Element; x: number; y: number } | null {
  let curDoc: Document = doc, x = pointX, y = pointY
  let hit = curDoc.elementFromPoint(x, y)
  if (!hit) return null
  for (let depth = 0; hit && depth < MAX_DOM_DEPTH; depth++) {
    const shadow = hit.shadowRoot as (ShadowRoot & { elementFromPoint?: (x: number, y: number) => Element | null }) | null | undefined
    if (shadow && typeof shadow.elementFromPoint === 'function') {
      const inner = shadow.elementFromPoint(x, y)
      if (inner && inner !== hit) { hit = inner; continue }
    }
    if (hit.localName === 'iframe') {
      let nested: Document | null = null
      try { nested = (hit as HTMLIFrameElement).contentDocument } catch { nested = null }
      if (nested && typeof nested.elementFromPoint === 'function') {
        const iframe = hit as HTMLIFrameElement
        const box = iframe.getBoundingClientRect()
        const scaleX = iframe.offsetWidth && box.width ? box.width / iframe.offsetWidth : 1
        const scaleY = iframe.offsetHeight && box.height ? box.height / iframe.offsetHeight : 1
        const style = iframe.ownerDocument?.defaultView?.getComputedStyle?.(iframe)
        const insetX = (iframe.clientLeft || 0) + (parseFloat(style?.paddingLeft ?? '') || 0)
        const insetY = (iframe.clientTop || 0) + (parseFloat(style?.paddingTop ?? '') || 0)
        const nx = (x - box.left) / scaleX - insetX
        const ny = (y - box.top) / scaleY - insetY
        const inner = nested.elementFromPoint(nx, ny)
        if (!inner) break
        curDoc = nested; x = nx; y = ny; hit = inner
        continue
      }
    }
    break
  }
  return hit ? { element: hit, x, y } : null
}

function closestComposedInteractive(element: Element): Element | null {
  if (typeof element.matches !== 'function') return element.closest?.(INTERACTIVE_SELECTOR) ?? null
  for (let cur: Element | null = element, depth = 0; cur && depth < 512; depth++) {
    if (cur.matches(INTERACTIVE_SELECTOR)) return cur
    cur = cur.assignedSlot ?? cur.parentElement ?? (typeof cur.getRootNode === 'function' ? ((cur.getRootNode() as ShadowRoot | null)?.host ?? null) : null)
  }
  return null
}

export type RecoveryCapture = ((replacement?: HTMLIFrameElement) => boolean) & { refocus(): void; focus(): void }
export function captureRecoveryTyping(frame: HTMLIFrameElement, container: HTMLElement, hold: (action: TypingAction | FocusAction, pin?: Pin) => void): RecoveryCapture {
  const doc = container.ownerDocument
  let ownsFocus = doc.activeElement === frame
  const previous = deepActiveElement(frame.contentDocument)
  const sink = doc.createElement("textarea")
  sink.setAttribute("aria-label", "Browser recovery typing")
  sink.dataset.browserRecoveryTyping = ""
  sink.tabIndex = -1
  sink.style.cssText = "position:fixed;width:1px;height:1px;opacity:0;pointer-events:none;left:0;top:0"
  const onKey = (event: KeyboardEvent) => {
    if (event.isComposing || event.key === "Process") return
    let key=event.key
    // The mirror's key vocabulary uses named editing chords, not display modifier bits.
    if(event.ctrlKey||event.metaKey||event.altKey){
      if(!event.altKey&&/^[zZ]$/.test(key))key=event.shiftKey?'Ctrl+Shift+Z':'Ctrl+Z'
      else if(event.ctrlKey&&!event.metaKey&&!event.altKey&&!event.shiftKey&&/^[yY]$/.test(key))key='Ctrl+Shift+Z'
      else if(event.ctrlKey&&!event.metaKey&&!event.altKey&&(key==='Backspace'||key==='Delete'))key='Ctrl+'+key
      else return
    }else if(event.shiftKey&&shiftedRecoveryKeys.has(key))key='Shift+'+key
    const action = key.startsWith('Ctrl+')||key.startsWith('Shift+')?{kind:'key' as const,key}:browserKeyInput(key)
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
    if ((event as InputEvent).isComposing) return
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
  const onPress = (event: MouseEvent) => { if (inFrame(event)) { event.preventDefault(); ownsFocus = true; sink.focus({ preventScroll: true }) } }
  const clicks = new WeakSet<Event>()
  const onClick = (event: MouseEvent, windowPoint = false): boolean => {
    if (clicks.has(event)) return true
    if (windowPoint) {
      if (!inFrame(event)) return false
      const point = { x: event.clientX, y: event.clientY }
      clicks.add(event); event.preventDefault(); ownsFocus = true; sink.focus({ preventScroll: true })
      // The visible pixels are native, so the frozen document is not a hit-test
      // authority. Resolve this point when the replacement's layout has painted.
      hold({ kind: "click", node_id: "", x: 0, y: 0 }, (resolve, replacement) => {
        if (!replacement) return undefined
        const page = replacement.contentDocument, rect = replacement.getBoundingClientRect()
        if (!page || !rect.width || !rect.height) return undefined
        const x = (point.x - rect.left) * replacement.offsetWidth / rect.width, y = (point.y - rect.top) * replacement.offsetHeight / rect.height
        const hit = deepElementFromPoint(page, x, y)
        // An inert or not-yet-laid-out replacement has no hit test. A native point names no old node that could be gone.
        if (!hit) return undefined
        const element = closestComposedInteractive(hit.element) ?? hit.element
        const locator = locateElement(page, element), id = locator ? resolve(locator) : null
        const box = element.getBoundingClientRect()
        return id ? { kind: "click", node_id: id, x: hit.x - box.left, y: hit.y - box.top } : undefined
      })
      return true
    }
    const rect = inFrame(event), page = frame.contentDocument
    if (!rect || !page) return false
    const x = (event.clientX - rect.left) * frame.offsetWidth / rect.width, y = (event.clientY - rect.top) * frame.offsetHeight / rect.height
    const hit = deepElementFromPoint(page, x, y)
    if (!hit) return false
    const element = hit.element
    clicks.add(event)
    event.preventDefault(); ownsFocus = true; sink.focus({ preventScroll: true })
    const box = element.getBoundingClientRect(), locator = locateElement(page, element), offset = { x: hit.x - box.left, y: hit.y - box.top }
    hold({ kind: "click", node_id: "", ...offset }, resolve => { const id = locator ? resolve(locator) : null; return id ? { kind: "click", node_id: id, ...offset } : null })
    return true
  }
  recoveryClicks.set(sink, onClick)
  activeRecoverySinks.add(sink)
  doc.addEventListener("keydown", onBodyKey, true)
  doc.addEventListener("focusin", onFocus, true)
  sink.addEventListener("keydown", onKey)
  sink.addEventListener("input", onInput)
  container.addEventListener("mousedown", onPress as EventListener, true)
  container.addEventListener("click", onClick, true)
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
    dismiss: () => sink.blur(),
  })
  if (ownsFocus) sink.focus({preventScroll:true})
  const off = (replacement?: HTMLIFrameElement) => {
    const restore = doc.activeElement === sink
    unregisterPhoneTarget()
    unsubscribePhoneKeyboard()
    doc.removeEventListener("keydown", onBodyKey, true)
    doc.removeEventListener("focusin", onFocus, true)
    container.removeEventListener("mousedown", onPress as EventListener, true)
    container.removeEventListener("click", onClick, true)
    recoveryClicks.delete(sink)
    activeRecoverySinks.delete(sink)
    sink.remove()
    // Never steal focus back from a person who moved to the URL bar/composer.
    if (restore && replacement) {
      replacement.contentWindow?.focus()
      if (replacement === frame) previous?.focus?.({preventScroll:true})
    }
    return restore
  }
  // The held page may have taken the person's focus after the capture began (a click into a field before it went inert):
  // an inert frame loses it, so the keyboard comes back here.
  return Object.assign(off, { focus() {
    ownsFocus = true; sink.focus({ preventScroll: true })
  }, refocus() {
    const active = doc.activeElement
    if (active === frame) ownsFocus = true
    else if (active && active !== sink && active !== doc.body && !container.contains(active)) ownsFocus = false
    if (ownsFocus && (active === doc.body || active === frame || !!active && container.contains(active))) sink.focus({ preventScroll: true })
  } })
}
