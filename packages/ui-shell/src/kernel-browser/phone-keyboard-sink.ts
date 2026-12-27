// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Lightweight dependency-free registry bridging Kernel Browser input surfaces
// (both Video/Canvas hidden textarea sinks and Mirror2 DOM iframe inputs) to the
// lazy-loaded in-app phone keyboard without pulling keyboard code into desktop or
// initial bundles.

export type BrowserDictationKey = "dictate" | "at"

export interface BrowserDictationTextContext {
  readonly value: string
  readonly caret: number
  readonly selectionEnd: number
}

export interface BrowserKeyboardContext {
  readonly value: string
  readonly caret: number
  readonly selectionEnd: number
  readonly smartTextDisabled: boolean
  readonly mode: "alpha" | "numeric"
  readonly enterLabel: string
  readonly autocapitalizeOff: boolean
  /** What the phone keyboard's dictation key slot offers for this browser field. Defaults to "dictate". */
  readonly dictationKey?: BrowserDictationKey
  /** Text around the caret for dictation spacing, independent of smartTextDisabled; null/omitted for password or protected fields. */
  readonly dictationText?: BrowserDictationTextContext | null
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
  /** True while this exact browser target still holds focus (prevents dictated words landing in a different field). */
  readonly isFocused?: () => boolean
  /** Fallback dictation key mode when readContext is unavailable (e.g. Browser canvas uses "dictate"). */
  readonly dictationKey?: BrowserDictationKey
  readonly dismiss?: () => void
}

export type PhoneFieldDictationRequest =
  | { readonly kind: "field"; readonly field: HTMLInputElement | HTMLTextAreaElement }
  | { readonly kind: "browser"; readonly target: BrowserKeyboardTarget }

type ActiveListener = (active: boolean) => void
type FocusListener = (target: BrowserKeyboardTarget | null) => void
type TapListener = (target: BrowserKeyboardTarget | null) => void
type HardwareKeyListener = (key: string) => void
type DictationRequestListener = (request: PhoneFieldDictationRequest) => boolean | void

const registeredTargets = new WeakMap<HTMLElement, BrowserKeyboardTarget>()
const activeListeners = new Set<ActiveListener>()
const visibleListeners = new Set<ActiveListener>()
const dictateListeners = new Set<() => void>()
const focusListeners = new Set<FocusListener>()
const contextChangeListeners = new Set<(target: BrowserKeyboardTarget) => void>()
const tapListeners = new Set<TapListener>()
const hardwareKeyListeners = new Set<HardwareKeyListener>()
const dictationRequestListeners = new Set<DictationRequestListener>()

let phoneKeyboardActive = false
let phoneKeyboardVisible = false
let phoneKeyboardDictateActive = false
let phoneFieldDictating = false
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

/** Called when an already-focused Mirror2 field changes its dictationKey or mode without re-opening or resetting the keyboard. */
export function notifyBrowserKeyboardContextChange(target: BrowserKeyboardTarget): void {
  for (const listener of [...contextChangeListeners]) listener(target)
}

export function subscribeBrowserKeyboardContextChange(listener: (target: BrowserKeyboardTarget) => void): () => void {
  contextChangeListeners.add(listener)
  return () => {
    contextChangeListeners.delete(listener)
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

/** Requests shared phone field dictation for the currently focused Chariox or Browser field. Returns true only when a listener accepted the request. */
export function requestPhoneFieldDictation(request: PhoneFieldDictationRequest): boolean {
  if (dictationRequestListeners.size === 0) return false
  let accepted = false
  for (const listener of [...dictationRequestListeners]) {
    if (listener(request) === true) accepted = true
  }
  return accepted
}

export function setPhoneFieldDictating(active: boolean): void {
  phoneFieldDictating = active
}

export function isPhoneFieldDictating(): boolean {
  return phoneFieldDictating
}

export function subscribePhoneFieldDictation(listener: DictationRequestListener): () => void {
  dictationRequestListeners.add(listener)
  return () => {
    dictationRequestListeners.delete(listener)
  }
}
