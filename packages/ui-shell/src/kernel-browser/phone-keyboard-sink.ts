// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Lightweight dependency-free registry bridging Kernel Browser input surfaces
// (both Video/Canvas hidden textarea sinks and Mirror2 DOM iframe inputs) to the
// lazy-loaded in-app phone keyboard without pulling keyboard code into desktop or
// initial bundles.

export interface BrowserKeyboardContext {
  readonly value: string
  readonly caret: number
  readonly selectionEnd: number
  readonly smartTextDisabled: boolean
  readonly mode: "alpha" | "numeric"
  readonly enterLabel: string
  readonly autocapitalizeOff: boolean
}

export interface BrowserKeyboardTarget {
  readonly element: HTMLElement
  readonly sendText: (text: string) => void
  readonly sendKey: (key: string) => void
  /** Present when this target owns its own dictation control (e.g. a Terminal) instead of falling back to "@". */
  readonly dictate?: () => void
  /** Present only when the browser surface knows the real field type (Mirror2 DOM). Never exposed for password/email/url. */
  readonly readContext?: () => BrowserKeyboardContext | null
  readonly isConnected?: () => boolean
  readonly dismiss?: () => void
}

type ActiveListener = (active: boolean) => void
type FocusListener = (target: BrowserKeyboardTarget | null) => void
type TapListener = (target: BrowserKeyboardTarget | null) => void
type HardwareKeyListener = (key: string) => void

const registeredTargets = new WeakMap<HTMLElement, BrowserKeyboardTarget>()
const activeListeners = new Set<ActiveListener>()
const visibleListeners = new Set<ActiveListener>()
const dictateListeners = new Set<() => void>()
const focusListeners = new Set<FocusListener>()
const tapListeners = new Set<TapListener>()
const hardwareKeyListeners = new Set<HardwareKeyListener>()

let phoneKeyboardActive = false
let phoneKeyboardVisible = false
let phoneKeyboardDictateActive = false
let currentMirrorTarget: BrowserKeyboardTarget | null = null

export function setPhoneKeyboardActive(active: boolean): void {
  if (phoneKeyboardActive === active) return
  phoneKeyboardActive = active
  if (!active) {
    currentMirrorTarget = null
    setPhoneKeyboardVisible(false)
    setPhoneKeyboardDictateActive(false)
  }
  for (const listener of [...activeListeners]) listener(active)
}

export function isPhoneKeyboardActive(): boolean {
  return phoneKeyboardActive
}

export function subscribePhoneKeyboardActive(listener: ActiveListener): () => void {
  activeListeners.add(listener)
  listener(phoneKeyboardActive)
  return () => {
    activeListeners.delete(listener)
  }
}

export function setPhoneKeyboardVisible(visible: boolean): void {
  if (phoneKeyboardVisible === visible) return
  phoneKeyboardVisible = visible
  for (const listener of [...visibleListeners]) listener(visible)
}

export function isPhoneKeyboardVisible(): boolean {
  return phoneKeyboardVisible
}

export function subscribePhoneKeyboardVisible(listener: ActiveListener): () => void {
  visibleListeners.add(listener)
  listener(phoneKeyboardVisible)
  return () => {
    visibleListeners.delete(listener)
  }
}

export function setPhoneKeyboardDictateActive(active: boolean): void {
  if (phoneKeyboardDictateActive === active) return
  phoneKeyboardDictateActive = active
  for (const listener of [...dictateListeners]) listener()
}

export function isPhoneKeyboardDictateActive(): boolean {
  return phoneKeyboardDictateActive
}

export function subscribePhoneKeyboardDictateActive(listener: () => void): () => void {
  dictateListeners.add(listener)
  return () => {
    dictateListeners.delete(listener)
  }
}

export function registerBrowserKeyboardTarget(element: HTMLElement, target: BrowserKeyboardTarget): () => void {
  registeredTargets.set(element, target)
  return () => {
    if (registeredTargets.get(element) === target) registeredTargets.delete(element)
    if (currentMirrorTarget === target) notifyBrowserKeyboardFocus(null)
  }
}

export function getBrowserKeyboardTarget(node: EventTarget | null): BrowserKeyboardTarget | null {
  if (!node || typeof (node as Element).tagName !== "string") return null
  return registeredTargets.get(node as HTMLElement) ?? null
}

/** Called by Mirror2 iframes when an editable control inside the mirrored document focuses or blurs. */
export function notifyBrowserKeyboardFocus(target: BrowserKeyboardTarget | null): void {
  currentMirrorTarget = target
  for (const listener of [...focusListeners]) listener(target)
}

export function getCurrentMirrorKeyboardTarget(): BrowserKeyboardTarget | null {
  if (currentMirrorTarget && currentMirrorTarget.isConnected?.() === false) {
    currentMirrorTarget = null
  }
  return currentMirrorTarget
}

export function subscribeBrowserKeyboardFocus(listener: FocusListener): () => void {
  focusListeners.add(listener)
  return () => {
    focusListeners.delete(listener)
  }
}

/** Called on touch/pointer tap inside a Browser canvas or Mirror2 editable control to clear hardware-hide and reopen if already focused. */
export function notifyBrowserKeyboardTap(target: BrowserKeyboardTarget | null): void {
  for (const listener of [...tapListeners]) listener(target)
}

export function subscribeBrowserKeyboardTap(listener: TapListener): () => void {
  tapListeners.add(listener)
  return () => {
    tapListeners.delete(listener)
  }
}

/** Called when a physical hardware keydown arrives inside a Mirror2 iframe so the touch keyboard auto-hides. */
export function notifyBrowserHardwareKey(key: string): void {
  for (const listener of [...hardwareKeyListeners]) listener(key)
}

export function subscribeBrowserHardwareKey(listener: HardwareKeyListener): () => void {
  hardwareKeyListeners.add(listener)
  return () => {
    hardwareKeyListeners.delete(listener)
  }
}
