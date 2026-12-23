// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "./test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"
import RoomTerminal from "./room-terminal.js"
import { setRoomTerminalEmulatorForTests } from "./room-terminal-emulator.js"
import { terminalFontSize } from "./room-terminal-theme.js"
import { paintLook } from "./theme-paint.js"
import { builtInLook } from "@chariox/terminal-os-model"

const lookWithTextSize = (size: string) => {
  const base = builtInLook("opal-light")
  return {
    ...base,
    declarations: [...base.declarations.filter(([name]) => name !== "ui-text"), ["ui-text", size] as const],
  }
}

Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true })

test("Row 1645 RoomTerminal reapplies theme and font size when the person's text size changes while open, and defers while hidden", async t => {
  const previous = {
    observer: window.ResizeObserver,
    matchMedia: window.matchMedia,
    scrollIntoView: window.HTMLElement.prototype.scrollIntoView,
    hiddenDesc: Object.getOwnPropertyDescriptor(document, "hidden"),
    visibilityDesc: Object.getOwnPropertyDescriptor(document, "visibilityState"),
  }
  Object.defineProperty(document, "hidden", { value: false, configurable: true })
  Object.defineProperty(document, "visibilityState", { value: "visible", configurable: true })
  const roCallbacks: Array<() => void> = []
  window.ResizeObserver = class {
    constructor(private readonly changed: () => void) {}
    observe() { roCallbacks.push(this.changed) }
    unobserve() {}
    disconnect() {}
  } as unknown as typeof ResizeObserver
  window.matchMedia = (() => ({ matches: false, addEventListener() {}, removeEventListener() {} })) as unknown as typeof window.matchMedia
  window.HTMLElement.prototype.scrollIntoView = () => {}

  let applyThemeCalls = 0
  setRoomTerminalEmulatorForTests(() => ({
    screen: { reset() {}, ready() {}, write: async () => {} },
    fit: () => ({ cols: 80, rows: 24 }),
    focus() {},
    applyTheme() { applyThemeCalls += 1 },
    dispose() {},
  }))
  const terminal = { terminal_id: "t1", title: "Terminal 1", status: { state: "running" }, driver: { state: "free" } }
  const client = {
    send: async (request: { RoomTerminal: { operation: { operation: string } } }) => {
      const { operation } = request.RoomTerminal.operation
      const result = operation === "list" ? { result: "listed", terminals: [terminal], unavailable: [] }
        : operation === "snapshot" ? { result: "snapshot", terminal, data_base64: "", start_offset: 0, next_offset: 0, truncated: false }
        : { result: "resized", terminal }
      return { RoomTerminal: { result } }
    },
    followRoomTerminal: () => ({ ended: new Promise(() => {}), stop() {} }),
  }
  const host = { open: () => ({ client: Promise.resolve(client), close: async () => {} }) } as unknown as Parameters<typeof RoomTerminal>[0]["host"]

  const shellRoot = document.body.appendChild(document.createElement("div"))
  shellRoot.className = "terminal-os"
  paintLook(shellRoot, builtInLook("opal-light"))
  const frame = shellRoot.appendChild(document.createElement("div"))
  const root = createRoot(frame)
  t.after(async () => {
    await act(async () => root.unmount())
    shellRoot.remove()
    setRoomTerminalEmulatorForTests(null)
    window.ResizeObserver = previous.observer
    window.matchMedia = previous.matchMedia
    window.HTMLElement.prototype.scrollIntoView = previous.scrollIntoView
    if (previous.hiddenDesc) Object.defineProperty(document, "hidden", previous.hiddenDesc)
    else delete (document as unknown as Record<string, unknown>).hidden
    if (previous.visibilityDesc) Object.defineProperty(document, "visibilityState", previous.visibilityDesc)
    else delete (document as unknown as Record<string, unknown>).visibilityState
  })
  const settle = () => new Promise(resolve => setTimeout(resolve, 25))
  await act(async () => {
    root.render(<RoomTerminal host={host} kernelId={"k1" as never} roomId="r1" name="Room" agents={[]} selectedAgent={null} machineOf={() => null} visible />)
    await settle()
  })

  applyThemeCalls = 0
  // Change the person's text size on `.terminal-os` via paintLook while the Terminal is open.
  await act(async () => {
    paintLook(shellRoot, lookWithTextSize("20px"))
    await settle()
  })
  assert.ok(applyThemeCalls >= 1, `changing --ui-text on .terminal-os while Terminal is open must invoke applyTheme (got ${applyThemeCalls})`)

  // While hidden, a text-size change must stay deferred until revealed.
  frame.hidden = true
  applyThemeCalls = 0
  await act(async () => {
    paintLook(shellRoot, lookWithTextSize("22px"))
    await settle()
  })
  assert.equal(applyThemeCalls, 0, "hidden Terminal must defer text-size update until revealed")

  frame.hidden = false
  await act(async () => {
    for (const cb of roCallbacks) cb()
    await settle()
  })
  assert.equal(applyThemeCalls, 1, "revealed Terminal must flush deferred text-size update once")
})

test("Row 1645 terminalFontSize uses the computed pixel fontSize, not raw --ui-text expressions", () => {
  const styleWith = (fontSize: string, rawUiText: string) => ({
    fontSize,
    getPropertyValue: (name: string) => (name === "--ui-text" ? rawUiText : ""),
  }) as unknown as CSSStyleDeclaration
  assert.equal(terminalFontSize(styleWith("16px", "max(var(--ui-text-user, 16px), 16px)")), 16)
  assert.equal(terminalFontSize(styleWith("22px", "max(var(--ui-text-user, 22px), 16px)")), 22)
  assert.equal(terminalFontSize(styleWith("20px", "1.25rem")), 20)
  assert.equal(terminalFontSize(styleWith("", "max(16px, 16px)")), 14)
})
