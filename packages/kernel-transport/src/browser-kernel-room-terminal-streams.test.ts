// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
import assert from "node:assert/strict"
import test from "node:test"
import type { RoomTerminalPush } from "./room-terminal-stream.js"
import { BrowserKernelRoomTerminalStreams } from "./browser-kernel-room-terminal-streams.js"
import { BrowserKernelRequestCorrelation } from "./browser-kernel-request-correlation.js"
import type { RelayEventFrame } from "./browser-kernel-transport.js"
import type { RoomTerminalSummary } from "@chariox/kernel-client/room-terminal-types"

const summary = (overrides: Partial<RoomTerminalSummary> = {}): RoomTerminalSummary => ({
  terminal_id: "t1", scope: "room", session_id: "room", title: "zsh", program: "zsh", working_directory: "/work", cols: 80, rows: 24,
  status: { state: "running" }, driver: { state: "free" }, opened_by: { kind: "user" }, user_interacted: false, created_at_ms: 1, output_offset: 0, ...overrides,
})
const kernelKey = "kernel-public-key"

/** The page's control socket and the kernel behind it; an event decrypts to itself, `delay` ms late. */
function fixture(quietLimitMs = 60_000) {
  const pending = new BrowserKernelRequestCorrelation()
  const frames: Record<string, unknown>[] = []
  const socket = { readyState: WebSocket.OPEN, send: (raw: string) => {
    const frame = JSON.parse(raw) as Record<string, unknown>
    frames.push(frame)
    setTimeout(() => pending.take(frame.request_id as string)?.resolve({ ok: true }), 1)
  } } as unknown as WebSocket
  const streams = new BrowserKernelRoomTerminalStreams({
    ensureSocket: async () => socket, daemonPublicKey: () => kernelKey, target: () => ({ daemon_id: "kernel" }), pending, quietLimitMs,
    createRelayKeypair: async () => ({ privateKey: {} as CryptoKey, publicKeyBase64: "viewer-key" }),
    decryptEvent: async (_key, payload) => {
      const event = JSON.parse((payload as { ciphertext: string }).ciphertext) as Record<string, unknown>
      await new Promise(resolve => setTimeout(resolve, Number(event.delay ?? 0)))
      return typeof event.bytes === "string" ? { ...event, bytes: new TextEncoder().encode(event.bytes) } : event
    },
  })
  let eventId = 0
  const push = (event: Record<string, unknown>) => {
    const subscription = frames.find(frame => frame.kind === "client_subscribe")!.subscription_id as string
    const frame = { kind: "client_event", subscription_id: subscription, event_id: ++eventId, encrypted_event: { sender_public_key: kernelKey, nonce: "n", ciphertext: JSON.stringify(event) } } as unknown as RelayEventFrame
    return streams.handle(frame, kernelKey)
  }
  return { streams, frames, push }
}
const until = async (condition: () => boolean) => {
  for (let tries = 0; tries < 500 && !condition(); tries += 1) await new Promise(resolve => setTimeout(resolve, 2))
  assert.ok(condition(), "condition not reached")
}

test("TR-11 a followed terminal subscribes once from the drawn offset and draws pushed pages in the kernel's order", async () => {
  const { streams, frames, push } = fixture()
  const drawn: string[] = []
  const follow = streams.follow({ sessionId: "room", hostAgent: "agent-2" }, "t1", 42, { output: async (page: RoomTerminalPush) => {
    await new Promise(resolve => setTimeout(resolve, page.nextOffset === 48 ? 10 : 0))
    drawn.push(`${new TextDecoder().decode(page.data)}@${page.nextOffset}${page.terminal ? "+summary" : ""}`)
  }, terminals: terminals => { drawn.push(`tabs:${terminals.map(terminal => terminal.terminal_id).join()}`) } })
  await until(() => frames.length === 1)
  assert.deepEqual({ ...frames[0], request_id: undefined, subscription_id: undefined, target: undefined }, {
    kind: "client_subscribe", session_id: "room", attachment_id: "t1@agent-2", client_public_key: "viewer-key",
    subscription_scope: "room_terminal", resume_from_event_id: 42, request_id: undefined, subscription_id: undefined, target: undefined,
  })
  await Promise.all([
    push({ event: "room_terminals_listed", terminals: [summary(), summary({ terminal_id: "t2" })] }),
    push({ event: "room_terminal_output", next_offset: 45, bytes: "one", terminal: summary({ output_offset: 45 }), delay: 15 }),
    push({ event: "heartbeat" }),
    push({ event: "room_terminal_output", next_offset: 48, bytes: "two" }),
    push({ event: "room_terminal_output", next_offset: 51, bytes: "end", terminal: summary({ output_offset: 51, status: { state: "ended", outcome: { reason: "program_exited", exit_code: 0, signal: null }, description: "exited" } }) }),
  ])
  await follow.ended
  assert.deepEqual(drawn, ["tabs:t1,t2", "one@45+summary", "two@48", "end@51+summary"], "a page that decrypts or draws late still holds the next one back")
  assert.equal(frames.length, 1, "nothing is asked per page")
})

test("549 the pushed tabs carry the machines the kernel could not ask", async () => {
  const { streams, frames, push } = fixture()
  const seen: string[] = []
  const follow = streams.follow({ sessionId: "room" }, "t1", 0, { output: async () => {}, terminals: (terminals, unavailable) => { seen.push(`${terminals.map(terminal => terminal.terminal_id).join()}|${unavailable.map(machine => `${machine.host_agent}:${machine.message}`).join()}`) } })
  await until(() => frames.length === 1)
  await Promise.all([
    push({ event: "room_terminals_listed", terminals: [summary()], unavailable: [{ host_agent: "agent-2", message: "too old; update it" }] }),
    push({ event: "room_terminals_listed", terminals: [summary()] }),
    push({ event: "room_terminal_output", next_offset: 3, bytes: "end", terminal: summary({ output_offset: 3, status: { state: "ended", outcome: { reason: "program_exited", exit_code: 0, signal: null }, description: "exited" } }) }),
  ])
  await follow.ended
  assert.deepEqual(seen, ["t1|agent-2:too old; update it", "t1|"], "a list without the field names no machine")
})

test("a gap ends the stream after its page; a lost link or a quiet stream rejects; stop unsubscribes", async () => {
  {
    const { streams, push } = fixture()
    const pages: RoomTerminalPush[] = []
    const follow = streams.follow({ sessionId: "room" }, "t1", 0, { output: async page => { pages.push(page) }, terminals: () => {} })
    await new Promise(resolve => setTimeout(resolve, 5))
    await push({ event: "room_terminal_output", next_offset: 0, bytes: "", gap: true })
    await follow.ended
    assert.equal(pages[0]?.gap, true)
  }
  {
    const { streams, frames } = fixture()
    const follow = streams.follow({ sessionId: "room" }, "t1", 0, { output: async () => {}, terminals: () => {} })
    await until(() => frames.length === 1)
    streams.disconnected()
    await assert.rejects(follow.ended, /link was lost/)
  }
  {
    const { streams, push } = fixture()
    const follow = streams.follow({ sessionId: "room" }, "t1", 0, { output: async () => {}, terminals: () => {} })
    await new Promise(resolve => setTimeout(resolve, 5))
    await push({ event: "room_terminal_stream_ended", message: "the worker could not be reached" })
    await assert.rejects(follow.ended, /worker could not be reached/)
  }
  {
    const { streams } = fixture(20)
    await assert.rejects(streams.follow({ sessionId: "room" }, "t1", 0, { output: async () => {}, terminals: () => {} }).ended, /went quiet/)
  }
  {
    const { streams, frames } = fixture()
    const follow = streams.follow({ sessionId: "room" }, "t1", 0, { output: async () => {}, terminals: () => {} })
    await until(() => frames.length === 1)
    follow.stop()
    await follow.ended
    await until(() => frames.some(frame => frame.kind === "client_unsubscribe" && frame.subscription_id === frames[0]!.subscription_id))
  }
})

for (const gate of ["socket", "key"] as const) {
  test(`a stop while the ${gate} is still being made leaves no subscription behind`, async () => {
    const pending = new BrowserKernelRequestCorrelation()
    const frames: Record<string, unknown>[] = []
    const socket = { readyState: WebSocket.OPEN, send: (raw: string) => {
      const frame = JSON.parse(raw) as Record<string, unknown>
      frames.push(frame)
      setTimeout(() => pending.take(frame.request_id as string)?.resolve({ ok: true }), 1)
    } } as unknown as WebSocket
    let release!: () => void
    const held = new Promise<void>(resolve => { release = resolve })
    const streams = new BrowserKernelRoomTerminalStreams({
      ensureSocket: async () => { if (gate === "socket") await held; return socket },
      daemonPublicKey: () => kernelKey, target: () => ({ daemon_id: "kernel" }), pending,
      createRelayKeypair: async () => { if (gate === "key") await held; return { privateKey: {} as CryptoKey, publicKeyBase64: "viewer-key" } },
    })
    const follow = streams.follow({ sessionId: "room" }, "t1", 0, { output: async () => {}, terminals: () => {} })
    await new Promise(resolve => setTimeout(resolve, 5))
    follow.stop()
    await follow.ended
    release()
    await new Promise(resolve => setTimeout(resolve, 20))
    assert.deepEqual(frames, [], "a canceled follow sends neither a subscribe nor an unsubscribe")
    assert.equal(pending.count(), 0)
  })
}

test("a kernel's own terminal follows the kernel_terminal stream, with no Room: the relay's session id is the kernel-wide sentinel, never empty", async () => {
  const { streams, frames } = fixture()
  const follow = streams.follow({ kernelTerminal: true }, "t1", 7, { output: async () => {}, terminals: () => {} })
  await until(() => frames.length === 1)
  follow.stop()
  assert.deepEqual({ ...frames[0], request_id: undefined, subscription_id: undefined, target: undefined }, {
    kind: "client_subscribe", session_id: "__kernel_terminal__", attachment_id: "t1", client_public_key: "viewer-key",
    subscription_scope: "kernel_terminal", resume_from_event_id: 7, request_id: undefined, subscription_id: undefined, target: undefined,
  })
})
