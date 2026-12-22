// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
import { integratedProtocolVersion } from "./integrated-protocol-version.js"
import assert from "node:assert/strict"
import test from "node:test"
import { BrowserKernelClient, type KernelEvent } from "./browser-kernel-client.js"
import { kernelAccessRequestMinimum } from "./kernel-access-protocol.js"
import { BrowserKernelRequestSender, type BrowserKernelRequestOptions } from "./browser-kernel-request-sender.js"

const emit = (client: BrowserKernelClient, event: KernelEvent) =>
  (client as unknown as { emitKernelEvent: (event: KernelEvent) => void }).emitKernelEvent(event)
const bootstrap = { relayUrl: "wss://relay.example/socket", relayToken: "fixture", relayTokenExpiresAt: "2999-01-01T00:00:00.000Z",
  target: { kernelRef: "k", daemonId: "k", status: "online", localDaemonProtocolVersion: integratedProtocolVersion } }

test("mapped KA request gates cover access412, window sudo493 and external sudo415", () => {
  assert.equal(kernelAccessRequestMinimum({ ListKernelAccessGrants: {} }), 412)
  assert.equal(kernelAccessRequestMinimum({ RevokeKernelAccessGrant: { grant_id: null } }), 412)
  assert.equal(kernelAccessRequestMinimum({ SubmitPrompt: { prompt: " /sudo do this" } }), integratedProtocolVersion)
  assert.equal(kernelAccessRequestMinimum({ SubmitPrompts: { prompts: [{ prompt: "/sudo\ndo this" }] } }), integratedProtocolVersion)
  assert.equal(kernelAccessRequestMinimum({ RequestKernelSudo: {} }), 415)
  assert.equal(kernelAccessRequestMinimum({ SubmitPrompt: { prompt: "/sudoku" } }), null)
  assert.equal(kernelAccessRequestMinimum({ GetSessionState: {} }), null)
})

test("both browser send paths refuse old KA protocols before connecting and recheck at dispatch", async () => {
  const client = new BrowserKernelClient(bootstrap)
  let version: number | undefined = 411
  Object.defineProperty(client, "localDaemonProtocolVersion", { get: () => version })
  const sender = (client as unknown as { requestSender: { send: unknown; sendTracked: unknown } }).requestSender
  let writes = 0
  let callerGuards = 0
  const write = async (_request: unknown, options: BrowserKernelRequestOptions) => {
    version = 411 // A reconnect/bootstrap refresh changed the kernel capability.
    options.beforeSend?.({ connectionId: "new", target: { daemon_id: "k" } })
    writes++
    return { ok: true }
  }
  sender.send = write
  sender.sendTracked = write
  for (const send of [client.send.bind(client), client.sendWithRelayTarget.bind(client)]) {
    version = 411
    await assert.rejects(send({ ListKernelAccessGrants: {} }), /protocol 412.*Upgrade/)
    version = 415
    emit(client, { event: "passkey_prompts_changed", prompts: [] })
    await assert.rejects(send({ ListKernelAccessGrants: {} }, { beforeSend: () => { callerGuards++ } }), /protocol 412.*Upgrade/)
  }
  assert.equal(writes, 0)
  assert.equal(callerGuards, 0)
  version = 415
  emit(client, { event: "passkey_prompts_changed", prompts: [] })
  sender.send = async (_request: unknown, options: BrowserKernelRequestOptions) => {
    options.beforeSend?.({ connectionId: "current", target: { daemon_id: "k" } })
    return { ok: true }
  }
  assert.deepEqual(await client.send({ ListKernelAccessGrants: {} }, { beforeSend: () => { callerGuards++ } }), { ok: true })
  assert.equal(callerGuards, 1)
  await client.close()
})


test("a feed-less416 connection refuses KA dispatch; target/version fence observed support", async () => {
  const client = new BrowserKernelClient({ ...bootstrap, target: { ...bootstrap.target, localDaemonProtocolVersion: 416 } })
  const sender = (client as unknown as { requestSender: { send: unknown; sendTracked: unknown } }).requestSender
  let writes = 0
  sender.send = sender.sendTracked = async (_request: unknown, options: BrowserKernelRequestOptions) => {
    options.beforeSend?.({ connectionId: "current", target: { daemon_id: "k" } })
    writes++
    return { ok: true }
  }
  assert.equal(client.passkeyPopupsAvailable, false)
  for (const send of [client.send.bind(client), client.sendWithRelayTarget.bind(client)]) {
    for (const request of [{ ListKernelAccessGrants: {} }, { RevokeKernelAccessGrant: { grant_id: null } }, { RequestKernelSudo: {} }, { SubmitPrompt: { prompt: "/sudo hello" } }]) {
      await assert.rejects(send(request), /[Uu]pgrade.*reconnect/)
    }
  }
  assert.equal(writes, 0)
  emit(client, { event: "passkey_prompts_changed", prompts: [] })
  assert.equal(client.passkeyPopupsAvailable, true)
  await client.send({ ListKernelAccessGrants: {} })
  assert.equal(writes, 1)
  emit(client, { event: "transport_closed", message: "reconnecting" })
  assert.equal(client.passkeyPopupsAvailable, true, "a transport loss does not unlearn the same kernel's capability")
  Object.defineProperty(client, "safeRelayTarget", { value: () => ({ daemon_id: "replacement" }) })
  assert.equal(client.passkeyPopupsAvailable, false)
  await assert.rejects(client.send({ ListKernelAccessGrants: {} }), /[Uu]pgrade.*reconnect/)
  assert.equal(writes, 1)
  await client.close()
  assert.equal(client.passkeyPopupsAvailable, false)
})


test("a card is answered without the passkey feed, as a ringing call on a page loaded while the device is locked", async () => {
  const client = new BrowserKernelClient(bootstrap)
  const sender = (client as unknown as { requestSender: { send: unknown; sendTracked: unknown } }).requestSender
  let sent: string[] = []
  sender.send = sender.sendTracked = async (request: { RespondToInteraction: { choice_id: string } }, options: BrowserKernelRequestOptions) => {
    options.beforeSend?.({ connectionId: "current", target: { daemon_id: "k" } })
    sent.push(request.RespondToInteraction.choice_id)
    return { ok: true }
  }
  const answers = ["answer", "decline", "agent_answers"]
  const answerAll = async () => {
    sent = []
    for (const send of [client.send.bind(client), client.sendWithRelayTarget.bind(client)]) {
      for (const choice_id of answers) await send({ RespondToInteraction: { session_id: "kernel-access", interaction_id: "call-ring-1", choice_id, custom_reply: null } })
      await assert.rejects(send({ ListKernelAccessGrants: {} }), /Wait for the passkey feed/, "a request without a card still waits for the feed")
    }
    assert.deepEqual(sent, [...answers, ...answers])
  }
  assert.equal(client.passkeyPopupsAvailable, false)
  await answerAll()
  // Signing in again forgets the feed; a locked screen does not get it back.
  emit(client, { event: "passkey_prompts_changed", prompts: [] })
  assert.equal(client.passkeyPopupsAvailable, true)
  await client.recoverAfterAuthentication().catch(() => {})
  assert.equal(client.passkeyPopupsAvailable, false)
  await answerAll()
  await client.close()
})

test("a sent KA command replays and settles before the event feed resubscribes", async () => {
  const client = new BrowserKernelClient(bootstrap)
  const pending = (client as unknown as { pendingRequests: import("./browser-kernel-request-correlation.js").BrowserKernelRequestCorrelation }).pendingRequests
  const envelopes: unknown[] = []
  let frames = 0
  let ids = 0
  const sender = new BrowserKernelRequestSender({
    ensureControlSocket: async () => ({ readyState: WebSocket.OPEN, send: () => { frames++ } }) as unknown as WebSocket,
    controlDaemonPublicKey: () => "fixture",
    requireRelayTarget: () => ({ daemon_id: "k" }),
    supportsCommandEnvelope: () => true,
    pendingRequests: pending,
    logTransport: () => {},
    requestId: () => `fixture-request-${++ids}`,
    encryptRelayPayload: async (_key, plaintext) => {
      envelopes.push(JSON.parse(plaintext))
      return { keypair: { privateKey: {} as CryptoKey, publicKeyBase64: "fixture" },
        payload: { sender_public_key: "fixture", nonce: "fixture", ciphertext: "fixture" } }
    },
  })
  Object.defineProperty(client, "requestSender", { value: sender })
  try {
    emit(client, { event: "passkey_prompts_changed", prompts: [] })
    const response = client.send({ RevokeKernelAccessGrant: { grant_id: null } })
    for (let i = 0; i < 100 && frames === 0; i++) await new Promise(resolve => setImmediate(resolve))
    assert.equal(frames, 1)
    emit(client, { event: "transport_closed", message: "event lane lost" })
    assert.equal(await sender.replayPendingControlRequests(), 1)
    assert.equal(frames, 2)
    assert.equal(envelopes.length,1,"replay reuses the original encrypted command, without allocating a new request")
    assert.equal(ids,1)
    const rebound = pending.take("fixture-request-1")!
    assert.ok(rebound)
    rebound.resolve({ KernelAccessGrantRevoked: { count: 1 } })
    assert.deepEqual(await response, { KernelAccessGrantRevoked: { count: 1 } })
    assert.equal(pending.count(), 0)
  } finally { await client.close() }
})

test("both browser send paths never retry sudo on a timeout even when requested", async () => {
  const client = new BrowserKernelClient(bootstrap)
  emit(client, { event: "passkey_prompts_changed", prompts: [] })
  const sender = (client as unknown as { requestSender: { send: unknown; sendTracked: unknown } }).requestSender
  let sends = 0
  sender.send = sender.sendTracked = async () => { sends++; throw new Error("kernel request timed out") }
  try {
    for (const send of [client.send.bind(client), client.sendWithRelayTarget.bind(client)]) {
      await assert.rejects(send({ SubmitPrompt: { prompt: "/sudo authorize" } }, { retryOnTimeout: true }), /timed out/)
    }
    assert.equal(sends, 2)
  } finally { await client.close() }
})

test("window sudo submissions and Extend require protocol493 before any send", async () => {
  assert.equal(kernelAccessRequestMinimum({ SubmitPrompt: { prompt: "/sudo do work" } }), integratedProtocolVersion)
  assert.equal(kernelAccessRequestMinimum({ ExtendKernelSudo: {} }), integratedProtocolVersion)
  const client = new BrowserKernelClient({ ...bootstrap, target: { ...bootstrap.target, localDaemonProtocolVersion: integratedProtocolVersion - 1 } })
  emit(client, { event: "passkey_prompts_changed", prompts: [] })
  let sends = 0
  const sender = (client as unknown as { requestSender: { send: unknown; sendTracked: unknown } }).requestSender
  sender.send = sender.sendTracked = async () => { sends++; return {} }
  try {
    for (const send of [client.send.bind(client), client.sendWithRelayTarget.bind(client)]) {
      await assert.rejects(send({ SubmitPrompt: { prompt: "/sudo do work" } }), new RegExp(`protocol ${integratedProtocolVersion}`))
      await assert.rejects(send({ ExtendKernelSudo: {} }), new RegExp(`protocol ${integratedProtocolVersion}`))
    }
    assert.equal(sends, 0)
  } finally { await client.close() }
})

test("whole-kernel approval requires 470 while refusal stays at 451", async () => {
  const approve = {RespondToInteraction: {session_id: "kernel-access", interaction_id: "access-abc-grant", choice_id: "approve", passkey: "pk"}}
  const refuse = {RespondToInteraction: {...approve.RespondToInteraction, choice_id: "refuse", passkey: undefined}}
  assert.equal(kernelAccessRequestMinimum(approve), 470)
  assert.equal(kernelAccessRequestMinimum(refuse), 451)
  assert.equal(kernelAccessRequestMinimum({RespondToInteraction: {...approve.RespondToInteraction, session_id: "session-1"}}), null)
  const client = new BrowserKernelClient({...bootstrap, target: {...bootstrap.target, localDaemonProtocolVersion: 451}})
  const sender = (client as unknown as {requestSender: {send: unknown}}).requestSender
  let writes = 0
  sender.send = async () => {writes++; return {KernelAccessDecisionResponded: {}}}
  try {
    emit(client, {event: "passkey_prompts_changed", prompts: []})
    await assert.rejects(client.send(approve), /470/)
    assert.equal(writes, 0)
    await client.send(refuse)
    assert.equal(writes, 1)
  } finally {await client.close()}
})

// #971 R1: feature minimum follows assigned493.
test("Goal controls require493 before either browser send path and at replay", async () => {
  const client = new BrowserKernelClient({...bootstrap,target:{...bootstrap.target,localDaemonProtocolVersion:integratedProtocolVersion - 1}})
  let version=integratedProtocolVersion - 1;Object.defineProperty(client,"localDaemonProtocolVersion",{get:()=>version})
  const sender=(client as unknown as {requestSender:{send:unknown;sendTracked:unknown}}).requestSender
  let writes=0
  sender.send=sender.sendTracked=async(_request:unknown,options:BrowserKernelRequestOptions)=>{
    version=integratedProtocolVersion - 1;options.beforeSend?.({connectionId:"replacement",target:{daemon_id:"k"}});writes++;return {ok:true}
  }
  for(const send of [client.send.bind(client),client.sendWithRelayTarget.bind(client)]){
    for(const request of [{SubmitPrompt:{prompt:"/goal pause goal:p 7"}},{SubmitPrompts:{prompts:[{prompt:" /goal --interval 10 real work"}]}}]){
      version=integratedProtocolVersion - 1;await assert.rejects(send(request),new RegExp(`Goal.*protocol ${integratedProtocolVersion}.*Upgrade`))
      version=integratedProtocolVersion;await assert.rejects(send(request),new RegExp(`Goal.*protocol ${integratedProtocolVersion}.*Upgrade`))
    }
  }
  assert.equal(writes,0);await client.close()
})
