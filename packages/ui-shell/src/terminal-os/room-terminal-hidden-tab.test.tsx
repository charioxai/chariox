// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "./test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"
import RoomTerminal from "./room-terminal.js"
import { setPageScreenBlanked } from "./page-screen-blank.js"
import { setRoomTerminalEmulatorForTests } from "./room-terminal-emulator.js"

Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true })

test("Row 1534 a terminal behind another tab tells its program the new width when the view changes size, not only when it is shown", async t => {
  const observers = new Set<() => void>()
  const previous = { observer: window.ResizeObserver, matchMedia: window.matchMedia, scrollIntoView: window.HTMLElement.prototype.scrollIntoView }
  window.ResizeObserver = class {
    constructor(private readonly changed: () => void) {}
    observe() { observers.add(this.changed) }
    unobserve() {}
    disconnect() { observers.delete(this.changed) }
  } as unknown as typeof ResizeObserver
  window.matchMedia = (() => ({ matches: false, addEventListener() {}, removeEventListener() {} })) as unknown as typeof window.matchMedia
  window.HTMLElement.prototype.scrollIntoView = () => {}

  let cols = 120
  setRoomTerminalEmulatorForTests(() => ({
    screen: { reset() {}, ready() {}, write: async () => {} },
    fit: () => ({ cols, rows: 24 }),
    focus() {}, applyTheme() {}, dispose() {},
  }))
  const terminals = ["t1", "t2"].map(terminal_id => ({ terminal_id, title: terminal_id, status: { state: "running" }, driver: { state: "free" } }))
  const sizes: Record<string, number[]> = { t1: [], t2: [] }
  const client = {
    send: async (request: { RoomTerminal: { operation: { operation: string; terminal_id: string; cols: number } } }) => {
      const { operation, terminal_id, cols: asked } = request.RoomTerminal.operation
      const terminal = terminals.find(item => item.terminal_id === terminal_id)
      if (operation === "resize") sizes[terminal_id]!.push(asked)
      const result = operation === "list" ? { result: "listed", terminals, unavailable: [] }
        : operation === "snapshot" ? { result: "snapshot", terminal, data_base64: "", start_offset: 0, next_offset: 0, truncated: false }
        : { result: "resized", terminal }
      return { RoomTerminal: { result } }
    },
    followRoomTerminal: () => ({ ended: new Promise(() => {}), stop() {} }),
  }
  const host = { open: () => ({ client: Promise.resolve(client), close: async () => {} }) } as unknown as Parameters<typeof RoomTerminal>[0]["host"]

  const frame = document.body.appendChild(document.createElement("div"))
  const root = createRoot(frame)
  t.after(async () => {
    await act(async () => root.unmount())
    frame.remove()
    setRoomTerminalEmulatorForTests(null)
    window.ResizeObserver = previous.observer
    window.matchMedia = previous.matchMedia
    window.HTMLElement.prototype.scrollIntoView = previous.scrollIntoView
  })
  const settle = () => new Promise(resolve => setTimeout(resolve, 20))
  await act(async () => {
    root.render(<RoomTerminal host={host} kernelId={"k1" as never} roomId="r1" name="Room" agents={[]} selectedAgent={null} machineOf={() => null} visible />)
    await settle()
  })
  assert.deepEqual([...frame.querySelectorAll<HTMLElement>("[data-room-terminal-screen]")].map(screen => screen.hidden), [false, true])
  assert.deepEqual([sizes.t1!.at(-1), sizes.t2!.at(-1)], [120, 120])

  cols = 80
  await act(async () => { for (const changed of observers) changed(); await settle() })
  assert.deepEqual([sizes.t1!.at(-1), sizes.t2!.at(-1)], [80, 80], "the hidden terminal's program knows the new width too")
})

test("Row 2706: blanked phone screen pauses Terminal PTY following and resumes on wake", async t => {
  const prevVis = Object.getOwnPropertyDescriptor(document, "visibilityState")
  const previous = { observer: window.ResizeObserver, matchMedia: window.matchMedia, scrollIntoView: window.HTMLElement.prototype.scrollIntoView }
  Object.defineProperty(document, "visibilityState", { value: "visible", configurable: true })
  setPageScreenBlanked(false)
  window.ResizeObserver = class {
    observe() {}
    unobserve() {}
    disconnect() {}
  } as unknown as typeof ResizeObserver
  window.matchMedia = (() => ({ matches: false, addEventListener() {}, removeEventListener() {} })) as unknown as typeof window.matchMedia
  window.HTMLElement.prototype.scrollIntoView = () => {}

  setRoomTerminalEmulatorForTests(() => ({
    screen: { reset() {}, ready() {}, write: async () => {} },
    fit: () => ({ cols: 80, rows: 24 }),
    focus() {}, applyTheme() {}, dispose() {},
  }))

  const terminal = { terminal_id: "t1", title: "shell", status: { state: "running" }, driver: { state: "free" } }
  let followStarts = 0
  let followStops = 0
  const client = {
    send: async (request: { RoomTerminal: { operation: { operation: string } } }) => {
      const { operation } = request.RoomTerminal.operation
      const result = operation === "list" ? { result: "listed", terminals: [terminal], unavailable: [] }
        : operation === "read_output" ? { result: "output", output: { terminal, data_base64: "", next_offset: 0, gap: false } }
        : operation === "snapshot" ? { result: "snapshot", terminal, data_base64: "", start_offset: 0, next_offset: 0, truncated: false }
        : { result: "resized", terminal }
      return { RoomTerminal: { result } }
    },
    followRoomTerminal: () => {
      followStarts += 1
      let resolveEnd!: () => void
      const ended = new Promise<void>(resolve => { resolveEnd = resolve })
      return {
        ended,
        stop() {
          followStops += 1
          resolveEnd()
        },
      }
    },
  }
  const host = { open: () => ({ client: Promise.resolve(client), close: async () => {} }) } as unknown as Parameters<typeof RoomTerminal>[0]["host"]

  const frame = document.body.appendChild(document.createElement("div"))
  const root = createRoot(frame)
  t.after(async () => {
    await act(async () => root.unmount())
    frame.remove()
    setPageScreenBlanked(false)
    setRoomTerminalEmulatorForTests(null)
    if (prevVis) Object.defineProperty(document, "visibilityState", prevVis)
    else delete (document as { visibilityState?: string }).visibilityState
    window.ResizeObserver = previous.observer
    window.matchMedia = previous.matchMedia
    window.HTMLElement.prototype.scrollIntoView = previous.scrollIntoView
  })

  const settle = () => new Promise(resolve => setTimeout(resolve, 25))
  await act(async () => {
    root.render(<RoomTerminal host={host} kernelId={"k1" as never} roomId="r1" name="Room" agents={[]} selectedAgent={null} machineOf={() => null} visible />)
    await settle()
  })
  assert.equal(followStarts, 1, "visible terminal starts following PTY output")
  assert.equal(followStops, 0)

  // Blank the phone screen while document.visibilityState stays "visible": must stop following PTY output.
  await act(async () => {
    setPageScreenBlanked(true)
    await settle()
  })
  assert.equal(followStops, 1, "blanked screen must pause Terminal PTY following")

  // Wake the screen: resumes following PTY output cleanly.
  await act(async () => {
    setPageScreenBlanked(false)
    await settle()
  })
  assert.equal(followStarts, 2, "unblanking the screen must resume Terminal PTY following")
})
