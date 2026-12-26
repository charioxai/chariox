// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Row 2277: when a modal screen (CallScreen, QuickSettings, or any dialog) opens over the open phone
// keyboard and closes, usePhonePrompt (single writer via native focusin/focusout) keeps the prompt bar
// and floating Assistant window above the open keyboard with data-phone-typing="true" and keyboard inset intact.
import "./test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act, useLayoutEffect, useRef, useState } from "react"
import { createRoot } from "react-dom/client"
import { createDataStore, type ClientStorage } from "@chariox/terminal-domain"
import { DataProvider } from "./data/data-context.js"
import PhoneKeyboardHost from "./phone-keyboard/keyboard-view.js"
import { followPromptBar } from "./phone-prompt-space.js"
import { QuickSettings } from "./phone-quick-settings.js"
import { CallScreen } from "./programs/phone/call-layer.js"
import { usePhonePrompt } from "./use-phone-prompt.js"

function setCompactViewport(compact: boolean): () => void {
  const prevMatchMedia = window.matchMedia
  window.matchMedia = ((query: string) => ({
    matches: compact && query.includes("700"),
    media: query,
    onchange: null,
    addListener() {},
    removeListener() {},
    addEventListener() {},
    removeEventListener() {},
    dispatchEvent() { return false },
  })) as typeof window.matchMedia
  return () => { window.matchMedia = prevMatchMedia }
}

/**
 * Installs HTMLDialogElement.prototype.showModal / close matching Chromium's HTML spec focus
 * behavior: showModal() remembers document.activeElement and moves focus into the modal;
 * close() while connected synchronously restores focus to that previously focused element.
 */
function installSpecDialogFocus(): () => void {
  const prevShowModal = window.HTMLDialogElement.prototype.showModal
  const prevClose = window.HTMLDialogElement.prototype.close
  const saved = new WeakMap<HTMLDialogElement, HTMLElement | null>()

  window.HTMLDialogElement.prototype.showModal = function () {
    const active = this.ownerDocument.activeElement
    saved.set(this, active instanceof window.HTMLElement ? active : null)
    this.setAttribute("open", "")
    const focusable = this.querySelector<HTMLElement>("button:not(:disabled), input:not(:disabled), [tabindex]")
    if (focusable) focusable.focus()
    else {
      if (!this.hasAttribute("tabindex")) this.setAttribute("tabindex", "-1")
      this.focus()
    }
  }

  window.HTMLDialogElement.prototype.close = function () {
    const wasOpen = this.hasAttribute("open")
    const wasConnected = this.isConnected
    this.removeAttribute("open")
    const prev = saved.get(this)
    saved.delete(this)
    if (wasOpen && wasConnected && prev?.isConnected) {
      prev.focus({ preventScroll: true })
    }
  }

  return () => {
    window.HTMLDialogElement.prototype.showModal = prevShowModal
    window.HTMLDialogElement.prototype.close = prevClose
  }
}

const memoryStorage: ClientStorage = {
  read: () => undefined,
  write: () => ({ saved: true }),
}

function CommitCloseDialog() {
  const ref = useRef<HTMLDialogElement>(null)
  useLayoutEffect(() => {
    const dialog = ref.current!
    dialog.showModal()
    return () => { dialog.close() }
  }, [])
  return (
    <dialog ref={ref} aria-label="Commit-phase overlay">
      <button type="button">Action</button>
    </dialog>
  )
}

test("row 2277: CallScreen opening and closing over the open phone keyboard keeps prompt bar and floating window above the keyboard", async t => {
  const restoreMedia = setCompactViewport(true)
  const restoreDialog = installSpecDialogFocus()
  const host = document.createElement("div")
  document.body.append(host)
  const root = createRoot(host)
  t.after(async () => {
    await act(async () => root.unmount())
    host.remove()
    restoreDialog()
    restoreMedia()
  })

  let setCallOpen: (open: boolean) => void = () => {}

  function Harness() {
    const phone = usePhonePrompt(memoryStorage, "local")
    const [callOpen, setOpen] = useState(false)
    const floatingRef = useRef<HTMLDivElement>(null)
    setCallOpen = setOpen
    useLayoutEffect(() => followPromptBar(floatingRef.current), [])
    return (
      <div className="terminal-os">
        <div className="phone-home-edge" />
        <div className="shell variant-a">
          <main className="desktop" />
          <aside className="dock" />
          <div ref={floatingRef} className="phone-floating" data-mode="mini" data-dock="bottom" />
          <div ref={phone.bar} className="prompt-bar" data-phone-typing={String(phone.typing)}>
            <textarea data-prompt-input />
          </div>
          <PhoneKeyboardHost enabled initialLang="en" />
          {callOpen ? (
            <CallScreen className="incoming-call-screen" role="dialog" aria-modal="true" aria-label="Test line" data-agent-call-fullscreen="call-1">
              <button type="button">Speaker</button>
              <button type="button">Hang up</button>
            </CallScreen>
          ) : null}
        </div>
      </div>
    )
  }

  await act(async () => root.render(<Harness />))
  const bar = host.querySelector<HTMLElement>(".prompt-bar")!
  const dock = host.querySelector<HTMLElement>(".dock")!
  const floating = host.querySelector<HTMLElement>(".phone-floating")!
  const input = host.querySelector<HTMLTextAreaElement>("[data-prompt-input]")!
  const kbd = host.querySelector<HTMLElement>("[data-phone-keyboard]")!

  await act(async () => { input.focus() })
  assert.equal(bar.dataset.phoneTyping, "true")
  assert.equal(bar.dataset.inappKeyboard, "true")
  assert.equal(floating.dataset.promptTyping, "inapp")
  assert.equal(kbd.hidden, false)

  await act(async () => { setCallOpen(true) })
  assert.equal(bar.dataset.phoneTyping, "false")
  assert.equal(kbd.hidden, true)

  await act(async () => { setCallOpen(false) })
  assert.equal(document.activeElement, input, "CallScreen closing restores focus to the prompt input")
  assert.equal(kbd.hidden, false, "in-app keyboard reopens for the restored prompt input")
  assert.equal(bar.dataset.inappKeyboard, "true", "prompt bar keeps in-app keyboard marker")
  assert.equal(bar.dataset.phoneTyping, "true", "prompt bar must lift above the open keyboard (data-phone-typing=true)")
  assert.equal(dock.dataset.phoneTyping, "true", "dock stays hidden under the open keyboard")
  assert.equal(floating.dataset.promptTyping, "inapp", "floating Assistant panel must stay above the prompt bar and keyboard")
})

test("row 2277: any screen closing a modal dialog during React commit keeps usePhonePrompt synced for visualViewport keyboards too", async t => {
  const restoreMedia = setCompactViewport(true)
  const restoreDialog = installSpecDialogFocus()
  const view = document.defaultView!
  const prevViewport = view.visualViewport
  const viewportListeners = new Map<string, Set<EventListener>>()
  const fakeViewport = {
    offsetTop: 0,
    offsetLeft: 0,
    width: 360,
    height: 476,
    addEventListener(type: string, cb: EventListener) {
      let set = viewportListeners.get(type)
      if (!set) { set = new Set(); viewportListeners.set(type, set) }
      set.add(cb)
    },
    removeEventListener(type: string, cb: EventListener) { viewportListeners.get(type)?.delete(cb) },
  }
  Object.defineProperty(view, "visualViewport", { configurable: true, value: fakeViewport })
  const prevInnerHeight = view.innerHeight
  Object.defineProperty(view, "innerHeight", { configurable: true, value: 760 })
  const prevHiddenDesc = Object.getOwnPropertyDescriptor(document, "hidden")
  Object.defineProperty(document, "hidden", { configurable: true, value: false })

  const host = document.createElement("div")
  document.body.append(host)
  const root = createRoot(host)
  t.after(async () => {
    await act(async () => root.unmount())
    host.remove()
    if (prevHiddenDesc) Object.defineProperty(document, "hidden", prevHiddenDesc)
    else delete (document as unknown as Record<string, unknown>).hidden
    Object.defineProperty(view, "visualViewport", { configurable: true, value: prevViewport })
    Object.defineProperty(view, "innerHeight", { configurable: true, value: prevInnerHeight })
    restoreDialog()
    restoreMedia()
  })

  let setOverlayOpen: (open: boolean) => void = () => {}

  function Harness() {
    const phone = usePhonePrompt(memoryStorage, "local")
    const [overlayOpen, setOpen] = useState(false)
    const floatingRef = useRef<HTMLDivElement>(null)
    setOverlayOpen = setOpen
    useLayoutEffect(() => followPromptBar(floatingRef.current), [])
    return (
      <div className="terminal-os">
        <div className="shell variant-a">
          <main className="desktop" />
          <aside className="dock" />
          <div ref={floatingRef} className="phone-floating" data-mode="mini" data-dock="bottom" />
          <div ref={phone.bar} className="prompt-bar" data-phone-typing={String(phone.typing)}>
            <textarea data-prompt-input />
          </div>
          {overlayOpen ? <CommitCloseDialog /> : null}
        </div>
      </div>
    )
  }

  await act(async () => root.render(<Harness />))
  const bar = host.querySelector<HTMLElement>(".prompt-bar")!
  const floating = host.querySelector<HTMLElement>(".phone-floating")!
  const input = host.querySelector<HTMLTextAreaElement>("[data-prompt-input]")!

  await act(async () => { input.focus() })
  assert.equal(bar.dataset.phoneTyping, "true")
  assert.equal(bar.style.getPropertyValue("--phone-keyboard-inset"), "284px")

  await act(async () => { setOverlayOpen(true) })
  assert.equal(bar.dataset.phoneTyping, "false")
  assert.equal(bar.style.getPropertyValue("--phone-keyboard-inset"), "")

  await act(async () => { setOverlayOpen(false) })
  assert.equal(document.activeElement, input)
  assert.equal(bar.dataset.phoneTyping, "true", "usePhonePrompt must resync focused state via native focusin when an overlay closes mid-commit")
  assert.equal(bar.style.getPropertyValue("--phone-keyboard-inset"), "284px", "visualViewport keyboard inset must be restored immediately")
  assert.equal(floating.dataset.promptTyping, "native")
})

test("row 2277: QuickSettings opening and closing over the open phone keyboard keeps prompt bar above the keyboard", async t => {
  const restoreMedia = setCompactViewport(true)
  const restoreDialog = installSpecDialogFocus()
  const host = document.createElement("div")
  document.body.append(host)
  const root = createRoot(host)
  t.after(async () => {
    await act(async () => root.unmount())
    host.remove()
    restoreDialog()
    restoreMedia()
  })

  const store = createDataStore({ principal: "person-1", persistence: null })
  const status = { areas: [], wifi: null, bluetooth: null, mobile: null, airplane: null, notifications: null, output: null, display: null, power: null, camera: null, linkDown: false } as unknown as Parameters<typeof QuickSettings>[0]["status"]
  let setQuickOpen: (open: boolean) => void = () => {}

  function Harness() {
    const phone = usePhonePrompt(memoryStorage, "local")
    const [quickOpen, setOpen] = useState(false)
    const floatingRef = useRef<HTMLDivElement>(null)
    setQuickOpen = setOpen
    useLayoutEffect(() => followPromptBar(floatingRef.current), [])
    return (
      <DataProvider store={store}>
        <div className="terminal-os">
          <div className="shell variant-a">
            <main className="desktop" />
            <aside className="dock" />
            <div ref={floatingRef} className="phone-floating" data-mode="mini" data-dock="bottom" />
            <div ref={phone.bar} className="prompt-bar" data-phone-typing={String(phone.typing)}>
              <textarea data-prompt-input />
            </div>
            <PhoneKeyboardHost enabled initialLang="en" />
            {quickOpen ? (
              <QuickSettings navigator={{} as never} kernel={"k1" as never} status={status} close={() => setOpen(false)} onSettings={() => {}} />
            ) : null}
          </div>
        </div>
      </DataProvider>
    )
  }

  await act(async () => root.render(<Harness />))
  const bar = host.querySelector<HTMLElement>(".prompt-bar")!
  const floating = host.querySelector<HTMLElement>(".phone-floating")!
  const input = host.querySelector<HTMLTextAreaElement>("[data-prompt-input]")!
  const kbd = host.querySelector<HTMLElement>("[data-phone-keyboard]")!

  await act(async () => { input.focus() })
  assert.equal(bar.dataset.phoneTyping, "true")
  assert.equal(kbd.hidden, false)

  await act(async () => { setQuickOpen(true) })
  assert.equal(bar.dataset.phoneTyping, "false")
  assert.equal(kbd.hidden, true)

  await act(async () => { setQuickOpen(false) })
  assert.equal(document.activeElement, input)
  assert.equal(kbd.hidden, false)
  assert.equal(bar.dataset.inappKeyboard, "true")
  assert.equal(bar.dataset.phoneTyping, "true")
  assert.equal(floating.dataset.promptTyping, "inapp")
})
