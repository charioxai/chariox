import test from "node:test"
import assert from "node:assert/strict"
import { WebSocketServer, type WebSocket as ServerSocket } from "ws"
import { AgentTriggerVisitorClient, VisitorMessageUnconfirmed, VisitorRequestRefused, type VisitorTicket } from "./agent-trigger-visitor-client.js"
import { createRelayKeypair, decryptRelayPayload, encryptRelayPayload, relayPublicKeyThumbprint, type EncryptedRelayPayload } from "./browser-relay-crypto.js"

type Frame = { kind: string; auth_token?: string; request_id: string; encrypted_request: EncryptedRelayPayload }
type Answer = (request: Record<string, unknown>, socket: ServerSocket) => unknown

/** A relay and the machine behind it. `answer` returns the machine's answer, or undefined when none comes. */
async function machine(answer: Answer, announced = "kernel") {
  const keys = await createRelayKeypair(), seen: Array<{ token: string; request?: Record<string, unknown>; key?: string }> = []
  const server = new WebSocketServer({ host: "127.0.0.1", port: 0 })
  await new Promise(resolve => server.once("listening", resolve))
  server.on("connection", socket => {
    let token = ""
    socket.on("message", async data => {
      const frame = JSON.parse(String(data)) as Frame
      if (frame.kind === "client_connect") {
        token = frame.auth_token!; seen.push({ token })
        socket.send(JSON.stringify({ kind: "client_connected", target: { daemon_id: announced }, daemon_public_key: keys.publicKeyBase64 }))
        return
      }
      const key = frame.encrypted_request.sender_public_key
      const { request } = JSON.parse(await decryptRelayPayload(keys.privateKey, frame.encrypted_request)) as { request: Record<string, unknown> }
      seen.push({ token, request, key })
      const value = answer(request, socket)
      if (value === undefined) return
      const refused = value instanceof Error
      socket.send(JSON.stringify({ kind: "client_response", request_id: frame.request_id, error: refused ? { code: value.message } : null,
        encrypted_response: refused ? null : (await encryptRelayPayload(key, JSON.stringify(value), keys)).payload }))
    })
  })
  const url = `ws://127.0.0.1:${(server.address() as { port: number }).port}`
  const thumbprints: string[] = []
  let lifetime = 300_000
  const client = new AgentTriggerVisitorClient(async (thumbprint): Promise<VisitorTicket> => {
    thumbprints.push(thumbprint)
    return { relayUrl: url, relayToken: `ticket-${thumbprints.length}`, relayTokenExpiresAt: new Date(Date.now() + lifetime).toISOString(), kernelId: "kernel", sessionId: "session", triggerId: "trigger" }
  })
  return { client, seen, thumbprints, ticketsLast: (ms: number) => { lifetime = ms },
    close: async () => { client.close(); for (const socket of server.clients) socket.terminate(); await new Promise(resolve => server.close(resolve)) } }
}
const requests = (seen: Array<{ request?: object }>) => seen.filter(item => item.request).length

test("a visitor's requests go over one connection, with its own key and the address of the ticket", async () => {
  const m = await machine(request => ({ Read: request.Read }))
  try {
    const read = () => m.client.read(address => ({ Read: address }))
    assert.deepEqual(await Promise.all([read(), read()]), Array(2).fill({ Read: { session_id: "session", trigger_id: "trigger" } }))
    await read()
    assert.equal(m.thumbprints.length, 1, "one ticket, one connection")
    const keys = new Set(m.seen.flatMap(item => item.key ?? []))
    assert.equal(keys.size, 1); assert.equal(await relayPublicKeyThumbprint([...keys][0]!), m.thumbprints[0], "the ticket is for the key that sends")
  } finally { await m.close() }
})

test("a message goes out once: a broken connection leaves it unconfirmed, and only a read is asked again", async () => {
  const m = await machine((request, socket) => { if (requests(m.seen) === 1 || request.Send) { socket.terminate(); return undefined } return { ok: true } })
  try {
    assert.deepEqual(await m.client.read(() => ({ Read: {} })), { ok: true })
    assert.equal(requests(m.seen), 2, "the read was repeated over a new connection")
    await assert.rejects(m.client.send(() => ({ Send: {} })), VisitorMessageUnconfirmed)
    assert.equal(requests(m.seen), 3, "the message was not")
    assert.deepEqual(await m.client.read(() => ({ Read: {} })), { ok: true })
    assert.equal(new Set(m.thumbprints).size, 1, "the browser keeps its key")
  } finally { await m.close() }
})

test("a refusal, from the relay or from the machine itself, is not asked again and tells no detail", async () => {
  const m = await machine(request => request.Machine ? { Error: { code: "visitor_request_refused", message: "internal detail" } } : Error("relay_refused"))
  try {
    for (const [name, code] of [["Machine", "visitor_request_refused"], ["Relay", "relay_refused"]] as const) {
      const before = requests(m.seen)
      await assert.rejects(m.client.read(() => ({ [name]: {} })), (error: unknown) => error instanceof VisitorRequestRefused && error.code === code && !error.message.includes("detail"))
      assert.equal(requests(m.seen), before + 1)
    }
  } finally { await m.close() }
})

test("a ticket that is about to end is renewed before the next request", async () => {
  const m = await machine(() => ({ ok: true }))
  try {
    m.ticketsLast(20_000)
    await m.client.read(() => ({ Read: {} }))
    m.ticketsLast(300_000)
    await m.client.read(() => ({ Read: {} })); await m.client.read(() => ({ Read: {} }))
    assert.deepEqual(m.seen.filter(item => item.request).map(item => item.token), ["ticket-1", "ticket-2", "ticket-2"])
  } finally { await m.close() }
})

test("another machine, a plain relay on another host and an ended ticket get no request", async () => {
  const other = await machine(() => ({ ok: true }), "another")
  try {
    await assert.rejects(other.client.read(() => ({ Read: {} })), /cannot be reached/)
    assert.equal(requests(other.seen), 0)
  } finally { await other.close() }
  for (const change of [{ relayUrl: "ws://relay.example" }, { relayTokenExpiresAt: new Date(Date.now() - 1).toISOString() }, { relayTokenExpiresAt: "never" }]) {
    const client = new AgentTriggerVisitorClient(async () => ({ relayUrl: "ws://127.0.0.1:9", relayToken: "t", relayTokenExpiresAt: new Date(Date.now() + 60_000).toISOString(), kernelId: "kernel", sessionId: "s", triggerId: "t", ...change }))
    await assert.rejects(client.send(() => ({ Send: {} })), /cannot be reached/)
  }
})
