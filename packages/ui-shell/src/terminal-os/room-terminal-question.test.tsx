// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "./test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"
import RoomTerminal, { MachineTerminal } from "./room-terminal.js"
import { setRoomTerminalEmulatorForTests } from "./room-terminal-emulator.js"

Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true })

for (const view of ["Room", "machine"] as const) test(`the question about a terminal that comes back because a program runs is closed with Escape (${view})`, async t => {
  const previous = { observer: window.ResizeObserver, matchMedia: window.matchMedia, scrollIntoView: window.HTMLElement.prototype.scrollIntoView }
  window.matchMedia = (() => ({ matches: false, addEventListener() {}, removeEventListener() {} })) as unknown as typeof window.matchMedia
  window.HTMLElement.prototype.scrollIntoView = () => {}
  window.ResizeObserver = class { observe() {} unobserve() {} disconnect() {} } as unknown as typeof ResizeObserver
  setRoomTerminalEmulatorForTests(() => ({ screen: { reset() {}, ready() {}, write: async () => {} }, fit: () => ({ cols: 80, rows: 24 }), focus() {}, applyTheme() {}, dispose() {} }))
  let busy = false
  const asked: string[] = []
  const terminals = () => ["t1", "t2"].map(terminal_id => ({ terminal_id, title: terminal_id, status: { state: "running" }, driver: busy && terminal_id === "t2" ? { state: "busy", driven_by: { kind: "user" } } : { state: "free" } }))
  const client = {
    // A Room asks with RoomTerminal, the machine's own window with KernelTerminal; both are answered with RoomTerminal.
    send: async (request: Record<string, { operation: { operation: string; terminal_id: string } }>) => {
      const { operation, terminal_id } = Object.values(request)[0]!.operation
      asked.push(operation)
      const terminal = terminals().find(item => item.terminal_id === terminal_id)
      const result = operation === "list" ? { result: "listed", terminals: terminals(), unavailable: [] }
        : operation === "snapshot" ? { result: "snapshot", terminal, data_base64: "", start_offset: 0, next_offset: 0, truncated: false }
        : { result: "resized", terminal }
      return { RoomTerminal: { result } }
    },
    followRoomTerminal: () => ({ ended: new Promise(() => {}), stop() {} }),
  }
  const host = { open: () => ({ client: Promise.resolve(client), close: async () => {} }) } as never
  const kernel = { id: "k1", name: "Studio", connectivity: { state: "connected" }, availability: { listed: true, shown: true }, projects: [] } as never
  const kernels = { order: ["k1"], byId: { k1: { id: "k1", link: { state: "ready", protocol: 9999 }, connectivity: { state: "connected" } } } }
  const navigator = { kernels: { get: () => kernels, subscribe: () => () => {} } } as never
  const frame = document.body.appendChild(document.createElement("div")), root = createRoot(frame)
  t.after(async () => {
    await act(async () => root.unmount()); frame.remove(); setRoomTerminalEmulatorForTests(null)
    window.ResizeObserver = previous.observer; window.matchMedia = previous.matchMedia; window.HTMLElement.prototype.scrollIntoView = previous.scrollIntoView
  })
  const settle = () => new Promise(resolve => setTimeout(resolve, 20))
  await act(async () => { root.render(view === "Room"
    ? <RoomTerminal host={host} kernelId={"k1" as never} roomId="r1" name="Room" agents={[]} selectedAgent={null} machineOf={() => null} visible />
    : <MachineTerminal navigator={navigator} host={host} selected={kernel} kernels={[kernel]} />); await settle() })
  const close = () => frame.querySelector<HTMLElement>(`[data-terminal-close="${view === "Room" ? "t2" : "k1:t2"}"]`)
  assert.ok(close(), "two terminals are shown")
  busy = true
  await act(async () => { close()!.click(); await settle() })
  assert.match(frame.textContent ?? "", /A program is still running\./)
  assert.ok(close(), "the tab is back"); assert.ok(!asked.includes("close"))
  await act(async () => { document.dispatchEvent(new window.KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true })); await settle() })
  assert.doesNotMatch(frame.textContent ?? "", /A program is still running\./)
  assert.ok(close(), "the terminal stays")
})
