// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"
import { JSDOM } from "jsdom"
import type { DictationRecorder, KernelId, Navigator } from "@chariox/terminal-domain"
import {
  isPhoneFieldDictating,
  notifyBrowserKeyboardFocus,
  registerBrowserKeyboardTarget,
  requestPhoneFieldDictation,
  setPhoneFieldDictating,
  setPhoneKeyboardVisible,
  type BrowserKeyboardTarget,
} from "../kernel-browser/phone-keyboard-sink.js"
import { bindBrowserCanvasInput } from "../kernel-browser/canvas-text-input.js"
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
      onPcm?.(speech)
      return { stop: async () => speech, abort() {} }
    },
    async beginLive(onPcm) {
      onPcm(speech)
      return { stop: async () => {}, abort() {} }
    },
  }
  const fakeLink = {
    status: () => ({ state: "ready" as const }),
    async send(req: { Dictation?: { command?: { op?: string } } }) {
      const op = req?.Dictation?.command?.op
      if (op === "append_audio") return { Dictation: { result: { event: "audio_appended" } } }
      if (op === "transcribe_partial") return { Dictation: { result: { event: "partial_transcript", text: words, stable_prefix: "", language: "en", processed_bytes: speech.byteLength } } }
      if (op === "transcribe") return { Dictation: { result: { event: "transcript", text: words } } }
      return { Dictation: { result: { event: "audio_aborted" } } }
    },
    async close() {},
  }
  const navigator = {
    openViewLink: () => fakeLink,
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

  type SendCanvasInput = Parameters<typeof bindBrowserCanvasInput>[1]
  const canvasSent: Parameters<SendCanvasInput>[0][] = []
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

test("Row 2430 review (A): Messages mic routing, non-dictatable fields get no dead mic key, and rejected requests keep keyboard open", async t => {
  const dom = new JSDOM(`<!doctype html><body><div class="terminal-os"><div class="shell"></div></div></body>`, { url: "https://chariox.test/" })
  const win = dom.window
  const doc = win.document
  const prev = {
    window: globalThis.window,
    document: globalThis.document,
    HTMLElement: globalThis.HTMLElement,
    HTMLInputElement: globalThis.HTMLInputElement,
    HTMLTextAreaElement: globalThis.HTMLTextAreaElement,
    Element: globalThis.Element,
    Node: globalThis.Node,
    Event: globalThis.Event,
    CustomEvent: globalThis.CustomEvent,
    PointerEvent: globalThis.PointerEvent,
    InputEvent: globalThis.InputEvent,
    KeyboardEvent: globalThis.KeyboardEvent,
    FocusEvent: globalThis.FocusEvent,
    IS_REACT_ACT_ENVIRONMENT: (globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT,
  }
  Object.assign(globalThis, {
    window: win,
    document: doc,
    HTMLElement: win.HTMLElement,
    HTMLInputElement: win.HTMLInputElement,
    HTMLTextAreaElement: win.HTMLTextAreaElement,
    Element: win.Element,
    Node: win.Node,
    Event: win.Event,
    CustomEvent: win.CustomEvent,
    PointerEvent: win.PointerEvent ?? win.MouseEvent,
    InputEvent: win.InputEvent ?? win.Event,
    KeyboardEvent: win.KeyboardEvent,
    FocusEvent: win.FocusEvent,
    IS_REACT_ACT_ENVIRONMENT: true,
  })
  const host = doc.createElement("div")
  doc.body.appendChild(host)
  const root = createRoot(host)
  t.after(() => {
    act(() => { root.unmount() })
    Object.assign(globalThis, prev)
    dom.window.close()
  })

  const shellEl = doc.querySelector(".shell")!
  const promptBar = doc.createElement("div")
  promptBar.className = "prompt-bar"
  promptBar.setAttribute("data-prompt-bar", "")
  let promptMicClicks = 0
  const promptMic = doc.createElement("button")
  promptMic.type = "button"
  promptMic.setAttribute("data-action", "toggle-microphone")
  promptMic.addEventListener("click", () => { promptMicClicks += 1 })
  promptBar.append(promptMic)

  // Messages compose (<section data-messages-compose>) and reply (<form class="messages-composer">)
  const composeSection = doc.createElement("section")
  composeSection.setAttribute("data-messages-compose", "")
  const composeBody = doc.createElement("textarea")
  composeBody.setAttribute("data-messages-compose-body", "")
  let composeMicClicks = 0
  const composeMic = doc.createElement("button")
  composeMic.type = "button"
  composeMic.setAttribute("data-action", "messages-compose-mic")
  composeMic.addEventListener("click", () => { composeMicClicks += 1 })
  composeSection.append(composeBody, composeMic)

  const replyForm = doc.createElement("form")
  replyForm.className = "messages-composer"
  const replyInput = doc.createElement("input")
  replyInput.type = "text"
  replyInput.setAttribute("data-messages-reply-input", "")
  let replyMicClicks = 0
  const replyMic = doc.createElement("button")
  replyMic.type = "button"
  replyMic.setAttribute("data-action", "messages-reply-mic")
  replyMic.addEventListener("click", () => { replyMicClicks += 1 })
  replyForm.append(replyInput, replyMic)

  // Non-dictatable fields: number, tel, key inputs, standalone data-dictation-own
  const numberInput = doc.createElement("input")
  numberInput.type = "number"
  const telInput = doc.createElement("input")
  telInput.type = "tel"
  const voiceKeyInput = doc.createElement("input")
  voiceKeyInput.type = "text"
  voiceKeyInput.setAttribute("data-voice-key", "")
  const dictationKeyInput = doc.createElement("input")
  dictationKeyInput.type = "text"
  dictationKeyInput.setAttribute("data-dictation-key", "")
  const ownOptOutInput = doc.createElement("input")
  ownOptOutInput.type = "text"
  ownOptOutInput.setAttribute("data-dictation-own", "")

  // Unhandled own-dictation container (e.g. Messages compose with no mic button rendered)
  const noMicInput = doc.createElement("input")
  noMicInput.type = "text"
  noMicInput.setAttribute("data-messages-reply-input", "")

  shellEl.append(promptBar, composeSection, replyForm, numberInput, telInput, voiceKeyInput, dictationKeyInput, ownOptOutInput, noMicInput)

  const deps = makeDictationDeps("words")
  await act(async () => {
    root.render(
      <>
        <PhoneKeyboardHost enabled={true} />
        <PhoneFieldDictation navigator={deps.navigator} kernelId={deps.kernelId} dictationRecorder={deps.recorder} />
      </>,
    )
  })
  await settle()

  const kbd = () => doc.querySelector<HTMLElement>("[data-phone-keyboard]")!
  const grid = () => doc.querySelector<HTMLElement>(".phone-inapp-kbd-grid")!
  const dictateKey = () => doc.querySelector<HTMLButtonElement>('[data-key-action="dictate"]')!

  // 1. Messages compose body routes keyboard mic to Messages' own compose mic button.
  await act(async () => { composeBody.focus(); composeBody.dispatchEvent(new win.FocusEvent("focusin", { bubbles: true })) })
  await settle()
  assert.equal(dictateKey().dataset.dictateKey, "dictate")
  await tapKey(grid(), win, "dictate")
  assert.equal(composeMicClicks, 1, "Messages compose body taps Messages' own compose mic")
  assert.equal(promptMicClicks, 0, "Prompt bar mic is not triggered")

  // 2. Messages reply input routes keyboard mic to Messages' own reply mic button.
  await act(async () => { replyInput.focus(); replyInput.dispatchEvent(new win.FocusEvent("focusin", { bubbles: true })) })
  await settle()
  assert.equal(dictateKey().dataset.dictateKey, "dictate")
  await tapKey(grid(), win, "dictate")
  assert.equal(replyMicClicks, 1, "Messages reply input taps Messages' own reply mic")
  assert.equal(promptMicClicks, 0, "Prompt bar mic is not triggered")

  // 3. Number, telephone, voice/dictation key, and standalone opt-out fields offer no dead mic key.
  for (const [label, el] of [
    ["number", numberInput],
    ["tel", telInput],
    ["data-voice-key", voiceKeyInput],
    ["data-dictation-key", dictationKeyInput],
    ["standalone data-dictation-own", ownOptOutInput],
  ] as const) {
    await act(async () => { el.focus(); el.dispatchEvent(new win.FocusEvent("focusin", { bubbles: true })) })
    await settle()
    const keyBtn = doc.querySelector<HTMLButtonElement>('[data-key-action="dictate"]')
    if (keyBtn) {
      assert.equal(keyBtn.dataset.dictateKey, "at", `${label} field must not offer a dead microphone key`)
    }
    assert.equal(requestPhoneFieldDictation({ kind: "field", field: el }), false, `requestPhoneFieldDictation rejects non-dictatable ${label} field`)
  }

  // 4. When a field is rejected by PhoneFieldDictation and has no own mic, keyboard stays open and prompt mic is NOT hijacked.
  await act(async () => { noMicInput.focus(); noMicInput.dispatchEvent(new win.FocusEvent("focusin", { bubbles: true })) })
  await settle()
  assert.equal(kbd().hidden, false)
  await tapKey(grid(), win, "dictate")
  await settle()
  assert.equal(kbd().hidden, false, "Rejected dictation request must NOT close the keyboard")
  assert.equal(doc.querySelector("[data-dictation-inline='listening']"), null, "Rejected request does not start listening")
  assert.equal(promptMicClicks, 0, "Rejected request does not fall through to prompt bar mic")
})

test("Row 2430 review (B): connected Chariox fields keep dictated words on focus change, removed fields show the field-gone banner, and smartTextDisabled Browser fields still space words", async t => {
  const dom = new JSDOM(`<!doctype html><body><div class="terminal-os"><div class="shell"></div></div></body>`, { url: "https://chariox.test/" })
  const win = dom.window
  const doc = win.document
  const prev = {
    window: globalThis.window,
    document: globalThis.document,
    HTMLElement: globalThis.HTMLElement,
    HTMLInputElement: globalThis.HTMLInputElement,
    HTMLTextAreaElement: globalThis.HTMLTextAreaElement,
    Element: globalThis.Element,
    Node: globalThis.Node,
    Event: globalThis.Event,
    CustomEvent: globalThis.CustomEvent,
    PointerEvent: globalThis.PointerEvent,
    InputEvent: globalThis.InputEvent,
    KeyboardEvent: globalThis.KeyboardEvent,
    FocusEvent: globalThis.FocusEvent,
    IS_REACT_ACT_ENVIRONMENT: (globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT,
  }
  Object.assign(globalThis, {
    window: win,
    document: doc,
    HTMLElement: win.HTMLElement,
    HTMLInputElement: win.HTMLInputElement,
    HTMLTextAreaElement: win.HTMLTextAreaElement,
    Element: win.Element,
    Node: win.Node,
    Event: win.Event,
    CustomEvent: win.CustomEvent,
    PointerEvent: win.PointerEvent ?? win.MouseEvent,
    InputEvent: win.InputEvent ?? win.Event,
    KeyboardEvent: win.KeyboardEvent,
    FocusEvent: win.FocusEvent,
    IS_REACT_ACT_ENVIRONMENT: true,
  })
  const host = doc.createElement("div")
  doc.body.appendChild(host)
  const root = createRoot(host)
  t.after(() => {
    act(() => { root.unmount() })
    Object.assign(globalThis, prev)
    dom.window.close()
  })

  const shellEl = doc.querySelector(".shell")!
  const firstInput = doc.createElement("input")
  firstInput.type = "text"
  firstInput.value = "orig"
  const secondInput = doc.createElement("input")
  secondInput.type = "text"
  secondInput.value = "other"
  shellEl.append(firstInput, secondInput)

  let emitPcm: ((pcm: Uint8Array) => void) | null = null
  let nextPartial = "first partial"
  let nextFinal = "final words"
  const recorder: DictationRecorder = {
    async begin(onPcm) {
      emitPcm = onPcm ?? null
      return {
        stop: async () => new Uint8Array(16_000 * 2).fill(1),
        abort() { emitPcm = null },
      }
    },
    async beginLive(onPcm) {
      emitPcm = onPcm
      return {
        stop: async () => {},
        abort() { emitPcm = null },
      }
    },
  }
  const fakeLink = {
    status: () => ({ state: "ready" as const }),
    async send(req: { Dictation?: { command?: { op?: string } } }) {
      const op = req?.Dictation?.command?.op
      if (op === "append_audio") return { Dictation: { result: { event: "audio_appended" } } }
      if (op === "transcribe_partial") return { Dictation: { result: { event: "partial_transcript", text: nextPartial, stable_prefix: "", language: "en", processed_bytes: 16_000 } } }
      if (op === "transcribe") return { Dictation: { result: { event: "transcript", text: nextFinal } } }
      return { Dictation: { result: { event: "audio_aborted" } } }
    },
    async close() {},
  }
  const navigator = {
    dictation: {
      status: async () => ({
        configured: true,
        keyState: "notRequired" as const,
        service: "local" as const,
        vaultKey: null,
        modelId: "whisper-base",
        languages: ["en"],
        autoDetect: false,
        languagesChosen: false,
        modelSizeBytes: 5,
        better: null,
        model: { state: "ready" as const },
      }),
      transcribe: async () => nextFinal,
      unmuteMicrophone: async () => {},
    },
    openViewLink: () => fakeLink,
  } as unknown as Pick<Navigator, "dictation" | "openViewLink">

  await act(async () => {
    root.render(
      <>
        <PhoneKeyboardHost enabled={true} />
        <PhoneFieldDictation navigator={navigator} kernelId={"k1" as KernelId} dictationRecorder={recorder} />
      </>,
    )
  })
  await settle()

  const grid = () => doc.querySelector<HTMLElement>(".phone-inapp-kbd-grid")!

  // Case 1: connected Chariox field keeps its live partials and commits final words even after focus moves to another field (or body).
  await act(async () => { firstInput.focus(); firstInput.setSelectionRange(4, 4); firstInput.dispatchEvent(new win.FocusEvent("focusin", { bubbles: true })) })
  await settle()
  await tapKey(grid(), win, "dictate")
  await settle()
  assert.ok(emitPcm, "Streaming recorder began")
  await act(async () => { emitPcm?.(new Uint8Array(16_000).fill(2)) })
  await settle()
  assert.equal(firstInput.value, "orig first partial", "Live partial writes to target Chariox field")

  // Focus moves to secondInput while still recording: firstInput is still connected & editable, so its words stay in firstInput and never leak into secondInput.
  await act(async () => { secondInput.focus(); secondInput.dispatchEvent(new win.FocusEvent("focusin", { bubbles: true })) })
  await settle()
  await act(async () => { doc.querySelector<HTMLButtonElement>("[data-action='field-dictation-stop']")!.click() })
  await settle()
  assert.equal(firstInput.value, "orig final words", "Connected Chariox field receives its final dictated words even after focus moved elsewhere")
  assert.equal(secondInput.value, "other", "Other field is untouched")
  assert.equal(doc.querySelector("[data-dictation-problem]"), null, "No false field-gone banner for a connected Chariox field")

  // Case 2: Chariox field is actually removed from the DOM while recording -> preserves dictated words in the field-gone banner.
  nextPartial = "before removal"
  nextFinal = "saved words"
  firstInput.value = "orig"
  await act(async () => { firstInput.focus(); firstInput.setSelectionRange(4, 4); firstInput.dispatchEvent(new win.FocusEvent("focusin", { bubbles: true })) })
  await settle()
  await tapKey(grid(), win, "dictate")
  await settle()
  await act(async () => { emitPcm?.(new Uint8Array(16_000).fill(4)) })
  await settle()
  assert.equal(firstInput.value, "orig before removal")

  firstInput.remove()
  await act(async () => { doc.querySelector<HTMLButtonElement>("[data-action='field-dictation-stop']")!.click() })
  await settle()
  assert.equal(secondInput.value, "other", "Second field remains untouched")
  assert.match(doc.querySelector("[data-dictation-problem]")?.textContent ?? "", /saved words/, "Saved words appear in field-gone banner when field is truly gone")
  await act(async () => { doc.querySelector<HTMLButtonElement>("[data-action='dismiss-dictation-error']")!.click() })

  // Case 3: Browser target with smartTextDisabled=true (e.g., spellcheck="false") still spaces dictated words using dictationText, while password/protected withholds it.
  const sentTexts: string[] = []
  const fakeBrowserEl = doc.createElement("input")
  shellEl.append(fakeBrowserEl)
  const spellcheckOffTarget = {
    element: fakeBrowserEl,
    sendText: (text: string) => { sentTexts.push(text) },
    sendKey: () => {},
    isConnected: () => true,
    isFocused: () => true,
    readContext: () => ({
      value: "",
      caret: 0,
      selectionEnd: 0,
      smartTextDisabled: true,
      mode: "alpha" as const,
      enterLabel: "Go",
      autocapitalizeOff: true,
      dictationKey: "dictate" as const,
      dictationText: { value: "cats", caret: 4, selectionEnd: 4 },
    }),
  }
  nextFinal = "and dogs"
  await act(async () => { assert.equal(requestPhoneFieldDictation({ kind: "browser", target: spellcheckOffTarget }), true) })
  await settle()
  await act(async () => { emitPcm?.(new Uint8Array(16_000).fill(5)) })
  await settle()
  await act(async () => { doc.querySelector<HTMLButtonElement>("[data-action='field-dictation-stop']")!.click() })
  await settle()
  assert.deepEqual(sentTexts, [" and dogs"], "smartTextDisabled Browser field still separates dictated words from existing text via dictationText")
})

function makeWaitingStreamingDeps(words: string) {
  const speech = new Uint8Array(16_000 * 2).fill(7)
  let emitPcm = null as ((pcm: Uint8Array) => void) | null
  let aborted = 0
  const recorder: DictationRecorder = {
    async begin(onPcm) {
      emitPcm = onPcm ?? null
      return { stop: async () => speech, abort() { aborted += 1; emitPcm = null } }
    },
    async beginLive(onPcm) {
      emitPcm = onPcm
      return { stop: async () => {}, abort() { aborted += 1; emitPcm = null } }
    },
  }
  const fakeLink = {
    status: () => ({ state: "ready" as const }),
    async send(req: { Dictation?: { command?: { op?: string } } }) {
      const op = req?.Dictation?.command?.op
      if (op === "append_audio") return { Dictation: { result: { event: "audio_appended" } } }
      if (op === "transcribe_partial") return { Dictation: { result: { event: "partial_transcript", text: words, stable_prefix: "", language: "en", processed_bytes: speech.byteLength } } }
      if (op === "transcribe") return { Dictation: { result: { event: "transcript", text: words } } }
      return { Dictation: { result: { event: "audio_aborted" } } }
    },
    async close() {},
  }
  const navigator = {
    openViewLink: () => fakeLink,
    dictation: {
      status: async () => ({
        configured: true,
        keyState: "notRequired" as const,
        service: "local" as const,
        vaultKey: null,
        modelId: "whisper-base",
        languages: ["en"],
        autoDetect: false,
        languagesChosen: false,
        modelSizeBytes: 5,
        better: null,
        model: { state: "ready" as const },
      }),
      transcribe: async () => words,
      setService: async () => {},
      downloadModel: async () => {},
      setKey: async () => {},
    },
  } as unknown as Pick<Navigator, "dictation" | "openViewLink">
  return {
    speech,
    recorder,
    navigator,
    kernelId: "k-1" as KernelId,
    emitPcm: () => emitPcm,
    aborted: () => aborted,
  }
}

test("waiting microphone in phone field clears phoneFieldDictating on second Mic press before first sound", async t => {
  const dom = new JSDOM(`<!doctype html><body><div class="terminal-os"><div class="shell"><input id="q" type="search" /></div></div></body>`, { url: "https://chariox.test/" })
  const win = dom.window, doc = win.document
  const previous = { window: globalThis.window, document: globalThis.document, HTMLElement: globalThis.HTMLElement, IS_REACT_ACT_ENVIRONMENT: (globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT }
  Object.assign(globalThis, { window: win, document: doc, HTMLElement: win.HTMLElement, IS_REACT_ACT_ENVIRONMENT: true })
  const host = doc.body.appendChild(doc.createElement("div"))
  const root = createRoot(host)
  t.after(() => {
    setPhoneFieldDictating(false)
    act(() => { root.unmount() })
    Object.assign(globalThis, previous)
    dom.window.close()
  })

  const deps = makeWaitingStreamingDeps("urgent")
  const input = doc.querySelector<HTMLInputElement>("#q")!
  input.value = "hello world"

  await act(async () => {
    root.render(<PhoneFieldDictation navigator={deps.navigator} kernelId={deps.kernelId} dictationRecorder={deps.recorder} />)
  })
  await settle()

  await act(async () => {
    input.focus()
    input.setSelectionRange(5, 5)
    input.dispatchEvent(new win.FocusEvent("focusin", { bubbles: true }))
  })
  await settle()

  await act(async () => { assert.equal(requestPhoneFieldDictation({ kind: "field", field: input }), true) })
  await settle()
  assert.equal(isPhoneFieldDictating(), true, "phoneFieldDictating turns on when waiting starts")
  assert.equal(doc.querySelector("[data-dictation-inline]"), null, "no listening controls before first sound")

  const staleEmit = deps.emitPcm()
  await act(async () => { assert.equal(requestPhoneFieldDictation({ kind: "field", field: input }), true) })
  await settle()
  assert.equal(isPhoneFieldDictating(), false, "second Mic press before first sound must clear phoneFieldDictating")

  await act(async () => { staleEmit?.(deps.speech) })
  await settle()
  assert.equal(doc.querySelector("[data-dictation-inline]"), null, "late sound after cancel must not start listening")
  assert.equal(input.value, "hello world")
})

test("waiting microphone in phone field cancels on typing before first sound and keeps the person's text", async t => {
  const dom = new JSDOM(`<!doctype html><body><div class="terminal-os"><div class="shell"><input id="q" type="search" /></div></div></body>`, { url: "https://chariox.test/" })
  const win = dom.window, doc = win.document
  const previous = { window: globalThis.window, document: globalThis.document, HTMLElement: globalThis.HTMLElement, IS_REACT_ACT_ENVIRONMENT: (globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT }
  Object.assign(globalThis, { window: win, document: doc, HTMLElement: win.HTMLElement, IS_REACT_ACT_ENVIRONMENT: true })
  const host = doc.body.appendChild(doc.createElement("div"))
  const root = createRoot(host)
  t.after(() => {
    setPhoneFieldDictating(false)
    act(() => { root.unmount() })
    Object.assign(globalThis, previous)
    dom.window.close()
  })

  const deps = makeWaitingStreamingDeps("urgent")
  const input = doc.querySelector<HTMLInputElement>("#q")!
  input.value = "hello world"

  await act(async () => {
    root.render(<PhoneFieldDictation navigator={deps.navigator} kernelId={deps.kernelId} dictationRecorder={deps.recorder} />)
  })
  await settle()

  await act(async () => {
    input.focus()
    input.setSelectionRange(5, 5)
    input.dispatchEvent(new win.FocusEvent("focusin", { bubbles: true }))
  })
  await settle()

  await act(async () => { assert.equal(requestPhoneFieldDictation({ kind: "field", field: input }), true) })
  await settle()
  const staleEmit = deps.emitPcm()
  assert.ok(staleEmit, "recorder is waiting for first audio piece")

  await act(async () => {
    input.value = "hello edited world"
    input.dispatchEvent(new win.Event("input", { bubbles: true }))
  })
  await settle()
  assert.equal(isPhoneFieldDictating(), false, "typing while waiting clears phoneFieldDictating")

  await act(async () => { staleEmit(deps.speech) })
  await settle()
  await settle()
  assert.equal(doc.querySelector("[data-dictation-inline]"), null, "late sound after typing must not start listening")
  assert.equal(input.value, "hello edited world", "person's typed text must stay intact")
})

test("floating Dictate pill stays visible as starting during waiting, cancels on second tap, and clears target on Escape or permission refusal", async t => {
  const dom = new JSDOM(`<!doctype html><body><div class="terminal-os"><div class="shell"><input id="q" type="search" /></div></div></body>`, { url: "https://chariox.test/", pretendToBeVisual: true })
  const win = dom.window, doc = win.document
  const previous = { window: globalThis.window, document: globalThis.document, HTMLElement: globalThis.HTMLElement, IS_REACT_ACT_ENVIRONMENT: (globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT }
  Object.assign(globalThis, { window: win, document: doc, HTMLElement: win.HTMLElement, IS_REACT_ACT_ENVIRONMENT: true })
  const viewport = Object.assign(new win.EventTarget(), { offsetTop: 0, height: 844 })
  Object.defineProperty(win, "visualViewport", { value: viewport })
  const host = doc.body.appendChild(doc.createElement("div"))
  const root = createRoot(host)
  t.after(() => {
    setPhoneFieldDictating(false)
    act(() => { root.unmount() })
    Object.assign(globalThis, previous)
    dom.window.close()
  })

  const deps = makeWaitingStreamingDeps("urgent")
  const input = doc.querySelector<HTMLInputElement>("#q")!
  input.value = "hello world"

  await act(async () => {
    root.render(<PhoneFieldDictation navigator={deps.navigator} kernelId={deps.kernelId} dictationRecorder={deps.recorder} />)
  })
  await settle()

  // Focus field -> idle floating Dictate pill appears at its anchored position.
  await act(async () => {
    input.focus()
    input.setSelectionRange(5, 5)
    input.dispatchEvent(new win.FocusEvent("focusin", { bubbles: true }))
  })
  await settle()
  const pillBefore = doc.querySelector<HTMLButtonElement>("[data-phone-field-dictation] [data-action='field-dictation-mic']")
  assert.ok(pillBefore, "floating Dictate pill mounts on focus")
  const topBefore = doc.querySelector<HTMLElement>("[data-phone-field-dictation]")?.style.top

  // Tap floating Dictate pill -> enters "starting"; pill MUST stay visible in its place saying mic is starting.
  await act(async () => { pillBefore.click() })
  await settle()
  const pillStarting = doc.querySelector<HTMLButtonElement>("[data-phone-field-dictation] [data-action='field-dictation-mic']")
  assert.ok(pillStarting, "floating Dictate pill must remain visible during starting so the person can cancel")
  assert.equal(pillStarting.getAttribute("data-dictation-phase"), "starting")
  assert.match(pillStarting.textContent ?? "", /starting/i, "pill says the microphone is starting")
  assert.equal(doc.querySelector<HTMLElement>("[data-phone-field-dictation]")?.style.top, topBefore, "pill stays in the same place during starting")
  assert.equal(doc.querySelector("[data-dictation-inline]"), null, "no listening waveform before first sound")

  // Second tap on the starting pill cancels cleanly, clears state, and ignores late sound.
  const staleEmit1 = deps.emitPcm()
  assert.ok(staleEmit1, "recorder is waiting before first sound")
  await act(async () => { pillStarting.click() })
  await settle()
  assert.equal(deps.aborted(), 1, "second tap on starting pill aborts waiting microphone")
  assert.equal(isPhoneFieldDictating(), false, "phoneFieldDictating clears on second tap")
  assert.equal(doc.querySelector("[data-phone-field-dictation]"), null, "pill hides once cancelled from blurred field")
  await act(async () => { staleEmit1(deps.speech) })
  await settle()
  assert.equal(input.value, "hello world", "late audio after cancel does not alter field")

  // Escape during starting cancels cleanly and clears saved target/anchor/base text.
  await act(async () => {
    input.focus()
    input.setSelectionRange(5, 5)
    input.dispatchEvent(new win.FocusEvent("focusin", { bubbles: true }))
  })
  await settle()
  await act(async () => { doc.querySelector<HTMLButtonElement>("[data-action='field-dictation-mic']")!.click() })
  await settle()
  const staleEmit2 = deps.emitPcm()
  assert.ok(doc.querySelector("[data-action='field-dictation-mic'][data-dictation-phase='starting']"))
  await act(async () => {
    doc.dispatchEvent(new win.KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true }))
  })
  await settle()
  assert.equal(deps.aborted(), 2, "Escape aborts waiting microphone")
  assert.equal(isPhoneFieldDictating(), false, "Escape clears phoneFieldDictating")
  assert.equal(doc.querySelector("[data-phone-field-dictation]"), null, "pill hides after Escape")
  await act(async () => { staleEmit2?.(deps.speech) })
  await settle()
  assert.equal(input.value, "hello world")

  // Microphone refused during starting clears state and shows the plain error banner.
  const refuseRecorder: DictationRecorder = {
    async begin() { throw Object.assign(new Error("Permission denied"), { name: "NotAllowedError" }) },
    async beginLive() { throw Object.assign(new Error("Permission denied"), { name: "NotAllowedError" }) },
  }
  await act(async () => {
    root.render(<PhoneFieldDictation navigator={deps.navigator} kernelId={deps.kernelId} dictationRecorder={refuseRecorder} />)
  })
  await settle()
  await act(async () => {
    input.focus()
    input.setSelectionRange(5, 5)
    input.dispatchEvent(new win.FocusEvent("focusin", { bubbles: true }))
  })
  await settle()
  await act(async () => { doc.querySelector<HTMLButtonElement>("[data-action='field-dictation-mic']")!.click() })
  await settle()
  await settle()
  assert.equal(isPhoneFieldDictating(), false, "permission refusal clears phoneFieldDictating")
  assert.ok(doc.querySelector("[data-dictation-problem]"), "permission refusal surfaces error banner")
})

test("Browser iframe dictation anchors the Stop bar to the host viewport above an open keyboard", async t => {
  const dom = new JSDOM(`<!doctype html><body><div class="terminal-os"><div class="shell"></div></div></body>`, { url: "https://chariox.test/", pretendToBeVisual: true })
  const frameDom = new JSDOM(`<!doctype html><body><input id="mirror-empty" type="search" value="cats" /></body>`, { url: "about:blank", pretendToBeVisual: true })
  const win = dom.window, doc = win.document
  const frameWin = frameDom.window, frameDoc = frameWin.document
  const previous = { window: globalThis.window, document: globalThis.document, HTMLElement: globalThis.HTMLElement, IS_REACT_ACT_ENVIRONMENT: (globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT }
  Object.assign(globalThis, { window: win, document: doc, HTMLElement: win.HTMLElement, IS_REACT_ACT_ENVIRONMENT: true })
  Object.defineProperty(win, "visualViewport", { value: Object.assign(new win.EventTarget(), { offsetTop: 0, height: 844 }) })
  Object.defineProperty(frameWin, "visualViewport", { value: Object.assign(new frameWin.EventTarget(), { offsetTop: 0, height: 644 }) })
  const host = doc.body.appendChild(doc.createElement("div"))
  const root = createRoot(host)
  t.after(() => {
    setPhoneFieldDictating(false)
    setPhoneKeyboardVisible(false)
    act(() => { root.unmount() })
    Object.assign(globalThis, previous)
    frameDom.window.close()
    dom.window.close()
  })

  const kb = doc.createElement("div")
  kb.setAttribute("data-phone-keyboard", "")
  kb.hidden = true
  Object.defineProperty(kb, "offsetHeight", { value: 285, configurable: true })
  kb.getBoundingClientRect = () => ({ top: 559, bottom: 844, left: 0, right: 390, width: 390, height: 285, x: 0, y: 559, toJSON() {} })
  doc.querySelector(".shell")!.append(kb)

  const deps = makeWaitingStreamingDeps("and dogs")
  const mirrorInput = frameDoc.querySelector<HTMLInputElement>("#mirror-empty")!
  const browserTarget = {
    element: mirrorInput,
    sendText: () => {},
    sendKey: () => {},
    isConnected: () => true,
    isFocused: () => true,
  }

  await act(async () => {
    root.render(<PhoneFieldDictation navigator={deps.navigator} kernelId={deps.kernelId} dictationRecorder={deps.recorder} />)
  })
  await settle()

  await act(async () => { assert.equal(requestPhoneFieldDictation({ kind: "browser", target: browserTarget }), true) })
  await settle()
  await act(async () => { deps.emitPcm()?.(deps.speech) })
  await settle()

  const bar = () => doc.querySelector<HTMLElement>("[data-phone-field-dictation]")!
  assert.equal(bar().style.top, "calc(844px - var(--phone-status-height, 0px))", "listening bar uses host viewport height, not iframe height")

  await act(async () => {
    kb.hidden = false
    setPhoneKeyboardVisible(true)
  })
  await settle()
  assert.equal(bar().style.top, "calc(559px - var(--phone-status-height, 0px))", "listening bar moves above the open keyboard in the host viewport")
})
