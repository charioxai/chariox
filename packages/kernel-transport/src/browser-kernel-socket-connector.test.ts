// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
import assert from "node:assert/strict"
import test from "node:test"

import {
  attachConnectedBrowserKernelWebSocket,
  openBrowserKernelWebSocket,
  type BrowserKernelSocketLog,
  type OpenBrowserKernelWebSocketInput,
} from "./browser-kernel-socket-connector.js"
import { notePageNetworkProgress, pageNetworkProgressAt } from "./page-network-progress.js"

test("browser kernel socket connector logs redacted relay URL on connect", async () => {
  await withFakeWebSocket(async () => {
    const logs: TransportLog[] = []
    const socketPromise = openBrowserKernelWebSocket(input({
      relayUrl: "wss://relay.example/socket?token=secret",
      logTransport: logTransport(logs),
    }))
    const socket = FakeWebSocket.instances[0]!

    socket.emit("open", {})
    assert.deepEqual(JSON.parse(socket.sent[0] ?? "{}"), {
      kind: "client_connect",
      auth_token: "relay-token",
      target: { daemon_id: "daemon-1" },
    })
    socket.emit("message", {
      data: JSON.stringify({
        kind: "client_connected",
        daemon_public_key: "daemon-public-key",
      }),
    })

    assert.equal(await socketPromise, socket)
    assert.equal(logs[0]?.event, "relay_websocket_connected")
    assert.equal(logs.find(log => log.event === "relay_websocket_connect_failed" || log.event === "relay_websocket_connected")?.fields.relayUrl, "wss://relay.example/socket")
  })
})

test("browser kernel socket connector logs redacted relay URL on connect failure", async () => {
  await withFakeWebSocket(async () => {
    const logs: TransportLog[] = []
    const socketPromise = openBrowserKernelWebSocket(input({
      relayUrl: "wss://relay.example/socket?token=secret",
      logTransport: logTransport(logs),
    }))
    const socket = FakeWebSocket.instances[0]!

    socket.emit("message", { data: "not-json" })

    await assert.rejects(socketPromise, /relay handshake returned invalid JSON/)
    assert.equal(socket.readyState, WebSocket.CLOSED)
    assert.equal(logs.find(log => log.event === "relay_websocket_connect_failed")?.event, "relay_websocket_connect_failed")
    assert.equal(logs.find(log => log.event === "relay_websocket_connect_failed" || log.event === "relay_websocket_connected")?.fields.relayUrl, "wss://relay.example/socket")
    assert.equal(logs.find(log => log.event === "relay_websocket_connect_failed")?.fields.message, "relay handshake returned invalid JSON")
  })
})

test("browser kernel socket connector rejects malformed connected handshake frames", async () => {
  await withFakeWebSocket(async () => {
    const logs: TransportLog[] = []
    const socketPromise = openBrowserKernelWebSocket(input({
      logTransport: logTransport(logs),
    }))
    const socket = FakeWebSocket.instances[0]!

    socket.emit("message", {
      data: JSON.stringify({
        kind: "client_connected",
        daemon_public_key: 42,
      }),
    })

    await assert.rejects(socketPromise, /relay handshake did not include daemon public key/)
    assert.equal(socket.readyState, WebSocket.CLOSED)
    assert.equal(logs.find(log => log.event === "relay_websocket_connect_failed")?.event, "relay_websocket_connect_failed")
    assert.equal(logs.find(log => log.event === "relay_websocket_connect_failed")?.fields.message, "relay handshake did not include daemon public key")
  })
})

test("browser kernel socket connector rejects malformed close handshake frames", async () => {
  await withFakeWebSocket(async () => {
    const logs: TransportLog[] = []
    const socketPromise = openBrowserKernelWebSocket(input({
      logTransport: logTransport(logs),
    }))
    const socket = FakeWebSocket.instances[0]!

    socket.emit("message", {
      data: JSON.stringify({
        kind: "close",
        reason: 42,
      }),
    })

    await assert.rejects(socketPromise, /relay handshake close frame was invalid/)
    assert.equal(socket.readyState, WebSocket.CLOSED)
    assert.equal(logs.find(log => log.event === "relay_websocket_connect_failed")?.event, "relay_websocket_connect_failed")
    assert.equal(logs.find(log => log.event === "relay_websocket_connect_failed")?.fields.message, "relay handshake close frame was invalid")
  })
})

test("browser kernel socket connector times out stalled handshakes", async () => {
  await withFakeWebSocket(async () => {
    const logs: TransportLog[] = []
    let settledCount = 0
    const socketPromise = openBrowserKernelWebSocket(input({
      relayUrl: "wss://relay.example/socket?token=secret",
      handshakeTimeoutMs: 1,
      logTransport: logTransport(logs),
      onSettled: () => {
        settledCount += 1
      },
    }))
    const socket = FakeWebSocket.instances[0]!

    await assert.rejects(socketPromise, /relay handshake timed out after 1ms/)
    assert.equal(socket.readyState, WebSocket.CLOSED)
    assert.equal(settledCount, 1)
    assert.equal(logs.find(log => log.event === "relay_websocket_connect_failed")?.event, "relay_websocket_connect_failed")
    assert.equal(logs.find(log => log.event === "relay_websocket_connect_failed" || log.event === "relay_websocket_connected")?.fields.relayUrl, "wss://relay.example/socket")
    assert.equal(logs.find(log => log.event === "relay_websocket_connect_failed")?.fields.message, "relay handshake timed out after 1ms")
  })
})

test("browser kernel socket connector reports runtime socket loss once", async () => {
  await withFakeWebSocket(async () => {
    const closes: Array<{ message: string; readyState?: number; code?: number }> = []
    const socketPromise = openBrowserKernelWebSocket(input({
      onClosed: (_socket, message, diagnostic) => {
        closes.push({
          message,
          readyState: diagnostic.readyState,
          code: diagnostic.code,
        })
      },
    }))
    const socket = FakeWebSocket.instances[0]!

    socket.emit("open", {})
    socket.emit("message", {
      data: JSON.stringify({
        kind: "client_connected",
        daemon_public_key: "daemon-public-key",
      }),
    })
    await socketPromise

    socket.emit("error", {})
    socket.emit("close", { code: 1006, reason: "abnormal" })

    assert.deepEqual(closes, [{
      message: "kernel websocket error",
      readyState: WebSocket.OPEN,
      code: undefined,
    }])
  })
})

type TransportLog = {
  readonly level: string
  readonly event: string
  readonly fields: Record<string, unknown>
}

function input(overrides: Partial<OpenBrowserKernelWebSocketInput> = {}): OpenBrowserKernelWebSocketInput {
  return {
    lane: "control",
    relayUrl: "wss://relay.example/socket",
    relayToken: "relay-token",
    target: { daemon_id: "daemon-1" },
    attempt: 1,
    targetForLogs: { daemon_id: "daemon-1" },
    logTransport: () => {},
    onSettled: () => {},
    onConnected: () => {},
    onMessage: () => {},
    onClosed: () => {},
    ...overrides,
  }
}

function logTransport(logs: TransportLog[]): BrowserKernelSocketLog {
  return (level, event, fields) => {
    logs.push({ level, event, fields })
  }
}

async function withFakeWebSocket(run: () => Promise<void>): Promise<void> {
  const original = globalThis.WebSocket
  FakeWebSocket.instances.length = 0
  globalThis.WebSocket = FakeWebSocket as unknown as typeof WebSocket
  try {
    await run()
  } finally {
    globalThis.WebSocket = original
  }
}

class FakeWebSocket {
  static readonly CONNECTING = 0
  static readonly OPEN = 1
  static readonly CLOSED = 3
  static readonly instances: FakeWebSocket[] = []

  readonly url: string
  readonly sent: string[] = []
  readyState: number = WebSocket.CONNECTING
  private readonly handlers = new Map<string, Set<(event: unknown) => void>>()

  binaryType = "blob"

  constructor(url: string, readonly protocols?: string | string[]) {
    this.url = url
    FakeWebSocket.instances.push(this)
  }

  addEventListener(type: string, handler: (event: unknown) => void): void {
    const handlers = this.handlers.get(type) ?? new Set<(event: unknown) => void>()
    handlers.add(handler)
    this.handlers.set(type, handlers)
  }

  removeEventListener(type: string, handler: (event: unknown) => void): void {
    this.handlers.get(type)?.delete(handler)
  }

  send(payload: string): void {
    this.sent.push(payload)
  }

  close(): void {
    this.readyState = WebSocket.CLOSED
  }

  emit(type: string, event: unknown): void {
    if (type === "open") {
      this.readyState = WebSocket.OPEN
    }
    // Match DOM dispatch: listeners installed during an event see later events.
    for (const handler of [...(this.handlers.get(type) ?? [])]) {
      handler(event)
    }
  }
}

test("connector acknowledges chunks-v2 before completing handshake", async () => {
  await withFakeWebSocket(async () => {
    const promise=openBrowserKernelWebSocket(input({}))
    const socket=FakeWebSocket.instances[0]!
    socket.emit("open",{})
    const payload=JSON.stringify({kind:"client_connected",daemon_public_key:"daemon-public-key"})
    socket.emit("message",{data:JSON.stringify({kind:"transport_chunk",transfer_id:1,offset:0,total_bytes:payload.length,payload})})
    assert.equal(await promise,socket)
    assert.deepEqual(JSON.parse(socket.sent[1]!),{kind:"transport_ack",transfer_id:1,offset:payload.length})
  })
})

test('535 connector negotiates existing relay96 opaque delivery on the authenticated socket',async()=>{
 await withFakeWebSocket(async()=>{
  const seen:unknown[]=[],p=openBrowserKernelWebSocket(input({onMessage:data=>seen.push(data)})),s=FakeWebSocket.instances[0]!;
  s.emit('open',{});s.emit('message',{data:JSON.stringify({kind:'client_connected',daemon_public_key:'daemon-public-key'})});await p;
  assert.deepEqual(s.protocols,['chariox-relay-binary-v98','chariox-relay-binary-v96']);assert.equal(s.binaryType,'arraybuffer');
  const header=new TextEncoder().encode(JSON.stringify({kind:'client_event',subscription_id:'display',event_id:1,sender_public_key:'key',nonce:'AAAAAAAAAAAAAAAA'})),b=new Uint8Array(8+header.length+16);b.set(new TextEncoder().encode('CXR1'));new DataView(b.buffer).setUint32(4,header.length);b.set(header,8);s.emit('message',{data:b.buffer});
  const frame=seen[0] as {subscription_id:string;encrypted_event:{ciphertext:Uint8Array}};
  assert.equal(frame.subscription_id,'display');assert(frame.encrypted_event.ciphertext instanceof Uint8Array);
 });
});

// start the span before local framing/decryption.
test("connector timestamps the runtime socket message", async () => {
  await withFakeWebSocket(async () => {
    const received: number[] = []
    const opened = openBrowserKernelWebSocket(input({onMessage: (_data, at) => {received.push(at!)}}))
    const socket = FakeWebSocket.instances[0]!
    socket.emit("open", {})
    socket.emit("message", {data: JSON.stringify({kind: "client_connected", daemon_public_key: "kernel"})})
    await opened
    const before = performance.timeOrigin + performance.now()
    socket.emit("message", {data: JSON.stringify({kind: "client_event"})})
    assert.equal(received.length, 1)
    assert(received[0]! >= before && received[0]! <= performance.timeOrigin + performance.now())
    socket.close()
  })
})

test("keeps the actual per-socket close code after an earlier error", async () => {
  await withFakeWebSocket(async () => {
    const logs: TransportLog[] = []
    const promise = openBrowserKernelWebSocket(input({ logTransport: logTransport(logs) }))
    const socket = FakeWebSocket.instances[0]!
    socket.emit("open", {})
    socket.emit("message", { data: JSON.stringify({ kind: "client_connected", daemon_public_key: "key" }) })
    await promise
    socket.emit("error", {})
    socket.emit("close", { code: 1006, reason: "", wasClean: false })
    const closed = logs.find((log) => log.event === "relay_websocket_close_observed")
    assert.ok(closed)
    assert.equal(closed.fields.code, 1006)
    assert.equal(closed.fields.lane, "control")
    assert.equal(closed.fields.closeInitiator, "peer_or_network")
    assert.equal(typeof closed.fields.socketId, "string")
  })
})

// uxfix2 (Defect 4): a kernel that is offline is retried for as long as it is down; the console must not get one warning per retry.
test("browser kernel socket connector warns once for a down kernel, then summarizes at a lower level", async () => {
  await withFakeWebSocket(async () => {
    const logs: TransportLog[] = []
    const target = { daemon_id: "daemon-down" }
    const down = async (attempt: number) => {
      const pending = openBrowserKernelWebSocket(input({ attempt, target, targetForLogs: target, logTransport: logTransport(logs) }))
      FakeWebSocket.instances.at(-1)!.emit("message", { data: "not-json" })
      await assert.rejects(pending, /relay handshake returned invalid JSON/)
    }
    for (let attempt = 1; attempt <= 34; attempt++) await down(attempt)
    const failures = logs.filter(log => log.event === "relay_websocket_connect_failed")
    assert.equal(failures.length, 34, "every failure is still recorded for the trace")
    assert.equal(failures.filter(log => log.level === "warn").length, 1, "only the first failure warns")
    assert.equal(failures[0]!.level, "warn")
    const summaries = logs.filter(log => log.event === "relay_websocket_connect_still_failing")
    assert.ok(summaries.length >= 1 && summaries.every(log => log.level === "info"), "a summary, not a warning")
    assert.ok(summaries.length < 5, "a handful of summary lines, not one per retry")
    const connecting = openBrowserKernelWebSocket(input({ attempt: 35, target, targetForLogs: target, logTransport: logTransport(logs) }))
    const socket = FakeWebSocket.instances.at(-1)!
    socket.emit("message", { data: JSON.stringify({ kind: "client_connected", daemon_public_key: "daemon-public-key" }) })
    await connecting
    const recovered = logs.find(log => log.event === "relay_websocket_connect_recovered")
    assert.equal(recovered?.level, "info")
    assert.equal(recovered?.fields.failures, 34)
    // The next outage warns again.
    const again = openBrowserKernelWebSocket(input({ attempt: 36, target, targetForLogs: target, logTransport: logTransport(logs) }))
    FakeWebSocket.instances.at(-1)!.emit("message", { data: "not-json" })
    await assert.rejects(again)
    assert.equal(logs.filter(log => log.event === "relay_websocket_connect_failed" && log.level === "warn").length, 2)
  })
})

test("attachConnectedBrowserKernelWebSocket timestamps direct messages and records transfer frame bytes", async () => {
  await withFakeWebSocket(async () => {
    const received: number[] = []
    const socket = new FakeWebSocket("wss://direct.local")
    notePageNetworkProgress(-Infinity)
    attachConnectedBrowserKernelWebSocket(socket as unknown as WebSocket, "kernel-key", {
      onConnected: () => {},
      onSettled: () => {},
      onMessage: (_data, at) => { received.push(at!) },
      onClosed: () => {},
    })
    const before = performance.timeOrigin + performance.now()
    socket.emit("message", { data: "x".repeat(2048) })
    assert.equal(received.length, 1)
    assert.ok(received[0]! >= before && received[0]! <= performance.timeOrigin + performance.now())
    assert.ok(pageNetworkProgressAt() > -Infinity, "direct large frames advance page network progress")
  })
})

test("openBrowserKernelWebSocket does not arm handshakeTimeout when synchronous early-socket send fails", async t => {
  t.mock.timers.enable({ apis: ["setTimeout"] })
  await withFakeWebSocket(async () => {
    class ThrowingOpenSocket extends FakeWebSocket {
      constructor(url: string, protocols?: string | string[]) {
        super(url, protocols)
        this.readyState = FakeWebSocket.OPEN
      }
      override send(): void { throw new Error("early_send_failed") }
    }
    const previous = globalThis.WebSocket
    ;(globalThis as unknown as { WebSocket: unknown }).WebSocket = ThrowingOpenSocket
    try {
      await assert.rejects(
        openBrowserKernelWebSocket(input({ handshakeTimeoutMs: 60_000 })),
        /early_send_failed/,
      )
      // Advancing past handshakeTimeoutMs must not fire a leaked timeout callback.
      t.mock.timers.tick(60_000)
    } finally {
      ;(globalThis as unknown as { WebSocket: unknown }).WebSocket = previous
    }
  })
})
