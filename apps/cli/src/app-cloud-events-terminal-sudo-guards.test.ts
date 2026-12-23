import assert from "node:assert/strict"
import { createServer } from "node:http"
import { mkdtemp, rm } from "node:fs/promises"
import { tmpdir } from "node:os"
import { join } from "node:path"
import test from "node:test"
import { WebSocketServer } from "ws"
import { CommandFailure } from "./agent-command-table.js"
import { runAppCommand } from "./app-command.js"
import { runCloudClientCommand } from "./cloud-client-command.js"
import { runEventsVerb } from "./events-command.js"
import { parseRoomTerminalCommand, runRoomTerminalCommand } from "./room-terminal-command.js"
import { FakeTerminalIo, FakeTerminalKernel } from "./room-terminal-fake-kernel.test-fixture.js"
import { parseSudoRequest, runSudoCommand } from "./sudo-command.js"

test("app command rejects blank connection values and duplicate or blank install/update --session", async () => {
  let connected = false
  const deps = {
    createClient: () => {
      connected = true
      return { send: async () => ({}), close: async () => {} }
    },
    write: () => {},
  }
  for (const argv of [
    ["app", "list", "--socket", "   "],
    ["app", "list", "--kernel-url", "   "],
    ["app", "install", "a.cxapp", "--session", "   "],
    ["app", "install", "a.cxapp", "--session", "s1", "--session", "s2"],
    ["app", "install", "   ", "--session", "s1"],
  ]) {
    await assert.rejects(runAppCommand(argv, deps), argv.join(" "))
  }
  assert.equal(connected, false)
})

test("cloud command rejects blank, duplicate, non-http, and credential-bearing --api-url", async () => {
  for (const argv of [
    ["cloud", "status", "--api-url", "   "],
    ["cloud", "status", "--api-url", "https://a.test", "--api-url", "https://b.test"],
    ["cloud", "status", "--api-url", "ftp://cloud.test"],
    ["cloud", "status", "--api-url", "https://user:pass@cloud.test"],
    ["cloud", "status", "--api-url", "not a url"],
  ]) {
    await assert.rejects(runCloudClientCommand(argv), argv.join(" "))
  }
})

test("events command rejects non-decimal integers, missing ack cursor, blank flags, and malformed envelopes", async () => {
  const neverSend = async () => { throw new Error("should not send") }
  await assert.rejects(
    runEventsVerb("wait", new Map([["--timeout", ""]]), [], neverSend, () => {}),
    (error: CommandFailure) => error.code === "usage",
  )
  await assert.rejects(
    runEventsVerb("wait", new Map([["--since", "0x10"]]), [], neverSend, () => {}),
    (error: CommandFailure) => error.code === "usage",
  )
  await assert.rejects(
    runEventsVerb("ack", new Map(), [], neverSend, () => {}),
    (error: CommandFailure) => error.code === "usage",
  )
  await assert.rejects(
    runEventsVerb("ack", new Map(), ["   "], neverSend, () => {}),
    (error: CommandFailure) => error.code === "usage",
  )
  await assert.rejects(
    runEventsVerb("subscribe", new Map([["--kernel", "   "], ["--session", "room"]]), [], neverSend, () => {}),
    (error: CommandFailure) => error.code === "usage",
  )
  await assert.rejects(
    runEventsVerb("sources", new Map([["--kernel", "   "]]), [], neverSend, () => {}),
    (error: CommandFailure) => error.code === "usage",
  )

  const inheritedBatch = Object.create({ EventsListed: { events: [], next_cursor: 1, oldest_cursor: 0, timed_out: false } })
  await assert.rejects(
    runEventsVerb("list", new Map(), [], async () => inheritedBatch, () => {}),
    (error: CommandFailure) => error.code === "events_response_invalid",
  )
  await assert.rejects(
    runEventsVerb("subscribe", new Map([["--kernel", "k"], ["--session", "s"]]), [], async () => ({ EventSubscription: null }), () => {}),
    (error: CommandFailure) => error.code === "events_response_invalid",
  )
  await assert.rejects(
    runEventsVerb("ack", new Map(), ["5"], async () => Object.create({ EventsAcknowledged: { cursor: 5 } }), () => {}),
    (error: CommandFailure) => error.code === "events_response_invalid",
  )
})

test("room terminal command rejects blank selectors and sanitizes non-positive output dimensions", async () => {
  assert.match(String(parseRoomTerminalCommand(["close", "   "])), /usage: terminal/)
  assert.match(String(parseRoomTerminalCommand(["   "])), /usage: terminal/)
  assert.deepEqual(parseRoomTerminalCommand(["new", "   "]), { kind: "new" })

  const kernel = new FakeTerminalKernel()
  kernel.ended = "ended: exited"
  const io = new FakeTerminalIo()
  io.columns = -10
  io.rows = Number.NaN
  await assert.rejects(
    runRoomTerminalCommand({ send: kernel.send, target: { sessionId: "room" }, input: io, output: io }, { kind: "attach", selector: "   " }),
    /No terminal "   "/,
  )
  const opened: { cols: number; rows: number }[] = []
  const send = async (request: unknown) => {
    const op = (request as { RoomTerminal: { operation: { operation: string; cols?: number; rows?: number } } }).RoomTerminal.operation
    if (op.operation === "list") return { RoomTerminal: { result: { result: "listed", terminals: [], unavailable: [] } } }
    if (op.operation === "open") {
      opened.push({ cols: op.cols!, rows: op.rows! })
      return { RoomTerminal: { result: { result: "opened", terminal: { ...kernel.summary(), status: { state: "ended", description: "exited" } } } } }
    }
    throw new Error(`unexpected ${op.operation}`)
  }
  await runRoomTerminalCommand({ send: send as never, target: { sessionId: "room" }, input: io, output: io }, { kind: "new" })
  assert.deepEqual(opened, [{ cols: 80, rows: 24 }])
})

test("sudo command rejects blank --socket and malformed kernel responses", async (t) => {
  assert.throws(() => parseSudoRequest(["--agent", "target", "--prompt", "ok", "--socket", "   "]), /Usage: chariox sudo request/)

  const root = await mkdtemp(join(tmpdir(), "chx-sudo-guard-"))
  const path = join(root, "k.sock")
  const server = createServer()
  const websocket = new WebSocketServer({ server })
  t.mock.method(console, "error", () => {})
  websocket.on("connection", (socket) => {
    socket.on("message", (bytes) => {
      const frame = JSON.parse(String(bytes))
      socket.send(JSON.stringify({ type: "response", request_id: frame.request_id, response: { Unexpected: {} }, error: null }))
    })
  })
  await new Promise<void>(resolve => server.listen(path, resolve))
  try {
    await assert.rejects(
      runSudoCommand(["sudo", "request", "--agent", "target", "--prompt", "ok", "--socket", path]),
      /Unexpected kernel sudo response/,
    )
  } finally {
    for (const socket of websocket.clients) socket.terminate()
    await new Promise<void>(resolve => websocket.close(() => resolve()))
    await new Promise<void>(resolve => server.close(() => resolve()))
    await rm(root, { recursive: true, force: true })
  }
})
