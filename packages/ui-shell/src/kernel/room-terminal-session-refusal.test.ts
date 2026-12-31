// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The Room terminal session against the production error type: the relay's response handler rejects a kernel failure as a BrowserKernelRequestError.
import assert from "node:assert/strict"
import test from "node:test"
import type { RoomTerminalSummary } from "@chariox/kernel-client/room-terminal-types"
import { TerminalMachineLink } from "../terminal-os/room-terminal-machine-link.js"
import { RoomTerminalSession, type RoomTerminalScreen } from "../terminal-os/data/room-terminal-session.js"
import { BrowserKernelRequestError } from "@chariox/kernel-transport/browser-kernel-errors"

const summary: RoomTerminalSummary = {
  terminal_id: "t1", scope: "room", session_id: "room", title: "zsh", program: "zsh", working_directory: "/work", cols: 80, rows: 24,
  status: { state: "running" }, driver: { state: "free" }, opened_by: { kind: "user" }, user_interacted: false, created_at_ms: 1, output_offset: 0,
}
const b64 = (text: string) => Buffer.from(text).toString("base64")
const snapshot = (text: string) => ({ RoomTerminal: { result: { result: "snapshot", snapshot: { terminal: summary, cursor_row: 0, cursor_col: 0, screen_text: "", scrollback_text: "", screen_ansi_base64: b64(text), output_offset: 0 } } } })
const accepted = { RoomTerminal: { result: { result: "input", input: { accepted: true, driver: { state: "free" } } } } }
const resized = { RoomTerminal: { result: { result: "resized", terminal: summary } } }
const screen: RoomTerminalScreen = { reset() {}, ready() {}, async write() {} }
/** These tests are about requests: the live stream never ends and pushes nothing. */
const followRoomTerminal = () => ({ ended: new Promise<void>(() => {}), stop: () => {} })
const tabs = { streamedBy: () => ({ take: () => {}, end: () => {} }) }

type Op = { operation: string; data_base64?: string }
type Sent = { readonly commandIdentity?: { readonly commandId: string } }
function harness(handle: (operation: Op, sent: Sent) => unknown) {
  const calls: Op[] = []
  const session = new RoomTerminalSession({
    client: async () => ({ send: async (request: unknown, sent: Sent = {}) => { const operation = (request as { RoomTerminal: { operation: Op } }).RoomTerminal.operation; calls.push(operation); await new Promise(resolve => setTimeout(resolve, 1)); return handle(operation, sent) as never }, followRoomTerminal }),
    target: { sessionId: "room" }, terminalId: "t1", screen, onSummary: () => {}, retryDelayMs: async () => {}, tabs,
  })
  return { session, calls }
}
const until = async (condition: () => boolean) => {
  for (let tries = 0; tries < 500 && !condition(); tries += 1) await new Promise(resolve => setTimeout(resolve, 2))
  assert.ok(condition(), "condition not reached")
}

test("a kernel refusal, as the relay delivers it, settles that input at once; the keys and resizes behind it still go through", async t => {
  t.mock.method(console, "warn", () => {})
  // The pinned kernel caches a failed command by its identity, so a retry would only be handed the same failure again.
  const cached = new Map<string, BrowserKernelRequestError>()
  const sent: string[] = []
  const { session, calls } = harness((operation, { commandIdentity }) => {
    if (operation.operation === "snapshot") return snapshot("$ ")
    if (operation.operation === "input") {
      const text = Buffer.from(operation.data_base64!, "base64").toString()
      sent.push(text)
      const id = commandIdentity!.commandId
      if (cached.has(id)) throw cached.get(id)
      if (text === "a") { const refusal = new BrowserKernelRequestError({ code: "agent_unavailable", message: "the agent's machine is not connected" }); cached.set(id, refusal); throw refusal }
      return accepted
    }
    return operation.operation === "resize" ? resized : new Promise(() => {})
  })
  session.start()
  session.input(new TextEncoder().encode("a"))
  session.input(new TextEncoder().encode("b"))
  session.resize(100, 30)
  try { await until(() => calls.some(call => call.operation === "resize")) } finally { session.stop() }
  assert.deepEqual(sent, ["a", "b"], "the refused key is sent once; the next one is not blocked behind it")
})

test("a try that may not have reached the kernel (a transport error) is repeated with the same command identity", async () => {
  const identities: string[] = []
  const { session } = harness((operation, { commandIdentity }) => {
    if (operation.operation === "snapshot") return snapshot("$ ")
    if (operation.operation === "input") {
      identities.push(commandIdentity!.commandId)
      if (identities.length === 1) throw new BrowserKernelRequestError({ code: "target_disconnected", message: "the kernel went away" })
      return accepted
    }
    return new Promise(() => {})
  })
  session.start()
  session.input(new TextEncoder().encode("x"))
  try { await until(() => identities.length >= 2) } finally { session.stop() }
  assert.equal(identities[1], identities[0])
})

test("a read the kernel refuses, as while the worker is away, is repeated and the screen goes on when it answers again", async t => {
  const logged = t.mock.method(console, "warn", () => {})
  // The home kernel answers `terminal_refused` for a worker it cannot reach; the Room's tab stays mounted, so the session must be the one to pick up again.
  const written: string[] = []
  const live: RoomTerminalScreen = { reset() {}, ready() {}, async write(data) { written.push(Buffer.from(data).toString()) } }
  let reads = 0
  const session = new RoomTerminalSession({
    client: async () => ({ send: async (request: unknown) => {
      const operation = (request as { RoomTerminal: { operation: Op } }).RoomTerminal.operation
      await new Promise(resolve => setTimeout(resolve, 1))
      if (operation.operation !== "read_output") return snapshot("$ ") as never
      reads += 1
      if (reads <= 3) throw new BrowserKernelRequestError({ code: "terminal_refused", message: "the machine that runs this agent could not be reached" })
      if (reads === 4) return { RoomTerminal: { result: { result: "output", output: { terminal: summary, data_base64: b64("back again"), next_offset: 10, gap: false } } } } as never
      return new Promise(() => {})
    }, followRoomTerminal }),
    target: { sessionId: "room" }, terminalId: "t1", screen: live, onSummary: () => {}, retryDelayMs: async () => {}, tabs,
  })
  session.start()
  try { await until(() => written.includes("back again")) } finally { session.stop() }
  assert.ok(written.includes("back again"))
  assert.equal(logged.mock.callCount(), 1, "the refusal is logged once for the streak, not shown")
})

test("a resize the kernel refuses while the worker is away is sent again once the terminal answers, without another fit", async t => {
  t.mock.method(console, "warn", () => {})
  const sizes: string[] = []
  let reads = 0
  const session = new RoomTerminalSession({
    client: async () => ({ send: async (request: unknown) => {
      const operation = (request as { RoomTerminal: { operation: Op & { cols?: number; rows?: number } } }).RoomTerminal.operation
      await new Promise(resolve => setTimeout(resolve, 1))
      if (operation.operation === "resize") {
        sizes.push(`${operation.cols}x${operation.rows}`)
        if (sizes.length === 1) throw new BrowserKernelRequestError({ code: "terminal_refused", message: "the machine that runs this agent could not be reached" })
        return resized as never
      }
      if (operation.operation !== "read_output") return snapshot("$ ") as never
      reads += 1
      if (reads <= 2) throw new BrowserKernelRequestError({ code: "terminal_refused", message: "the machine that runs this agent could not be reached" })
      if (reads === 3) return { RoomTerminal: { result: { result: "output", output: { terminal: summary, data_base64: b64("back"), next_offset: 4, gap: false } } } } as never
      await new Promise(resolve => setTimeout(resolve, 5))
      return { RoomTerminal: { result: { result: "output", output: { terminal: summary, data_base64: "", next_offset: 4, gap: false } } } } as never
    }, followRoomTerminal }),
    target: { sessionId: "room" }, terminalId: "t1", screen, onSummary: () => {}, retryDelayMs: async () => {}, tabs,
  })
  session.start()
  session.resize(100, 30)
  try { await until(() => sizes.length >= 2) } finally { session.stop() }
  assert.deepEqual(sizes, ["100x30", "100x30"], "the size the screen has is the size the kernel is given")
})

test("a size the kernel refused is dropped once a newer size has been sent: recovery never sends the older one after it", async t => {
  t.mock.method(console, "warn", () => {})
  const sizes: string[] = []
  let reads = 0
  let release: () => void = () => {}
  const recovered = new Promise<void>(resolve => { release = resolve })
  const session = new RoomTerminalSession({
    client: async () => ({ send: async (request: unknown) => {
      const operation = (request as { RoomTerminal: { operation: Op & { cols?: number; rows?: number } } }).RoomTerminal.operation
      await new Promise(resolve => setTimeout(resolve, 1))
      if (operation.operation === "resize") {
        sizes.push(`${operation.cols}x${operation.rows}`)
        if (sizes.length === 1) throw new BrowserKernelRequestError({ code: "terminal_refused", message: "the machine that runs this agent could not be reached" })
        return resized as never
      }
      if (operation.operation !== "read_output") return snapshot("$ ") as never
      reads += 1
      if (reads <= 2) throw new BrowserKernelRequestError({ code: "terminal_refused", message: "the machine that runs this agent could not be reached" })
      // The worker is back: the newer resize is answered before this read is.
      if (reads === 3) await recovered
      await new Promise(resolve => setTimeout(resolve, 5))
      return { RoomTerminal: { result: { result: "output", output: { terminal: summary, data_base64: "", next_offset: 0, gap: false } } } } as never
    }, followRoomTerminal }),
    target: { sessionId: "room" }, terminalId: "t1", screen, onSummary: () => {}, retryDelayMs: async () => {}, tabs,
  })
  session.start()
  session.resize(100, 30)
  try {
    await until(() => sizes.length === 1 && reads >= 3)
    session.resize(120, 40)
    await until(() => sizes.length === 2)
    release()
    await new Promise(resolve => setTimeout(resolve, 80))
  } finally { session.stop() }
  assert.deepEqual(sizes, ["100x30", "120x40"], "only the latest size is the one the program is left at")
})

test("a terminal opened before the machine's link is there draws as soon as it is, without a pause and without running keys after it closed", async () => {
  const link = new TerminalMachineLink(), written: string[] = [], sent: string[] = [], pauses: number[] = []
  const live: RoomTerminalScreen = { reset() {}, ready() {}, async write(data) { written.push(Buffer.from(data).toString()) } }
  const client = { send: async (request: unknown) => {
    const { operation } = (request as { RoomTerminal: { operation: Op } }).RoomTerminal.operation
    sent.push(operation)
    if (operation === "input") return accepted as never
    return { RoomTerminal: { result: { result: "output", output: { terminal: summary, data_base64: b64("$ "), next_offset: 2, gap: false } } } } as never
  }, followRoomTerminal }
  const open = () => new RoomTerminalSession({
    client: () => link.ready(), target: { sessionId: "room" }, terminalId: "t1", screen: live, onSummary: () => {}, tabs,
    retryDelayMs: async attempt => { pauses.push(attempt); await new Promise(resolve => setTimeout(resolve, 1)) },
  })
  const closed = open(), session = open()
  closed.start(); closed.input(new TextEncoder().encode("x"))
  session.start()
  await new Promise(resolve => setTimeout(resolve, 20))
  closed.stop()
  link.current = client as never
  try { await until(() => written.length > 0) } finally { session.stop() }
  assert.deepEqual(written, ["$ "])
  assert.deepEqual(pauses, [], "no try failed, so none was repeated after a pause")
  assert.equal(sent.includes("input"), false, "a closed terminal sends nothing any more")
})
