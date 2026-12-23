// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
import assert from "node:assert/strict"
import test from "node:test"

import { openBrowserKernelWebSocket, type OpenBrowserKernelWebSocketInput } from "./browser-kernel-socket-connector.js"
import { pageRuntimeState } from "./page-runtime-state.js"
import { claimEarlyRelaySocket, openEarlyRelaySocket } from "./early-relay-socket.js"

class FakeWebSocket {
  static readonly CONNECTING = 0
  static readonly OPEN = 1
  static readonly CLOSED = 3
  static readonly instances: FakeWebSocket[] = []
  readonly sent: string[] = []
  readyState: number = FakeWebSocket.CONNECTING
  closes = 0
  private readonly handlers = new Map<string, Set<(event: unknown) => void>>()
  binaryType = "blob"
  constructor(readonly url: string, readonly protocols?: string | string[]) { FakeWebSocket.instances.push(this) }
  addEventListener(type: string, handler: (event: unknown) => void): void {
    this.handlers.set(type, (this.handlers.get(type) ?? new Set()).add(handler))
  }
  removeEventListener(type: string, handler: (event: unknown) => void): void { this.handlers.get(type)?.delete(handler) }
  send(payload: string): void { this.sent.push(payload) }
  close(): void { this.closes++; this.readyState = FakeWebSocket.CLOSED }
  emit(type: string, event: unknown = {}): void {
    if (type === "open") this.readyState = FakeWebSocket.OPEN
    for (const handler of [...(this.handlers.get(type) ?? [])]) handler(event)
  }
}

const relay = "wss://relay.example/socket"
const transport = `${relay}?chariox_transport=chunks-v2`
async function fixture(run: (documentHint: { content: string | null }) => Promise<void>): Promise<void> {
  const page = globalThis as unknown as Record<string, unknown>
  const originals = { WebSocket: page.WebSocket, document: page.document }
  const documentHint = { content: null as string | null }
  page.document = { querySelector: (selector: string) => selector === 'meta[name="chariox-relay-hint"]' && documentHint.content !== null ? { content: documentHint.content } : null }
  FakeWebSocket.instances.length = 0
  page.WebSocket = FakeWebSocket
  const reset = () => { pageRuntimeState<{ entry: unknown }>("early-relay-socket", () => ({ entry: null })).entry = null }
  reset()
  try { await run(documentHint) } finally {
    reset()
    page.WebSocket = originals.WebSocket
    page.document = originals.document
  }
}

function input(overrides: Partial<OpenBrowserKernelWebSocketInput> = {}): OpenBrowserKernelWebSocketInput {
  return {
    lane: "control", relayUrl: relay, relayToken: "relay-token",
    target: { daemon_id: "daemon-1" }, attempt: 1,
    targetForLogs: { daemon_id: "daemon-1" },
    logTransport: () => {}, onSettled: () => {}, onConnected: () => {}, onMessage: () => {}, onClosed: () => {},
    ...overrides,
  }
}

test("the admitted connection adopts the already-open socket and sends client_connect on it", async () => {
  await fixture(async hint => {
    hint.content = relay
    openEarlyRelaySocket()
    const early = FakeWebSocket.instances[0]!
    early.emit("open")
    const opened = openBrowserKernelWebSocket(input())
    assert.equal(FakeWebSocket.instances.length, 1, "no second socket")
    assert.deepEqual(JSON.parse(early.sent[0] ?? "{}"), { kind: "client_connect", auth_token: "relay-token", target: { daemon_id: "daemon-1" } })
    early.emit("message", { data: JSON.stringify({ kind: "client_connected", daemon_public_key: "daemon-public-key" }) })
    assert.equal(await opened, early)
    assert.equal(claimEarlyRelaySocket(relay), null, "one connection takes it")
  })
})

test("a socket still connecting is adopted and sends once it opens", async () => {
  await fixture(async hint => {
    hint.content = relay
    openEarlyRelaySocket()
    const early = FakeWebSocket.instances[0]!
    const opened = openBrowserKernelWebSocket(input())
    assert.deepEqual(early.sent, [])
    early.emit("open")
    assert.equal(early.sent.length, 1)
    early.emit("message", { data: JSON.stringify({ kind: "client_connected", daemon_public_key: "daemon-public-key" }) })
    assert.equal(await opened, early)
  })
})

test("a different, failed or expired hint falls back to the normal socket", async () => {
  await fixture(async hint => {
    hint.content = relay
    openEarlyRelaySocket()
    const early = FakeWebSocket.instances[0]!
    openBrowserKernelWebSocket(input({ relayUrl: "wss://other.example/socket", handshakeTimeoutMs: 1 })).catch(() => {})
    assert.equal(FakeWebSocket.instances.length, 2)
    assert.equal(early.sent.length, 0, "a different relay never sees the token")
    early.close()
    assert.equal(claimEarlyRelaySocket(relay), null, "a closed socket is not adopted")
  })
})

test("an unclaimed socket is closed before the relay's first-message window ends", async t => {
  await fixture(async hint => {
    t.mock.timers.enable({ apis: ["setTimeout"] })
    hint.content = relay
    openEarlyRelaySocket()
    const early = FakeWebSocket.instances[0]!
    t.mock.timers.tick(7_999)
    assert.equal(early.closes, 0)
    t.mock.timers.tick(1)
    assert.equal(early.closes, 1)
    assert.equal(claimEarlyRelaySocket(relay), null)
  })
})

test("the document opens one socket for a credential-free relay hint", async () => {
  await fixture(async hint => {
    for (const unsafe of ["https://relay.example/socket", "wss://user:pass@relay.example/socket", `${relay}?token=fixture`, `${relay}#x`, "not a url", null]) {
      hint.content = unsafe
      openEarlyRelaySocket()
      assert.equal(FakeWebSocket.instances.length, 0)
    }
    hint.content = relay
    openEarlyRelaySocket()
    openEarlyRelaySocket()
    assert.deepEqual(FakeWebSocket.instances.map(socket => socket.url), [transport])
    claimEarlyRelaySocket(relay)?.close()
  })
})

test("a short-lived local proof leaves the pre-opened terminal socket available", async () => {
  await fixture(async hint => {
    hint.content = relay
    openEarlyRelaySocket()
    const early = FakeWebSocket.instances[0]!
    const pending = openBrowserKernelWebSocket(input({ ...{ useEarlySocket: false } }))
    const proof = FakeWebSocket.instances.at(-1)!
    proof.emit("open")
    proof.emit("message", { data: JSON.stringify({ kind: "client_connected", daemon_public_key: "kernel" }) })
    await pending
    const retained = claimEarlyRelaySocket(relay)
    retained?.close()
    proof.close()
    assert.notEqual(proof, early, "local discovery must not consume the terminal's warmed connection")
    assert.equal(retained, early as unknown as WebSocket)
  })
})

test("an unclaimed socket that errors or closes releases its slot and timer immediately", async t => {
  await fixture(async hint => {
    t.mock.timers.enable({ apis: ["setTimeout"] })
    hint.content = relay
    openEarlyRelaySocket()
    const first = FakeWebSocket.instances[0]!
    first.emit("error")
    assert.equal(claimEarlyRelaySocket(relay), null, "errored unclaimed socket is released immediately")
    t.mock.timers.tick(8_000)
    assert.equal(first.closes, 0, "released entry cleared its discard timer")

    // Re-warming opens a fresh socket instead of being blocked by the dead entry.
    openEarlyRelaySocket()
    const second = FakeWebSocket.instances[1]!
    assert.equal(FakeWebSocket.instances.length, 2)
    second.close()
    openEarlyRelaySocket()
    const third = FakeWebSocket.instances[2]!
    assert.equal(FakeWebSocket.instances.length, 3, "synchronously closed entry is also replaced on re-warm")
    assert.equal(claimEarlyRelaySocket(relay), third as unknown as WebSocket)
    third.close()
  })
})
