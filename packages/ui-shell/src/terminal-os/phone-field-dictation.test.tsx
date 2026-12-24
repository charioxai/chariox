// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"
import { JSDOM } from "jsdom"
import { isDictatableField, PhoneFieldDictation } from "./phone-field-dictation.js"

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
