// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
import assert from "node:assert/strict"
import test, { afterEach } from "node:test"
import type { EncryptedRelayPayload, RelayKeypair } from "./relay-crypto.js"
import { BrowserKernelRequestCorrelation } from "./browser-kernel-request-correlation.js"
import { BrowserKernelRequestSender } from "./browser-kernel-request-sender.js"

// Row 1905: the kernel refuses every request on a connection that already has this many unanswered (target_backpressure).
const KERNEL_LIMIT = 32

// What a test leaves unanswered must not keep its request timers running.
let drop = (): void => {}
afterEach(() => drop())

/** A connection whose pages do not answer: every request stays open until the test answers it. */
function connection() {
  const pending = new BrowserKernelRequestCorrelation(), open = new Map<string, any>(), refused: string[] = []
  let ended = false
  drop = () => { ended = true; pending.rejectAll("test ended") }
  const openSocket = () => ({ readyState: WebSocket.OPEN as number })
  let socket = openSocket(), ids = 0
  const sender = new BrowserKernelRequestSender({
    ensureControlSocket: async () => Object.assign(socket, { send: (frame: string) => {
      const id = JSON.parse(frame).request_id as string, request = pending.list("control").find(entry => entry.requestId === id)!.request as any
      if (open.size >= KERNEL_LIMIT) { refused.push(request.KernelBrowser.command.op); return }
      open.set(id, request.KernelBrowser.command)
    } }) as unknown as WebSocket,
    controlDaemonPublicKey: () => "key",
    requireRelayTarget: () => ({ daemon_id: "daemon-1" }),
    supportsCommandEnvelope: () => true,
    pendingRequests: pending,
    logTransport: () => {},
    encryptRelayPayload: async () => { if (ended) throw new Error("test ended"); return { keypair: {} as RelayKeypair, payload: {} as EncryptedRelayPayload } },
    requestId: () => `request-${++ids}`,
    commandId: () => `command-${ids}-${Math.random()}`,
  })
  const settle = () => new Promise<void>(resolve => setTimeout(resolve, 5))
  return {
    open, refused, settle,
    ask: (command: Record<string, unknown>, options = {}) => { const reply = sender.send({ KernelBrowser: { command } }, options); reply.catch(() => {}); return reply },
    ops: (op: string, subscription?: string) => [...open.values()].filter(command => command.op === op && (!subscription || command.subscription_id === subscription)).length,
    answer: (match: (command: any) => boolean) => { for (const [id, command] of open) if (match(command)) { open.delete(id); pending.take(id)!.resolve({ ok: true }); return } throw new Error("nothing to answer") },
    reconnect: () => { socket.readyState = WebSocket.CLOSED; socket = openSocket(); open.clear() },
  }
}
const read = (subscription_id: string) => ({ op: "mirror_next", subscription_id, generation: 1, after_sequence: 1, wait_ms: 1000 })
const click = { op: "mirror_input", tab_id: "new", generation: 1, action: { kind: "click" } }

test("row 1905: clicks, addresses and new Tabs have room however many page copies wait for a page that hangs", async () => {
  const link = connection()
  for (const tab of ["a", "b", "c", "d", "e"]) for (let credit = 0; credit < 8; credit++) link.ask(read(tab))
  await link.settle()
  for (const command of [{ op: "open" }, { op: "navigate", tab_id: "new" }, { op: "mirror_subscribe", tab_id: "new" }, click, { op: "input", tab_id: "new", generation: 1 }]) link.ask(command)
  link.ask(read("new"))
  await link.settle()
  assert.deepEqual(link.refused, [], "the kernel refuses nothing")
  for (const op of ["open", "navigate", "mirror_subscribe", "mirror_input", "input"]) assert.equal(link.ops(op), 1, `${op} left at once`)
  assert.equal(link.ops("mirror_next", "new"), 1, "the new Tab's page copy asks at once")
  for (const tab of ["a", "b", "c", "d", "e"]) assert.ok(link.ops("mirror_next", tab) >= 1, `copy ${tab} keeps a question open`)
})

test("row 1905: a question that waited its turn leaves once another is answered; one page alone keeps its full window", async () => {
  const link = connection()
  for (let credit = 0; credit < 8; credit++) link.ask(read("a"))
  await link.settle()
  assert.equal(link.ops("mirror_next", "a"), 8)
  for (const tab of ["b", "c"]) for (let credit = 0; credit < 8; credit++) link.ask(read(tab))
  await link.settle()
  const before = link.ops("mirror_next", "c")
  assert.ok(before >= 1 && before < 8, `${before} of c`)
  for (let answered = 0; answered < 4; answered++) link.answer(command => command.subscription_id === "a")
  await link.settle()
  assert.ok(link.ops("mirror_next", "c") > before, "the freed places are used")
})

test("row 1905: a cancelled question gives its place back, waiting or sent", async () => {
  const link = connection(), sent = new AbortController(), waiting = new AbortController()
  for (const tab of ["a", "b"]) for (let credit = 0; credit < 8; credit++) link.ask(read(tab), tab === "a" ? { signal: sent.signal } : {})
  await link.settle()
  const reply = link.ask(read("a"), { signal: waiting.signal }), last = link.ask(read("b"))
  await link.settle()
  waiting.abort()
  await assert.rejects(reply, /cancel|abort/i)
  sent.abort()
  await link.settle()
  assert.equal(link.ops("mirror_next", "b"), 9, "the last question left once places were free")
  void last
})

test("row 1905: questions lost with a dropped connection do not hold places on the next one", async () => {
  const link = connection()
  for (const tab of ["a", "b", "c", "d", "e"]) for (let credit = 0; credit < 8; credit++) link.ask(read(tab))
  await link.settle()
  link.reconnect()
  for (let credit = 0; credit < 8; credit++) link.ask(read("f"))
  await link.settle()
  assert.equal(link.ops("mirror_next", "f"), 8)
})
