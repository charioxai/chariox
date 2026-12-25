// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"
import { JSDOM } from "jsdom"
import type { DictationRecorder, KernelId, Navigator } from "@chariox/terminal-domain"
import {
  notifyBrowserKeyboardFocus,
  registerBrowserKeyboardTarget,
  type BrowserKeyboardTarget,
} from "../kernel-browser/phone-keyboard-sink.js"
import { bindBrowserCanvasInput } from "../kernel-browser/canvas-text-input.js"
import type { KernelBrowserInput } from "../kernel/kernel-types-kernel-browser.js"
import { isDictatableField, PhoneFieldDictation } from "./phone-field-dictation.js"
import { computeKeyRects } from "./phone-keyboard/hit-resolver.js"
import PhoneKeyboardHost from "./phone-keyboard/keyboard-view.js"

const settle = () => act(async () => { await new Promise(resolve => setTimeout(resolve, 25)) })

test("Row 1456: isDictatableField excludes Terminal xterm helper textarea while allowing external text inputs", () => {
  const dom = new JSDOM(`<!doctype html><body>
    <div class="agent-terminal terminal-screen" data-room-terminal-screen="term-1">
      <div class="room-terminal-surface">
        <div class="xterm">
          <textarea class="xterm-helper-textarea" aria-label="Terminal input"></textarea>
        </div>
      </div>
    </div>
    <textarea class="xterm-helper-textarea" id="bare-xterm"></textarea>
    <input id="external-search" type="search" aria-label="Search Store" />
  </body>`)
  const doc = dom.window.document
  const xtermTextarea = doc.querySelector(".terminal-screen .xterm-helper-textarea")
  const bareXterm = doc.querySelector("#bare-xterm")
  const externalInput = doc.querySelector("#external-search")

  assert.equal(isDictatableField(xtermTextarea), false, "Terminal xterm helper textarea must not trigger floating Dictate pill")
  assert.equal(isDictatableField(bareXterm), false, "Detached xterm-helper-textarea must not trigger floating Dictate pill")
  assert.equal(isDictatableField(externalInput), true, "External search input remains dictatable")
  dom.window.close()
})

test("Row 1456: PhoneFieldDictation does not mount over the composer mic when Terminal xterm helper textarea receives focus", async t => {
  const dom = new JSDOM(`<!doctype html><body><div class="terminal-os"><div class="shell"></div></div></body>`, { url: "https://chariox.test/" })
  const win = dom.window
  const doc = win.document
  const prevWindow = globalThis.window
  const prevDocument = globalThis.document
  const prevHTMLElement = globalThis.HTMLElement
  const prevAct = (globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT
  Object.assign(globalThis, { window: win, document: doc, HTMLElement: win.HTMLElement, IS_REACT_ACT_ENVIRONMENT: true })
  const host = doc.createElement("div")
  doc.body.appendChild(host)
  const root = createRoot(host)
  t.after(() => {
    act(() => { root.unmount() })
    Object.assign(globalThis, { window: prevWindow, document: prevDocument, HTMLElement: prevHTMLElement, IS_REACT_ACT_ENVIRONMENT: prevAct })
    dom.window.close()
  })

  const shellEl = doc.querySelector(".shell")!
  const screen = doc.createElement("div")
  screen.className = "agent-terminal terminal-screen"
  screen.setAttribute("data-room-terminal-screen", "term-1")
  screen.innerHTML = `<div class="room-terminal-surface"><div class="xterm"><textarea class="xterm-helper-textarea" aria-label="Terminal input"></textarea></div></div>`
  const externalInput = doc.createElement("input")
  externalInput.id = "external-search"
  externalInput.type = "search"
  externalInput.setAttribute("aria-label", "Search Store")
  shellEl.append(screen, externalInput)

  await act(async () => { root.render(<PhoneFieldDictation />) })
  await settle()

  const xtermTextarea = screen.querySelector<HTMLTextAreaElement>(".xterm-helper-textarea")!

  // Focusing Terminal's xterm helper textarea must NOT mount the floating Dictate pill.
  await act(async () => {
    xtermTextarea.focus()
    xtermTextarea.dispatchEvent(new win.FocusEvent("focusin", { bubbles: true }))
  })
  await settle()
  assert.equal(
    doc.querySelector("[data-phone-field-dictation]"),
    null,
    "Terminal focus must not mount [data-phone-field-dictation] over the composer microphone",
  )

  // Focusing a legitimate external text field still mounts the floating Dictate pill.
  await act(async () => {
    externalInput.focus()
    externalInput.dispatchEvent(new win.FocusEvent("focusin", { bubbles: true }))
  })
  await settle()
  assert.ok(
    doc.querySelector("[data-phone-field-dictation] [data-action='field-dictation-mic']"),
    "External text input outside Terminal still shows the Dictate pill",
  )

  // Moving focus back into Terminal dismisses the floating Dictate pill immediately.
  await act(async () => {
    externalInput.blur()
    externalInput.dispatchEvent(new win.FocusEvent("focusout", { bubbles: true, relatedTarget: xtermTextarea }))
    xtermTextarea.focus()
    xtermTextarea.dispatchEvent(new win.FocusEvent("focusin", { bubbles: true }))
  })
  await settle()
  assert.equal(
    doc.querySelector("[data-phone-field-dictation]"),
    null,
    "Returning focus to Terminal dismisses any previously shown field Dictate pill",
  )
})

test("Row 1650: the Dictate pill lies above the prompt and its Send button, and above the keyboard when that is higher", async t => {
  const dom = new JSDOM(`<!doctype html><body><div class="terminal-os"><div class="shell"><input type="search" aria-label="Search"><div class="layer"><div class="prompt-bar"><button class="send-button">Send</button></div></div></div></div></body>`, { url: "https://chariox.test/", pretendToBeVisual: true })
  const win = dom.window, doc = win.document
  const previous = { window: globalThis.window, document: globalThis.document, HTMLElement: globalThis.HTMLElement, IS_REACT_ACT_ENVIRONMENT: (globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT }
  Object.assign(globalThis, { window: win, document: doc, HTMLElement: win.HTMLElement, IS_REACT_ACT_ENVIRONMENT: true })
  const viewport = Object.assign(new win.EventTarget(), { offsetTop: 0, height: 844 })
  Object.defineProperty(win, "visualViewport", { value: viewport })
  const bar = doc.querySelector<HTMLElement>(".prompt-bar")!, field = doc.querySelector("input")!
  bar.getBoundingClientRect = () => ({ top: 784, height: 52, bottom: 836, left: 8, right: 382, width: 374, x: 8, y: 784, toJSON: () => ({}) })
  const root = createRoot(doc.body.appendChild(doc.createElement("div")))
  t.after(() => { act(() => { root.unmount() }); Object.assign(globalThis, previous); dom.window.close() })
  const foot = () => /calc\((\d+)px/.exec(doc.querySelector<HTMLElement>("[data-phone-field-dictation]")!.style.top)?.[1]
  const resized = async () => { await act(async () => { viewport.dispatchEvent(new win.Event("resize")) }); await settle() }

  await act(async () => { root.render(<PhoneFieldDictation />) })
  await act(async () => { field.focus() })
  assert.equal(foot(), "784", "above the prompt from its first picture")
  viewport.height = 524
  await resized()
  assert.equal(foot(), "524", "above the keyboard that covers the prompt")
  viewport.height = 844
  doc.querySelector<HTMLElement>(".layer")!.setAttribute("inert", "")
  await resized()
  assert.equal(foot(), "844", "a prompt under a sheet cannot be pressed and keeps no place")
  doc.querySelector<HTMLElement>(".layer")!.removeAttribute("inert")
  Object.defineProperty(win.HTMLElement.prototype, "offsetHeight", { configurable: true, get: () => 52 })
  let top = 600
  field.getBoundingClientRect = () => ({ top, height: 44, bottom: top + 44, left: 8, right: 382, width: 374, x: 8, y: top, toJSON: () => ({}) })
  await resized()
  assert.equal(foot(), "784", "a field higher up does not move it")
  top = 736
  await resized()
  assert.equal(foot(), "736", "above the field that would lie under it")
  viewport.height = 524
  top = 472
  const shell = doc.querySelector<HTMLElement>(".shell")!
  shell.getBoundingClientRect = () => ({ top: -210, height: 844, bottom: 634, left: 0, right: 390, width: 390, x: 0, y: -210, toJSON: () => ({}) })
  await resized()
  assert.equal(foot(), String(472 + 210), "Row 1654: in a shell the keyboard moved up by 210 it still lies right above the field")
})

function makeDictationDeps(words: string) {
  const speech = new Uint8Array(16_000 * 2).fill(5)
  const recorder: DictationRecorder = {
    async begin(onPcm) {
      onPcm?.(new Uint8Array(640).fill(9))
      return { stop: async () => speech, abort() {} }
    },
  }
  const navigator = {
    openViewLink: () => () => {},
    dictation: {
      status: async () => ({
        configured: true,
        keyState: "notRequired",
        service: "local",
        vaultKey: null,
        modelId: "whisper-base",
        languages: ["en"],
        autoDetect: false,
        languagesChosen: false,
        modelSizeBytes: 5,
        better: null,
        model: { state: "ready" },
      }),
      transcribe: async () => words,
      setService: async () => {},
      downloadModel: async () => {},
      setKey: async () => {},
    },
  } as unknown as Pick<Navigator, "dictation" | "openViewLink">
  return { recorder, navigator, kernelId: "k-1" as KernelId }
}

async function tapKey(grid: HTMLElement, win: InstanceType<typeof JSDOM>["window"], actionOrId: string, mode: "alpha" | "symbols" = "alpha") {
  const rect = { left: 0, top: 0, width: 360, height: 238, right: 360, bottom: 238, x: 0, y: 0, toJSON: () => ({}) } as DOMRect
  grid.getBoundingClientRect = () => rect
  const keys = computeKeyRects(mode, "en", rect)
  const hit = keys.find(k => k.key.id === actionOrId || k.key.action === actionOrId || k.key.value === actionOrId)
  assert.ok(hit, `key ${actionOrId} exists in ${mode}`)
  await act(async () => {
    grid.dispatchEvent(new win.MouseEvent("pointerdown", { clientX: hit.cx, clientY: hit.cy, bubbles: true, cancelable: true }))
    grid.dispatchEvent(new win.MouseEvent("pointerup", { clientX: hit.cx, clientY: hit.cy, bubbles: true, cancelable: true }))
  })
}

test("Row 2430: Browser page fields dictate via phone keyboard mic -> BrowserKeyboardTarget.sendText at cursor, preserve lost words, and respect email/password/canvas/address neighbours", async t => {
  const dom = new JSDOM(`<!doctype html><body><div class="terminal-os"><div class="shell"></div></div></body>`, { url: "https://chariox.test/", pretendToBeVisual: true })
  const win = dom.window, doc = win.document
  const previous = { window: globalThis.window, document: globalThis.document, HTMLElement: globalThis.HTMLElement, IS_REACT_ACT_ENVIRONMENT: (globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT }
  Object.assign(globalThis, { window: win, document: doc, HTMLElement: win.HTMLElement, IS_REACT_ACT_ENVIRONMENT: true })
  const host = doc.createElement("div")
  doc.body.appendChild(host)
  const root = createRoot(host)
  t.after(() => {
    notifyBrowserKeyboardFocus(null)
    act(() => { root.unmount() })
    Object.assign(globalThis, previous)
    dom.window.close()
  })

  const deps = makeDictationDeps("there")
  const shellEl = doc.querySelector<HTMLElement>(".shell")!
  const address = doc.createElement("input")
  address.className = "kernel-browser-omnibox"
  address.setAttribute("aria-label", "Browser address")
  address.value = "https://example.com/"
  const email = doc.createElement("input")
  email.type = "email"
  email.value = "user"
  const password = doc.createElement("input")
  password.type = "password"
  password.value = "sec"
  const canvas = doc.createElement("canvas")
  shellEl.append(address, email, password, canvas)

  const canvasSent: KernelBrowserInput[] = []
  const unbindCanvas = bindBrowserCanvasInput(canvas, input => { canvasSent.push(input) })
  t.after(unbindCanvas)
  const canvasSink = canvas.nextElementSibling as HTMLTextAreaElement
  assert.equal(isDictatableField(canvasSink), false, "Canvas hidden sink must not use synthetic DOM input dictation")

  await act(async () => {
    root.render(
      <>
        <PhoneKeyboardHost enabled initialLang="en" />
        <PhoneFieldDictation navigator={deps.navigator} kernelId={deps.kernelId} dictationRecorder={deps.recorder} />
      </>,
    )
  })
  await settle()

  const grid = () => doc.querySelector<HTMLElement>("[data-kbd-grid]")!
  const kbd = () => doc.querySelector<HTMLElement>("[data-phone-keyboard]")!
  const dictateKey = () => doc.querySelector<HTMLElement>('[data-key-action="dictate"]')!

  // 1. Mirror2 page field with caret in the middle: shows mic, hides keyboard without blur, inserts at cursor with spacing.
  const pageInput = doc.createElement("input")
  pageInput.type = "search"
  pageInput.value = "hello world"
  shellEl.append(pageInput)
  const mirrorSent: string[] = []
  let mirrorFocused = true
  let mirrorConnected = true
  let mirrorDismissed = 0
  const mirrorTarget: BrowserKeyboardTarget = {
    element: pageInput,
    sendText: text => { mirrorSent.push(text) },
    sendKey: () => {},
    readContext: () => ({
      value: "hello world",
      caret: 5,
      selectionEnd: 5,
      smartTextDisabled: false,
      mode: "alpha",
      enterLabel: "Go",
      autocapitalizeOff: false,
      dictationKey: "dictate",
    }),
    isConnected: () => mirrorConnected,
    isFocused: () => mirrorConnected && mirrorFocused,
    dismiss: () => { mirrorDismissed += 1 },
  }
  await act(async () => { notifyBrowserKeyboardFocus(mirrorTarget) })
  await settle()
  assert.equal(kbd().hidden, false)
  assert.equal(dictateKey().dataset.dictateKey, "dictate", "Browser search field shows microphone key")
  assert.ok(dictateKey().querySelector("svg"), "Microphone key renders mic icon")
  assert.equal(doc.querySelector("[data-action='field-dictation-mic']"), null, "No duplicate floating Dictate pill while keyboard is visible")

  await tapKey(grid(), win, "dictate")
  await settle()
  assert.equal(kbd().hidden, true, "Tapping mic hides phone keyboard")
  assert.equal(mirrorDismissed, 0, "Browser field stays focused while listening")
  assert.ok(doc.querySelector("[data-dictation-inline='listening']"), "Shared listening row appears")
  assert.ok(doc.querySelector("[data-action='field-dictation-cancel']"), "Listening row has X cancel")

  await act(async () => { doc.querySelector<HTMLButtonElement>("[data-action='field-dictation-stop']")!.click() })
  await settle()
  assert.deepEqual(mirrorSent, [" there"], "Dictated words deliver via BrowserKeyboardTarget.sendText with cursor spacing")

  // 2. If the browser field is gone before words arrive, words are NOT sent and NOT lost (shown in DictationBanner with Copy).
  await act(async () => { notifyBrowserKeyboardFocus(mirrorTarget) })
  await settle()
  await tapKey(grid(), win, "dictate")
  await settle()
  mirrorFocused = false
  mirrorConnected = false
  await act(async () => { doc.querySelector<HTMLButtonElement>("[data-action='field-dictation-stop']")!.click() })
  await settle()
  assert.deepEqual(mirrorSent, [" there"], "Disconnected browser field receives no text")
  const banner = doc.querySelector<HTMLElement>("[data-dictation-problem]")
  assert.ok(banner, "DictationBanner appears when field is gone")
  assert.match(banner.textContent ?? "", /there/, "Lost dictated words are preserved in banner")
  assert.ok(doc.querySelector("[data-action='copy-dictated-words']"), "Banner offers one-tap Copy for preserved words")
  await act(async () => { doc.querySelector<HTMLButtonElement>("[data-action='dismiss-dictation-error']")!.click() })
  await act(async () => { notifyBrowserKeyboardFocus(null) })

  // 3. Video/Canvas hidden editing sink dictates via trusted BrowserKeyboardTarget.sendText.
  await act(async () => {
    canvasSink.focus()
    canvasSink.dispatchEvent(new win.FocusEvent("focusin", { bubbles: true }))
  })
  await settle()
  assert.equal(dictateKey().dataset.dictateKey, "dictate", "Canvas browser sink shows microphone key")
  await tapKey(grid(), win, "dictate")
  await settle()
  await act(async () => { doc.querySelector<HTMLButtonElement>("[data-action='field-dictation-stop']")!.click() })
  await settle()
  assert.deepEqual(canvasSent, [{ kind: "text", text: "there" }], "Canvas dictation delivers trusted KernelBrowserInput text")

  // 4. Mirror2 password and email fields show @ instead of microphone.
  const mirrorPw: BrowserKeyboardTarget = {
    element: pageInput,
    sendText: text => { mirrorSent.push(`pw:${text}`) },
    sendKey: () => {},
    readContext: () => ({ value: "", caret: 0, selectionEnd: 0, smartTextDisabled: true, mode: "alpha", enterLabel: "↵", autocapitalizeOff: true, dictationKey: "at" }),
    isConnected: () => true,
    isFocused: () => true,
  }
  await act(async () => { notifyBrowserKeyboardFocus(mirrorPw) })
  await settle()
  assert.equal(dictateKey().dataset.dictateKey, "at", "Mirror2 password/email field shows @ instead of mic")
  assert.equal(dictateKey().textContent, "@")
  await tapKey(grid(), win, "dictate")
  assert.equal(mirrorSent.at(-1), "pw:@", "Tapping @ key on Mirror2 email/password types @")
  await act(async () => { notifyBrowserKeyboardFocus(null) })

  // 5. Chariox neighbours: email shows @, password shows no mic, address box dictates into itself and reaches @ on 123.
  await act(async () => { email.focus(); email.dispatchEvent(new win.FocusEvent("focusin", { bubbles: true })) })
  await settle()
  assert.equal(dictateKey().dataset.dictateKey, "at", "Email input shows @ directly on alpha row")
  await tapKey(grid(), win, "dictate")
  assert.equal(email.value, "user@", "@ inserts into email input")

  await act(async () => { password.focus(); password.dispatchEvent(new win.FocusEvent("focusin", { bubbles: true })) })
  await settle()
  assert.equal(dictateKey().dataset.dictateKey, "at", "Password input gets no microphone")
  assert.equal(doc.querySelector("[data-action='field-dictation-mic']"), null, "Password input gets no floating Dictate pill")

  await act(async () => { address.focus(); address.dispatchEvent(new win.FocusEvent("focusin", { bubbles: true })) })
  await settle()
  assert.equal(dictateKey().dataset.dictateKey, "dictate", "Browser address box shows microphone")
  await tapKey(grid(), win, "mode-symbols")
  await tapKey(grid(), win, "@", "symbols")
  assert.equal(address.value, "https://example.com/@", "@ stays reachable in Browser address box via 123 symbols")
  await tapKey(grid(), win, "mode-alpha", "symbols")
  await tapKey(grid(), win, "dictate")
  await settle()
  await act(async () => { doc.querySelector<HTMLButtonElement>("[data-action='field-dictation-stop']")!.click() })
  await settle()
  assert.equal(address.value, "https://example.com/@ there", "Address box mic dictates into the address box itself")

  // 6. Terminal keeps @ and never dictates into PhoneFieldDictation.
  const term = doc.createElement("div")
  term.setAttribute("data-room-terminal-screen", "term-2")
  const termArea = doc.createElement("textarea")
  term.append(termArea)
  shellEl.append(term)
  const termSent: string[] = []
  const unregTerm = registerBrowserKeyboardTarget(termArea, {
    element: termArea,
    sendText: text => { termSent.push(text) },
    sendKey: () => {},
    isConnected: () => termArea.isConnected,
    dictationKey: "at",
  })
  t.after(unregTerm)
  await act(async () => { termArea.focus(); termArea.dispatchEvent(new win.FocusEvent("focusin", { bubbles: true })) })
  await settle()
  assert.equal(dictateKey().dataset.dictateKey, "at", "Terminal keeps @ on keyboard")
  await tapKey(grid(), win, "dictate")
  assert.deepEqual(termSent, ["@"])
})
