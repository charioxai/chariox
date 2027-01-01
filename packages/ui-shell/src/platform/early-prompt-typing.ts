// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Captures early typing between first paint and PromptBar mount using a single off-screen textarea
// so the browser natively handles dead keys, IME composition, accents, paste, Backspace and caret.
// Text lives only in this page's memory (never stored or logged) and is dropped on lock, sign-in,
// sign-out, or a different signed-in person.
import { pageRuntimeState } from "@chariox/kernel-transport/page-runtime-state"
import { phoneMediaQuery, shouldFocusPromptForKey, type FocusedElementFacts } from "@chariox/terminal-os-model"
import { terminalViewCacheInvalidatedEvent } from "../terminal/terminal-view-cache-store.js"

export interface EarlyPromptTypingOptions {
  readonly expectedPrincipal: string | null
  readonly expectedRecipient?: string | null
  readonly locked?: boolean
}

export interface EarlyPromptHandoff {
  readonly text: string
  readonly selectionStart: number
  readonly selectionEnd: number
  readonly hadFocus: boolean
  readonly enterPressed: boolean
  readonly enterText: string | null
  readonly expectedRecipient: string | null
  readonly expectedPrincipal: string
}

interface PendingClaim {
  readonly principal: string
  readonly onReady: (handoff: EarlyPromptHandoff | null) => void
}

interface EarlyTypingController {
  expectedPrincipal: string
  expectedRecipient: string | null
  sink: HTMLTextAreaElement | null
  composing: boolean
  enterPressed: boolean
  enterText: string | null
  pendingClaim: PendingClaim | null
  dispose: () => void
}

const controllers = pageRuntimeState("early-prompt-typing", () => new WeakMap<Document, EarlyTypingController>())

const lockOrSecretSelector = [
  '[data-shell-locked="true"]',
  "[data-device-lock-screen]",
  ".device-lock-screen",
  ".device-lock-wait",
  'input[type="password"]',
  'input[autocomplete="current-password"]',
  'input[autocomplete="new-password"]',
  'input[autocomplete="one-time-code"]',
  "[data-signin-password]",
  "[data-vault-panel]",
  "[data-passkey-popup-root]",
  "[data-credential-field]",
].join(",")

const modalSelector = 'dialog[open], [aria-modal="true"]'

const protectedFocusSelector = [
  "[data-room-browser]",
  "[data-room-browser-pages]",
  ".kernel-browser-window",
  "[data-room-bound-page]",
  "[data-room-terminal]",
  "[data-room-terminal-screen]",
  ".terminal-screen",
  ".xterm",
  "[data-notes-overlay]",
  ".notes-overlay",
  "[data-note-editor]",
  "[data-screenshot-overlay]",
  ".screenshot-capture-overlay",
  "dialog[open]",
  "[role=dialog]",
  "[role=alertdialog]",
  "[role=menu]",
  "[role=listbox]",
  "[role=grid]",
  "[role=slider]",
  "[role=separator]",
  "[role=spinbutton]",
  "[data-vault-panel]",
  "[data-passkey-popup-root]",
  "[data-credential-field]",
  "[data-device-lock-screen]",
  ".device-lock-screen",
].join(",")

function isElementVisible(doc: Document, el: Element): boolean {
  if (el.hasAttribute("hidden") || el.closest("[hidden]")) return false
  const view = doc.defaultView
  if (!view || typeof view.getComputedStyle !== "function") return true
  try {
    const style = view.getComputedStyle(el)
    return style.display !== "none" && style.visibility !== "hidden"
  } catch {
    return true
  }
}

function hasVisibleMatch(doc: Document, selector: string): boolean {
  const nodes = doc.querySelectorAll(selector)
  for (let i = 0; i < nodes.length; i++) {
    if (isElementVisible(doc, nodes[i]!)) return true
  }
  return false
}

function isSecretOrLockedPage(doc: Document): boolean {
  if (doc.documentElement?.dataset?.shellLocked === "true") return true
  return hasVisibleMatch(doc, lockOrSecretSelector)
}

function isPhoneViewport(doc: Document): boolean {
  return Boolean(doc.defaultView?.matchMedia?.(phoneMediaQuery)?.matches)
}

function activeFactsOf(active: HTMLElement | null): FocusedElementFacts {
  return {
    tagName: active?.tagName,
    inputType: active?.getAttribute("type") ?? undefined,
    isContentEditable: active?.isContentEditable,
    inTextRole: Boolean(active?.closest("[role=textbox], [role=searchbox], [role=combobox], [role=spinbutton], [contenteditable]:not([contenteditable='false'])")),
    role: active?.getAttribute("role") ?? undefined,
    hasHref: active?.hasAttribute("href") ?? false,
    inProtectedSurface: Boolean(
      active?.closest(protectedFocusSelector)
      || active?.matches?.('canvas[aria-label="Screenshot editing canvas"]'),
    ),
  }
}

function buildHandoff(doc: Document, controller: EarlyTypingController): EarlyPromptHandoff | null {
  const sink = controller.sink
  const text = sink?.value ?? ""
  const hadFocus = Boolean(sink && doc.activeElement === sink)
  if (text.length === 0 && controller.enterText === null && !hadFocus) return null
  const selectionStart = sink?.selectionStart ?? text.length
  const selectionEnd = sink?.selectionEnd ?? selectionStart
  return {
    text,
    selectionStart,
    selectionEnd,
    hadFocus,
    enterPressed: controller.enterPressed,
    enterText: controller.enterText,
    expectedRecipient: controller.expectedRecipient,
    expectedPrincipal: controller.expectedPrincipal,
  }
}

function createSink(doc: Document, controller: EarlyTypingController, onCompositionEnd: () => void): HTMLTextAreaElement | null {
  if (controller.sink?.isConnected) return controller.sink
  if (!doc.body) return null
  const sink = doc.createElement("textarea")
  sink.setAttribute("data-early-prompt-sink", "true")
  sink.setAttribute("data-chariox-observation-protected", "true")
  sink.setAttribute("aria-hidden", "true")
  sink.tabIndex = -1
  sink.autocomplete = "off"
  sink.spellcheck = false
  sink.style.cssText = "position:fixed;top:-9999px;left:-9999px;width:1px;height:1px;opacity:0;pointer-events:none;resize:none;border:0;padding:0;margin:0;"
  sink.addEventListener("compositionstart", () => { controller.composing = true })
  sink.addEventListener("compositionend", () => {
    controller.composing = false
    onCompositionEnd()
  })
  doc.body.append(sink)
  controller.sink = sink
  return sink
}

export function discardEarlyPromptTyping(doc: Document | null | undefined): void {
  if (!doc) return
  const existing = controllers.get(doc)
  if (!existing) return
  controllers.delete(doc)
  const pending = existing.pendingClaim
  existing.pendingClaim = null
  existing.dispose()
  pending?.onReady(null)
}

export function startEarlyPromptTyping(doc: Document | null | undefined, options: EarlyPromptTypingOptions): void {
  if (!doc) return
  if (options.locked || !options.expectedPrincipal || isSecretOrLockedPage(doc) || isPhoneViewport(doc)) {
    discardEarlyPromptTyping(doc)
    return
  }
  const existing = controllers.get(doc)
  if (existing) {
    if (existing.expectedPrincipal !== options.expectedPrincipal) {
      discardEarlyPromptTyping(doc)
      return
    }
    // Early bootstrap (start.ts) arms typing before startTerminalOs reads pre-reload saved shell/focus state;
    // fill in that remembered recipient even if Enter was already pressed in the gap, without overwriting a first-paint recipient.
    if (!existing.expectedRecipient && options.expectedRecipient) {
      existing.expectedRecipient = options.expectedRecipient
    }
    return
  }

  const view = doc.defaultView
  const controller: EarlyTypingController = {
    expectedPrincipal: options.expectedPrincipal,
    expectedRecipient: options.expectedRecipient ?? null,
    sink: null,
    composing: false,
    enterPressed: false,
    enterText: null,
    pendingClaim: null,
    dispose: () => {},
  }

  const finishPendingClaim = () => {
    const claim = controller.pendingClaim
    if (!claim) return
    controller.pendingClaim = null
    if (controllers.get(doc) !== controller) {
      claim.onReady(null)
      return
    }
    if (controller.expectedPrincipal !== claim.principal || isSecretOrLockedPage(doc) || isPhoneViewport(doc)) {
      discardEarlyPromptTyping(doc)
      claim.onReady(null)
      return
    }
    const handoff = buildHandoff(doc, controller)
    controllers.delete(doc)
    controller.dispose()
    claim.onReady(handoff)
  }

  const onKeyDown = (event: KeyboardEvent) => {
    if (controllers.get(doc) !== controller) return
    if (isSecretOrLockedPage(doc) || isPhoneViewport(doc)) {
      discardEarlyPromptTyping(doc)
      return
    }
    const active = doc.activeElement as HTMLElement | null
    if (controller.sink && active === controller.sink) {
      if (event.key === "Enter" && !event.shiftKey && !event.altKey && !event.ctrlKey && !event.metaKey && !event.isComposing && !controller.composing) {
        event.preventDefault()
        const trimmed = controller.sink.value.trim()
        if (trimmed.length > 0) {
          controller.enterPressed = true
          controller.enterText = controller.enterText !== null
            ? `${controller.enterText}\n${controller.sink.value}`
            : controller.sink.value
          controller.sink.value = ""
        }
        return
      }
      if (event.key === "Escape" || event.key === "Tab") {
        controller.sink.blur()
      }
      return
    }

    const modalOpen = hasVisibleMatch(doc, modalSelector)
    if (!shouldFocusPromptForKey(event, activeFactsOf(active), { modalOpen, hiddenEmpty: true })) return
    const sink = createSink(doc, controller, finishPendingClaim)
    if (!sink) return
    // Focus synchronously before the browser's default text/composition/paste action runs so the browser itself writes into the field.
    sink.focus({ preventScroll: true })
  }

  const onInvalidate = () => { discardEarlyPromptTyping(doc) }
  const onStorage = (event: StorageEvent) => {
    if (event.key === "chariox.browser-cache-principal-v1" || event.key === "chariox.terminal-view-cache-epoch") {
      discardEarlyPromptTyping(doc)
    }
  }

  controller.dispose = () => {
    doc.removeEventListener("keydown", onKeyDown)
    view?.removeEventListener(terminalViewCacheInvalidatedEvent, onInvalidate)
    view?.removeEventListener("storage", onStorage)
    if (controller.sink) {
      controller.sink.value = ""
      controller.sink.remove()
      controller.sink = null
    }
    controller.enterText = null
    controller.enterPressed = false
    controller.composing = false
  }

  doc.addEventListener("keydown", onKeyDown)
  view?.addEventListener(terminalViewCacheInvalidatedEvent, onInvalidate)
  view?.addEventListener("storage", onStorage)
  controllers.set(doc, controller)
}

export function claimEarlyPromptTyping(
  doc: Document | null | undefined,
  principal: string,
  onReady: (handoff: EarlyPromptHandoff | null) => void,
): () => void {
  if (!doc) {
    onReady(null)
    return () => {}
  }
  const controller = controllers.get(doc)
  if (!controller) {
    onReady(null)
    return () => {}
  }
  if (controller.expectedPrincipal !== principal || isSecretOrLockedPage(doc) || isPhoneViewport(doc)) {
    discardEarlyPromptTyping(doc)
    onReady(null)
    return () => {}
  }
  if (controller.composing) {
    const pending: PendingClaim = { principal, onReady }
    controller.pendingClaim = pending
    return () => {
      if (controller.pendingClaim === pending) controller.pendingClaim = null
    }
  }
  const handoff = buildHandoff(doc, controller)
  controllers.delete(doc)
  controller.dispose()
  onReady(handoff)
  return () => {}
}
