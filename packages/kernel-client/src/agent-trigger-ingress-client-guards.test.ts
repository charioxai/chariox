import assert from "node:assert/strict"
import test from "node:test"
import { EventEmitter } from "node:events"
import { createRelayKeypair } from "./browser-relay-crypto.js"
import {
  AgentTriggerIngressClient,
  isSecureRelayUrl,
  relayKeypairFromPrivateKey,
} from "./agent-trigger-ingress-client.js"

test("isSecureRelayUrl validates URL syntax and rejects credentials or empty wss hosts", () => {
  assert.equal(isSecureRelayUrl("wss://relay.chariox.com/ws"), true)
  assert.equal(isSecureRelayUrl("ws://127.0.0.1:43118"), true)
  assert.equal(isSecureRelayUrl("ws://localhost:43118"), true)
  assert.equal(isSecureRelayUrl("ws://[::1]:43118"), true)

  for (const bad of [
    "wss://",
    "wss://bad host/ws",
    "wss://user:pass@relay.chariox.com/ws",
    "ws://user@127.0.0.1:43118",
    "ws://relay.chariox.com/ws",
    "https://relay.chariox.com/ws",
    "" as string,
  ]) {
    assert.equal(isSecureRelayUrl(bad), false, `expected reject for ${JSON.stringify(bad)}`)
  }
})

test("relayKeypairFromPrivateKey rejects non-32-byte keys", async () => {
  await assert.rejects(relayKeypairFromPrivateKey(new Uint8Array(16)), /32 bytes/)
  await assert.rejects(relayKeypairFromPrivateKey(new Uint8Array(33)), /32 bytes/)
})

test("AgentTriggerIngressClient rejects closed read requests as agent offline instead of delivery unconfirmed", async () => {
  const peerKeys = await createRelayKeypair()
  const clientKeys = await createRelayKeypair()
  const fakeSocket = Object.assign(new EventEmitter(), {
    send(_payload: string, cb?: (err?: Error) => void) { cb?.() },
    terminate() {},
  })
  const Ctor = AgentTriggerIngressClient as unknown as new (
    socket: unknown,
    keypair: unknown,
    kernelId: string,
  ) => AgentTriggerIngressClient
  const client = new Ctor(fakeSocket, clientKeys, "k1")
  const internals = client as unknown as {
    message(frame: unknown): Promise<void>
    readonly pending: ReadonlyMap<string, unknown>
  }
  await internals.message({ kind: "client_connected", target: { daemon_id: "k1" }, daemon_public_key: peerKeys.publicKeyBase64 })
  // Primitive/null frames must be ignored cleanly.
  await internals.message(null)
  await internals.message([])

  // Array request must be rejected by send().
  await assert.rejects(client.send(Object.assign([], { InvokeAgentTrigger: {} })), /Only HTTP trigger invocation/)

  const readPromise = client.send({ ReadAgentTriggerHttpOptions: { trigger_id: "t1" } })
  const invokePromise = client.send({ InvokeAgentTrigger: { trigger_id: "t1" } })
  // Allow async encryption to enqueue both pending requests before closing.
  for (const end = Date.now() + 10_000; internals.pending.size < 2 && Date.now() < end;) await new Promise(resolve => setTimeout(resolve, 5))
  assert.equal(internals.pending.size, 2)
  await client.close()

  await assert.rejects(readPromise, /agent offline/)
  await assert.rejects(invokePromise, (err: Error & { statusCode?: number }) => err.statusCode === 502 && /delivery unconfirmed/.test(err.message))
})
