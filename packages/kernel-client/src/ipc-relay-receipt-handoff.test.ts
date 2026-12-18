import assert from "node:assert/strict"
import test from "node:test"
import { WebSocketServer } from "ws"

import { LocalIpcClient } from "./ipc.js"
import { createRelayKeypair, RelayClientIdentity } from "./relay-crypto.js"

function chunkFrame(id: number, payload: string): string {
  return JSON.stringify({
    kind: "transport_chunk",
    transfer_id: id,
    offset: 0,
    total_bytes: Buffer.byteLength(payload, "utf8"),
    payload,
  })
}

function checkpointFrame(id: number): string {
  return JSON.stringify({
    kind: "transport_chunk",
    transfer_id: id,
    offset: 0,
    total_bytes: 0,
    payload: "",
  })
}

test("MP-08/MP-10/MP-11: LocalIpcClient preserves FIFO receipts across async local-direct probe handoff", { timeout: 10_000 }, async t => {
  const daemon = new RelayClientIdentity(createRelayKeypair().privateKey)
  const identity = new RelayClientIdentity(createRelayKeypair().privateKey)
  const server = new WebSocketServer({ host: "127.0.0.1", port: 0 })
  await new Promise<void>(resolve => server.once("listening", resolve))
  const address = server.address()
  assert.ok(address && typeof address === "object")

  const expected: Array<[number, number]> = []
  const received: Array<[number, number]> = []
  let badReceipt: string | null = null
  let resolveAllAcked!: () => void
  const allAcked = new Promise<void>(resolve => { resolveAllAcked = resolve })

  server.on("connection", socket => {
    let nextId = 0
    const sendChunked = (payload: string) => {
      const id = ++nextId
      expected.push([id, Buffer.byteLength(payload, "utf8")])
      socket.send(chunkFrame(id, payload))
    }
    const sendCheckpoint = () => {
      const id = ++nextId
      expected.push([id, 0])
      socket.send(checkpointFrame(id))
    }

    socket.on("message", data => {
      const frame = JSON.parse(String(data))
      if (frame.kind === "transport_ack") {
        const pair: [number, number] = [frame.transfer_id, frame.offset]
        received.push(pair)
        const want = expected[received.length - 1]
        if (!want || want[0] !== pair[0] || want[1] !== pair[1]) {
          badReceipt = `expected=${JSON.stringify(want ?? null)} got=${JSON.stringify(pair)}`
          socket.close(1008, "bad transport receipt: order_or_offset_mismatch")
          resolveAllAcked()
          return
        }
        if (received.length === 3) resolveAllAcked()
        return
      }
      if (frame.kind === "client_connect") {
        const connected = JSON.stringify({
          kind: "client_connected",
          target: frame.target,
          daemon_public_key: daemon.publicKeyBase64,
        })
        sendChunked(connected)
        // Arrives while client awaits terminalLocalDirect.open(...) before finalizeOpen() attaches runtime listener.
        setTimeout(() => sendCheckpoint(), 15)
        return
      }
      if (frame.kind === "client_request") {
        const encrypted = daemon.encrypt(
          identity.publicKeyBase64,
          JSON.stringify({ Sessions: { sessions: [] } }),
        )
        sendChunked(JSON.stringify({
          kind: "client_response",
          request_id: frame.request_id,
          error: null,
          encrypted_response: encrypted,
        }))
      }
    })
  })

  const client = new LocalIpcClient(`ws://127.0.0.1:${address.port}`, {
    relayAuthToken: "fixture-token",
    targetDaemonId: "kernel",
    relayIdentity: identity,
    controlResponseStallMs: 1_000,
    controlRequestRetryDeadlineMs: 2_000,
    kernelPingIntervalMs: 60_000,
    reconnectJitterMs: 0,
  })
  // Inject a delayed local-direct probe returning null so the relay socket stays active after the async gap.
  ;(client as unknown as {
    terminalLocalDirect: {
      open: () => Promise<null>
      setIceServers: () => void
      stageRemoteInBackground: () => void
      isLocal: () => boolean
      hasStaged: () => boolean
      close: () => void
    }
  }).terminalLocalDirect = {
    open: () => new Promise<null>(resolve => setTimeout(() => resolve(null), 60)),
    setIceServers: () => {},
    stageRemoteInBackground: () => {},
    isLocal: () => false,
    hasStaged: () => false,
    close: () => {},
  }

  t.after(async () => {
    client.destroy()
    for (const socket of server.clients) socket.terminate()
    await new Promise<void>(resolve => server.close(() => resolve()))
  })

  const reply = await client.send({ ListSessions: null })
  assert.deepEqual(reply, { Sessions: { sessions: [] } })
  await allAcked
  assert.equal(badReceipt, null)
  assert.deepEqual(received, expected)
})

test("MP-08/MP-10/MP-11: LocalIpcClient preserves FIFO receipts across replacement relay socket adoption", { timeout: 10_000 }, async t => {
  const daemon = new RelayClientIdentity(createRelayKeypair().privateKey)
  const identity = new RelayClientIdentity(createRelayKeypair().privateKey)
  const server = new WebSocketServer({ host: "127.0.0.1", port: 0 })
  await new Promise<void>(resolve => server.once("listening", resolve))
  const address = server.address()
  assert.ok(address && typeof address === "object")

  const expected: Array<[number, number]> = []
  const received: Array<[number, number]> = []
  let badReceipt: string | null = null
  let resolveAllAcked!: () => void
  const allAcked = new Promise<void>(resolve => { resolveAllAcked = resolve })

  server.on("connection", socket => {
    let nextId = 0
    const sendChunked = (payload: string) => {
      const id = ++nextId
      expected.push([id, Buffer.byteLength(payload, "utf8")])
      socket.send(chunkFrame(id, payload))
    }
    const sendCheckpoint = () => {
      const id = ++nextId
      expected.push([id, 0])
      socket.send(checkpointFrame(id))
    }

    socket.on("message", data => {
      const frame = JSON.parse(String(data))
      if (frame.kind === "transport_ack") {
        const pair: [number, number] = [frame.transfer_id, frame.offset]
        received.push(pair)
        const want = expected[received.length - 1]
        if (!want || want[0] !== pair[0] || want[1] !== pair[1]) {
          badReceipt = `expected=${JSON.stringify(want ?? null)} got=${JSON.stringify(pair)}`
          socket.close(1008, "bad transport receipt: order_or_offset_mismatch")
          resolveAllAcked()
          return
        }
        if (received.length === 3) resolveAllAcked()
        return
      }
      if (frame.kind === "client_connect") {
        const connected = JSON.stringify({
          kind: "client_connected",
          target: frame.target,
          daemon_public_key: daemon.publicKeyBase64,
        })
        // Send checkpoint back-to-back with client_connected so it arrives in the microtask gap
        // between openAuthenticatedRelayReplacement cleanup() and adoptReplacementRelaySocket().
        sendChunked(connected)
        sendCheckpoint()
        return
      }
      if (frame.kind === "client_request") {
        const encrypted = daemon.encrypt(
          identity.publicKeyBase64,
          JSON.stringify({ Sessions: { sessions: [] } }),
        )
        sendChunked(JSON.stringify({
          kind: "client_response",
          request_id: frame.request_id,
          error: null,
          encrypted_response: encrypted,
        }))
      }
    })
  })

  const client = new LocalIpcClient(`ws://127.0.0.1:${address.port}`, {
    relayAuthToken: "fixture-token",
    targetDaemonId: "kernel",
    relayIdentity: identity,
    controlResponseStallMs: 1_000,
    controlRequestRetryDeadlineMs: 2_000,
    kernelPingIntervalMs: 60_000,
    reconnectJitterMs: 0,
  })
  t.after(async () => {
    client.destroy()
    for (const socket of server.clients) socket.terminate()
    await new Promise<void>(resolve => server.close(() => resolve()))
  })

  const fakeDirect = {
    readyState: 1,
    terminate: () => {},
    close: () => {},
    on: () => {},
    once: () => {},
    off: () => {},
  }
  const internal = client as unknown as {
    setWebSocket: (lane: "control", socket: unknown) => void
    setRelayDaemonPublicKey: (lane: "control", key: string) => void
    voluntaryDemoteToRelay: (socket: unknown) => Promise<void>
  }
  internal.setWebSocket("control", fakeDirect)
  internal.setRelayDaemonPublicKey("control", daemon.publicKeyBase64)

  await internal.voluntaryDemoteToRelay(fakeDirect)
  const reply = await client.send({ ListSessions: null })
  assert.deepEqual(reply, { Sessions: { sessions: [] } })
  await allAcked
  assert.equal(badReceipt, null)
  assert.deepEqual(received, expected)
})
