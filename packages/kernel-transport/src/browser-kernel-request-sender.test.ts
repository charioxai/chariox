// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
import assert from "node:assert/strict"
import test from "node:test"

import type {
  EncryptedRelayPayload,
  RelayKeypair,
} from "./relay-crypto.js"
import type { RelayTarget } from "./browser-kernel-transport.js"
import { BrowserKernelRequestCorrelation } from "./browser-kernel-request-correlation.js"
import { BrowserKernelClient } from "./browser-kernel-client.js"
import { BrowserKernelRequestSender } from "./browser-kernel-request-sender.js"
import { webFeatureMinimumProtocolVersion } from "./web-feature-protocol.js"
import type { InitialRelayBinding } from "./browser-kernel-initial-request.js"

type WriteBinding = { connectionId: string; target: { daemon_id?: string | null } }

function createKernelControlWriteGuard(daemonId: string, unchanged: () => void) {
  let connectionId: string | undefined
  function check(binding: WriteBinding) {
    unchanged()
    if (!connectionId || binding.connectionId !== connectionId || binding.target.daemon_id !== daemonId) {
      throw new Error("Home kernel connection changed after capability admission. Reconnect and retry.")
    }
  }
  return {
    capture(binding: WriteBinding) {
      if (!connectionId) connectionId = binding.connectionId
      check(binding)
    },
    check,
  }
}

test("speculative attach writes before admission and rotation retries once with the same command", async () => {
  const admitted=deferred<boolean>(),frames: string[]=[]
  let claimed=false
  const harness=requestSenderHarness({requestIds:["request-1","request-2"],initialBinding:async()=>{
    if(claimed)return null
    claimed=true
    return {socket:Promise.resolve({readyState:WebSocket.OPEN,send:(frame: string)=>frames.push(frame)} as unknown as WebSocket),
      publicKey:"old-key",admitted:admitted.promise,assertCurrent:()=>{}}
  }})
  const response=harness.sender.send({AttachSessionView:{session_id:"session-1"}})
  await waitForArrayCount(frames,1)
  assert.equal(frames.length,1)
  assert.equal(harness.encryptCalls[0]?.publicKey,"old-key")
  admitted.resolve(false)
  await waitForArrayCount(harness.sentFrames,1)
  assert.equal(harness.pendingRequests.count(),1)
  const pending=await waitForPendingRequest(harness.pendingRequests,"request-2")
  assert.equal(harness.encryptCalls[1]?.publicKey,"daemon-public-key")
  assert.equal(pending.commandId,"command-1")
  pending.resolve({ok:true})
  assert.deepEqual(await response,{ok:true})
})

test("liveness is notified after registration on initial and replay writes", async t => {
  const notifications: number[] = []
  const harness = requestSenderHarness({ onRequestWritten: () => notifications.push(harness.pendingRequests.count("control")) })
  const response = harness.sender.send({ ListSessions: null })
  void response.catch(() => {})
  t.after(() => harness.pendingRequests.rejectAll("test cleanup"))
  await waitForArrayCount(harness.sentFrames, 1)
  assert.deepEqual(notifications, [1])
  assert.equal(await harness.sender.replayPendingControlRequests(), 1)
  assert.deepEqual(notifications, [1, 1])
  harness.pendingRequests.take("request-1")!.resolve({ ok: true })
  assert.deepEqual(await response, { ok: true })
})

test("reconnect preserves the original request id and response key for cached replies", async t => {
  const harness = requestSenderHarness({requestIds:["original","replacement"]})
  const response = harness.sender.send({ListSessions:null})
  void response.catch(()=>{})
  t.after(()=>harness.pendingRequests.rejectAll("test cleanup"))
  await waitForPendingCount(harness.pendingRequests,1)
  const original = harness.pendingRequests.list()[0]!
  assert.equal(await harness.sender.replayPendingControlRequests(),1)
  assert.equal(JSON.parse(harness.sentFrames[1]!).request_id,"original")
  const resumed = harness.pendingRequests.take("original")
  assert(resumed)
  assert.equal(resumed.relayPrivateKey,original.relayPrivateKey)
  resumed.resolve({ok:true})
  assert.deepEqual(await response,{ok:true})
})

test("interrupted replay leaves new reads and one-shot acceptance untouched", async t => {
  const harness = requestSenderHarness({
    requestIds: ["lost-request", "fresh-request", "accept-request"],
    commandIds: ["lost", "fresh", "accept"],
  })
  t.after(() => harness.pendingRequests.rejectAll("test cleanup"))
  const lost = harness.sender.send({ ListSessions: null })
  const fresh = harness.sender.send({ ListRemoteMachineKernels: null })
  const acceptance = harness.sender.send({ AcceptAppHostAction: { session_id: "s", operation_id: "op" } })
  for (const response of [lost, fresh, acceptance]) void response.catch(() => {})
  await waitForPendingCount(harness.pendingRequests, 3)
  assert.equal(await harness.sender.replayPendingControlRequests(new Set(["lost"])), 1)
  assert.equal(harness.sentFrames.length, 4)
  assert.equal(JSON.parse(harness.sentFrames[3]!).request_id, "lost-request")
  assert.deepEqual(harness.pendingRequests.list().map(p => p.commandId).sort(), ["accept", "fresh", "lost"])
  // A later real fault may reject that acceptance, but never replay its payload.
  const rejected = assert.rejects(acceptance, /acceptance is never replayed/)
  assert.equal(await harness.sender.replayPendingControlRequests(new Set(["accept"])), 0)
  await rejected
  assert.equal(harness.sentFrames.length, 4)
  for (const id of ["lost-request", "fresh-request"]) harness.pendingRequests.take(id)!.resolve({ ok: true })
  await Promise.all([lost, fresh])
})

test("scoped replay preserves fresh authorization waits", async t => {
  const harness = requestSenderHarness({ requestIds: ["lost-read", "fresh-sudo"], commandIds: ["lost", "fresh"] })
  t.after(() => harness.pendingRequests.rejectAll("test cleanup"))
  const lost = harness.sender.send({ ListSessions: null })
  const fresh = harness.sender.send({ ExtendKernelSudo: { entry_id: "sudo-entry" } })
  for (const response of [lost, fresh]) void response.catch(() => {})
  await waitForPendingCount(harness.pendingRequests, 2)
  assert.equal(await harness.sender.replayPendingControlRequests(new Set(["lost"])), 1)
  assert.deepEqual(harness.pendingRequests.list().map(p => p.commandId).sort(), ["fresh", "lost"])
  assert.equal(harness.sentFrames.length, 3, "fresh authorization must never replay")
  harness.pendingRequests.take("lost-read")!.resolve({ ok: true })
  harness.pendingRequests.take("fresh-sudo")!.resolve({ ok: true })
  await Promise.all([lost, fresh])
})

test("a timeout retry with the same command identity retains the original response binding",async t=>{
  const harness=requestSenderHarness({requestIds:["original","replacement"]}),identity=harness.sender.createCommandIdentity()
  t.after(()=>harness.pendingRequests.rejectAll("test cleanup"))
  await assert.rejects(harness.sender.send({ListSessions:null},{timeoutMs:10},identity),/timed out/)
  const response=harness.sender.send({ListSessions:null},{timeoutMs:1000},identity)
  void response.catch(()=>{})
  await waitForPendingCount(harness.pendingRequests,1)
  assert.equal(harness.pendingRequests.list()[0]!.requestId,"original")
  harness.pendingRequests.take("original")!.resolve({ok:true})
  assert.deepEqual(await response,{ok:true})
})

test("control admission is checked after encryption before any frame is written", async () => {
  const gate = deferred<void>()
  let unchanged = true
  const guard = createKernelControlWriteGuard("daemon-1", () => {
    if (!unchanged) throw new Error("home changed")
  })
  const harness = requestSenderHarness({ encryptGates: [gate.promise] })
  const response = harness.sender.send({ RelayStatus: null }, { beforeSend: guard.capture })
  const rejected = assert.rejects(response, /home changed/)
  await waitForArrayCount(harness.encryptCalls, 1)
  unchanged = false
  gate.resolve()
  await rejected
  assert.equal(harness.sentFrames.length, 0)
  assert.equal(harness.pendingRequests.count(), 0)
})

test("capability-guarded requests cannot replay onto a replacement connection", async () => {
  const harness = requestSenderHarness({ requestIds: ["request-1", "request-2"] })
  const guard = createKernelControlWriteGuard("daemon-1", () => {})
  const response = harness.sender.send({ RelayStatus: null }, { beforeSend: guard.capture })
  const rejected = assert.rejects(response, /connection changed/)
  await waitForArrayCount(harness.sentFrames, 1)
  assert.equal(await harness.sender.replayPendingControlRequests(), 0)
  await rejected
  assert.equal(harness.sentFrames.length, 1)
  assert.equal(harness.pendingRequests.count(), 0)
})

test("an admitted mutation is rejected when its connection differs from the capability probe", async () => {
  const harness = requestSenderHarness({ requestIds: ["request-1", "request-2"], commandIds: ["probe", "mutation"] })
  const guard = createKernelControlWriteGuard("daemon-1", () => {})
  const probe = harness.sender.send({ RelayStatus: null }, { beforeSend: guard.capture })
  const pending = await waitForPendingRequest(harness.pendingRequests)
  pending.resolve({ RelayStatus: { status: { capabilities: ["disposable_worker_control_v1"] } } })
  await probe
  await assert.rejects(harness.sender.send({ CreateDisposableWorker: {} }, { beforeSend: guard.check }), /connection changed/)
  assert.equal(harness.sentFrames.length, 1)
  assert.equal(harness.pendingRequests.count(), 0)
})

test("request sender encrypts and sends control-lane request frames", async () => {
  const harness = requestSenderHarness()
  const request = { AttachToSession: { session_id: "session-1", capability_level: "control" } }
  const response = harness.sender.send<{ ok: true }>(request)
  const pending = await waitForPendingRequest(harness.pendingRequests)

  assert.equal(pending.requestKind, "AttachToSession")
  assert.equal(pending.commandId, "command-1")
  assert.equal(pending.relayPrivateKey, harness.keypair.privateKey)
  pending.resolve({ ok: true })

  assert.deepEqual(await response, { ok: true })
  assert.deepEqual(JSON.parse(harness.sentFrames[0] ?? "{}"), {
    kind: "client_request",
    request_id: "request-1",
    target: {
      daemon_id: "daemon-1",
    },
    encrypted_request: harness.payload,
  })
  assert.deepEqual(harness.encryptCalls, [{
    publicKey: "daemon-public-key",
    plaintext: JSON.stringify({
      command_id: "command-1",
      request,
    }),
  }])
  assert.equal(harness.logs[0]?.event, "relay_request_sent")
  assert.equal(harness.logs[0]?.level, "debug", "a per-request trace is a debug line")
  assert.equal(harness.logs[0]?.fields.commandId, "command-1")
  assert.equal(harness.logs[0]?.fields.requestKind, "AttachToSession")
})

test("request sender uses the legacy raw request shape and disables replay for older kernels", async () => {
  const harness = requestSenderHarness({ supportsCommandEnvelope: false })
  const request = { ListSessions: {} }
  const response = harness.sender.send<{ ok: true }>(request)
  const pending = await waitForPendingRequest(harness.pendingRequests)

  assert.deepEqual(harness.encryptCalls.map((call) => JSON.parse(call.plaintext)), [request])
  assert.equal(await harness.sender.replayPendingControlRequests(), 0)
  assert.equal(harness.sentFrames.length, 1)

  pending.resolve({ ok: true })
  assert.deepEqual(await response, { ok: true })
})

test("automatic carrier recovery admits only read-only recoverable requests", async () => {
  for (const [request, guarded, legacy, replayable] of [
    [{ ListSessions: null }, false, false, true],
    [{ AcceptAppHostAction: {} }, false, false, false],
    [{ RelayStatus: null }, true, false, false],
    [{ ControlAppWorker: { action: "restart" } }, false, false, false],
    [{ UninstallApp: {} }, false, false, false],
    [{ CreateDisposableWorker: {} }, true, false, false],
    [{ ReleaseDisposableWorker: {} }, true, false, false],
    [{ SetManagedEnvironmentKeepRunning: {} }, true, false, false],
    [{ GetProviderCatalog: {} }, true, false, true],
    [{ ListSessions: null }, false, true, false],
  ] as const) {
    const harness = requestSenderHarness({ supportsCommandEnvelope: !legacy })
    const response = harness.sender.send(request, guarded ? { beforeSend: () => {} } : {})
    await waitForPendingCount(harness.pendingRequests, 1)
    const pending = harness.pendingRequests.list("control")[0]!
    const actual = harness.sender.canReplayPendingControlRequests()
    harness.pendingRequests.take(pending.requestId)?.resolve({ ok: true })
    await response
    assert.equal(actual, replayable)
  }
})

for (const requestKind of ["ControlAppWorker", "UninstallApp", "OwnerVault"]) {
  test(`lost replies never replay non-idempotent ${requestKind}`, async () => {
    const harness = requestSenderHarness({ requestIds: ["request-1", "request-2"] })
    const response = harness.sender.send({ [requestKind]: {} })
    const rejected = assert.rejects(response, /not replayed.*check.*result/i)
    await waitForArrayCount(harness.sentFrames, 1)
    try {
      assert.equal(await harness.sender.replayPendingControlRequests(), 0)
      await rejected
      assert.equal(harness.sentFrames.length, 1, "mutation executed twice")
      assert.equal(harness.pendingRequests.count(), 0, "mutation left in limbo")
    } finally {
      harness.pendingRequests.rejectAll("Connection changed; not replayed. Check the result.")
      await rejected
    }
  })
}

test("request sender requires a control daemon public key", async () => {
  const harness = requestSenderHarness({ daemonPublicKey: null })

  await assert.rejects(
    () => harness.sender.send({ AttachToSession: { session_id: "session-1" } }),
    /relay daemon public key is missing/,
  )
  assert.equal(harness.sentFrames.length, 0)
  assert.equal(harness.pendingRequests.count(), 0)
})

test("request sender honors a caller-supplied response deadline", async () => {
  const harness = requestSenderHarness()
  const response = harness.sender.send<{ ok: true }>({ ListWorkflowRegistry: { session_id: "session-1" } }, {
    timeoutMs: 5_000,
  })
  const pending = await waitForPendingRequest(harness.pendingRequests)

  assert.equal(pending.timeoutMs, 5_000)
  pending.resolve({ ok: true })
  assert.deepEqual(await response, { ok: true })
})

test("request sender preserves an explicit command identity across separate attempts", async () => {
  const harness = requestSenderHarness({ requestIds: ["request-1", "request-2"] })
  const request = { SubmitPrompt: { session_id: "session-1", prompt: "main" } }
  const identity = { commandId: "stable-submit-command" }
  const firstResponse = harness.sender.send<{ ok: true }>(request, {}, identity)
  const firstPending = await waitForPendingRequest(harness.pendingRequests, "request-1")
  firstPending.resolve({ ok: true })
  await firstResponse
  const secondResponse = harness.sender.send<{ ok: true }>(request, {}, identity)
  const secondPending = await waitForPendingRequest(harness.pendingRequests, "request-1")
  secondPending.resolve({ ok: true })
  await secondResponse

  assert.deepEqual(harness.encryptCalls.map((call) => JSON.parse(call.plaintext)), [
    { command_id: "stable-submit-command", request },
  ])
})

for(const op of ['input','display_input','mirror_input'])test(`${op} keeps gesture order through asynchronous encryption`,async t=>{
 const gate=deferred<void>(),h=requestSenderHarness({encryptGates:[gate.promise],requestIds:['first','second'],commandIds:['first','second']})
 t.after(async()=>{gate.resolve();await waitForArrayCount(h.sentFrames,2);h.pendingRequests.rejectAll('test cleanup');await Promise.allSettled([first,second])})
 const request=(text:string)=>({KernelBrowser:{command:{op,tab_id:'t',generation:1,document_id:'d',input:{kind:'text',text}}}})
 const first=h.sender.send(request('C')),second=h.sender.send(request('h'))
 first.catch(()=>{});second.catch(()=>{})
 await waitForArrayCount(h.encryptCalls,1)
 await new Promise(resolve=>setTimeout(resolve,10))
 assert.equal(h.sentFrames.length,0,'later gesture must not overtake the first encryption')
 gate.resolve();await waitForArrayCount(h.sentFrames,2)
 assert.deepEqual(h.encryptCalls.map(call=>JSON.parse(call.plaintext).request),[request('C'),request('h')])
 // Both writes are in flight before either response: typing adds no RTT queue.
 for(const pending of h.pendingRequests.list())h.pendingRequests.take(pending.requestId)!.resolve({ok:true})
 await Promise.all([first,second])
})

test("request sender preserves same-key preparation order without waiting for responses", async () => {
  const firstEncryption = deferred<void>()
  const harness = requestSenderHarness({
    requestIds: ["request-1", "request-2"],
    commandIds: ["command-1", "command-2"],
    encryptGates: [firstEncryption.promise],
  })
  const firstRequest = { SubmitPrompt: { session_id: "session-1", prompt: "main" } }
  const secondRequest = { SubmitPrompt: { session_id: "session-1", prompt: "follow" } }

  const firstResponse = harness.sender.send<{ order: number }>(firstRequest, {
    orderingKey: "prompt:session-1:agent-1",
  })
  const secondResponse = harness.sender.send<{ order: number }>(secondRequest, {
    orderingKey: "prompt:session-1:agent-1",
  })
  await waitForArrayCount(harness.encryptCalls, 1)

  assert.deepEqual(
    harness.encryptCalls.map((call) => JSON.parse(call.plaintext).request),
    [firstRequest],
  )
  assert.equal(harness.sentFrames.length, 0)

  firstEncryption.resolve()
  await waitForArrayCount(harness.sentFrames, 2)
  const firstPending = await waitForPendingRequest(harness.pendingRequests, "request-1")
  const secondPending = await waitForPendingRequest(harness.pendingRequests, "request-2")

  assert.deepEqual(
    harness.sentFrames.map((frame) => JSON.parse(frame).request_id),
    ["request-1", "request-2"],
  )
  assert.deepEqual(
    harness.encryptCalls.map((call) => JSON.parse(call.plaintext)),
    [
      { command_id: "command-1", request: firstRequest },
      { command_id: "command-2", request: secondRequest },
    ],
  )

  secondPending.resolve({ order: 2 })
  assert.deepEqual(await secondResponse, { order: 2 })
  firstPending.resolve({ order: 1 })
  assert.deepEqual(await firstResponse, { order: 1 })
})

test("request sender rejects closed control sockets before registering pending requests", async () => {
  const harness = requestSenderHarness({ socketReadyStates: [WebSocket.CLOSED] })

  await assert.rejects(
    () => harness.sender.send({ AttachToSession: { session_id: "session-1" } }),
    /kernel control socket is not open/,
  )
  assert.equal(harness.pendingRequests.count(), 0)
  assert.equal(harness.sentFrames.length, 0)
  assert.equal(harness.encryptCalls.length, 0)
})

test("request sender replays pending control requests with stable command ids", async () => {
  const harness = requestSenderHarness({ requestIds: ["request-1", "request-2"] })
  const request = { ListSessions: {} }
  const response = harness.sender.send<{ ok: true }>(request)
  await waitForPendingCount(harness.pendingRequests, 1)

  const replayed = await harness.sender.replayPendingControlRequests()

  assert.equal(replayed, 1)
  assert.equal(harness.sentFrames.length, 2)
  assert.equal(JSON.parse(harness.sentFrames[1] ?? "{}").request_id, "request-1")
  assert.deepEqual(harness.encryptCalls.map((call) => JSON.parse(call.plaintext)), [
    { command_id: "command-1", request },
  ])
  assert.equal(harness.logs.at(-1)?.event, "relay_request_replayed")
  assert.equal(harness.logs.at(-1)?.fields.previousRequestId, "request-1")
  const pending = await waitForPendingRequest(harness.pendingRequests, "request-1")
  assert.equal(pending.commandId, "command-1")
  pending.resolve({ ok: true })
  assert.deepEqual(await response, { ok: true })
})

test("replay resends only requests written on a closed connection, once", async t => {
  // Long-poll credits stay pending; replaying them again on the live socket
  // makes the kernel run each one twice (mirror_next is not deduplicated).
  const harness = requestSenderHarness({ requestIds: ["request-1"], stableSocket: true })
  const response = harness.sender.send({ ListSessions: {} })
  void response.catch(() => {})
  t.after(() => harness.pendingRequests.rejectAll("test cleanup"))
  await waitForPendingCount(harness.pendingRequests, 1)
  assert.equal(await harness.sender.replayPendingControlRequests(), 0)
  assert.equal(harness.sender.unreplayedControlRequestCount(), 0)
  harness.reconnect()
  assert.equal(await harness.sender.replayPendingControlRequests(), 1)
  assert.equal(harness.sender.unreplayedControlRequestCount(), 0)
  assert.equal(await harness.sender.replayPendingControlRequests(), 0)
  assert.equal(harness.sentFrames.length, 2)
  harness.pendingRequests.take("request-1")!.resolve({ ok: true })
  await response
})

// mirror r38 / browserux r10 (): the viewer's relay socket closed mid-typing with keys pending. The next
// key opened the new socket and was written at once, ahead of the replay (250 ms later): the kernel, which orders a
// person's input by arrival, typed "dom-examixel-manipulation/color-picker.htmlples/canvas/p".
test("a key typed after a reconnect waits for the earlier keys' replay", async t => {
  const harness = requestSenderHarness({ requestIds: ["list", "k1", "k2", "k3", "k4"], commandIds: ["list", "a", "b", "c", "d"], stableSocket: true })
  t.after(() => harness.pendingRequests.rejectAll("test cleanup"))
  const settle = async (check: () => boolean) => { for (let n = 0; n < 200 && !check(); n++) await new Promise(resolve => setTimeout(resolve, 1)); assert(check(), JSON.stringify(harness.sentFrames.map(frame => JSON.parse(frame).request_id))) }
  const key = (text: string) => harness.sender.send({ KernelBrowser: { command: { op: "display_input", tab_id: "tab", generation: 1, document_id: "d", input: { kind: "text", text } } } })
  void harness.sender.send({ ListSessions: {} }).catch(() => {})
  await settle(() => harness.sentFrames.length === 1)
  for (const text of ["a", "b", "c"]) void key(text).catch(() => {})
  await settle(() => harness.sentFrames.length === 4)
  harness.reconnect()
  void key("d").catch(() => {})
  await settle(() => harness.sentFrames.length === 8)
  assert.deepEqual(harness.sentFrames.map(frame => JSON.parse(frame).request_id), ["list", "k1", "k2", "k3", "k1", "k2", "k3", "k4"],
    "earlier keys first, in their order; other requests keep the supervisor's replay")
  assert.equal(await harness.sender.replayPendingControlRequests(), 1, "only the unordered request is left to replay")
  assert.equal(harness.sentFrames.length, 9)
})

test("tracked send reports the initial relay target when no replay occurs", async () => {
  const harness = requestSenderHarness()
  const tracked = harness.sender.sendTracked<{ ok: true }>({ ListSessions: {} })
  const pending = await waitForPendingRequest(harness.pendingRequests)

  pending.resolve({ ok: true })

  assert.deepEqual(await tracked, {
    response: { ok: true },
    relayTarget: { daemon_id: "daemon-1" },
  })
})

test("tracked send reports the relay target that served a replayed request after A->B refresh", async () => {
  let target: RelayTarget = { daemon_id: "kernel-A" }
  const harness = requestSenderHarness({
    requestIds: ["request-1", "request-2"],
    requireRelayTarget: () => target,
  })
  const request = { ListSessions: {} }
  const tracked = harness.sender.sendTracked<{ ok: true }>(request)
  await waitForPendingCount(harness.pendingRequests, 1)
  assert.equal(JSON.parse(harness.sentFrames[0] ?? "{}").target.daemon_id, "kernel-A")

  // The control lane refreshes/rebinds onto kernel B, then the request replays.
  target = { daemon_id: "kernel-B" }
  const replayed = await harness.sender.replayPendingControlRequests()
  assert.equal(replayed, 1)
  assert.equal(JSON.parse(harness.sentFrames[1] ?? "{}").target.daemon_id, "kernel-B")

  const pending = await waitForPendingRequest(harness.pendingRequests, "request-1")
  pending.resolve({ ok: true })

  assert.deepEqual(await tracked, {
    response: { ok: true },
    relayTarget: { daemon_id: "kernel-B" },
  })
})

test("tracked sends report each request's own serving target", async () => {
  let target: RelayTarget = { daemon_id: "kernel-A" }
  const harness = requestSenderHarness({
    requestIds: ["request-1", "request-2"],
    commandIds: ["command-1", "command-2"],
    requireRelayTarget: () => target,
  })
  const first = harness.sender.sendTracked<{ ok: 1 }>({ ListSessions: {} })
  const firstPending = await waitForPendingRequest(harness.pendingRequests, "request-1")
  target = { daemon_id: "kernel-B" }
  const second = harness.sender.sendTracked<{ ok: 2 }>({ ListWorkflowRegistry: {} })
  const secondPending = await waitForPendingRequest(harness.pendingRequests, "request-2")

  firstPending.resolve({ ok: 1 })
  secondPending.resolve({ ok: 2 })

  assert.deepEqual((await first).relayTarget, { daemon_id: "kernel-A" })
  assert.deepEqual((await second).relayTarget, { daemon_id: "kernel-B" })
})

test("request sender preserves pending control request when replay socket is already closed", async () => {
  const harness = requestSenderHarness({
    requestIds: ["request-1", "request-2"],
    socketReadyStates: [WebSocket.OPEN, WebSocket.CLOSED],
  })
  const request = { ListSessions: {} }
  const response = harness.sender.send<{ ok: true }>(request)
  await waitForPendingCount(harness.pendingRequests, 1)

  await assert.rejects(
    () => harness.sender.replayPendingControlRequests(),
    /kernel control socket is not open/,
  )

  assert.equal(harness.sentFrames.length, 1)
  assert.equal(harness.logs.some((log) => log.event === "relay_request_replayed"), false)
  assert.deepEqual(harness.pendingRequests.list("control").map((pending) => ({
    requestId: pending.requestId,
    commandId: pending.commandId,
    requestKind: pending.requestKind,
  })), [{
    requestId: "request-1",
    commandId: "command-1",
    requestKind: "ListSessions",
  }])
  const pending = await waitForPendingRequest(harness.pendingRequests, "request-1")
  pending.resolve({ ok: true })
  assert.deepEqual(await response, { ok: true })
})

test("request sender does not log failed control request replay as sent", async () => {
  const harness = requestSenderHarness({
    requestIds: ["request-1", "request-2"],
    socketSendErrors: [null, new Error("replay socket closed")],
  })
  const request = { ListSessions: {} }
  const response = harness.sender.send<{ ok: true }>(request)
  await waitForPendingCount(harness.pendingRequests, 1)

  await assert.rejects(
    () => harness.sender.replayPendingControlRequests(),
    /replay socket closed/,
  )

  assert.equal(harness.sentFrames.length, 1)
  assert.equal(harness.logs.some((log) => log.event === "relay_request_replayed"), false)
  assert.deepEqual(harness.pendingRequests.list("control").map((pending) => ({
    requestId: pending.requestId,
    commandId: pending.commandId,
    requestKind: pending.requestKind,
  })), [{
    requestId: "request-1",
    commandId: "command-1",
    requestKind: "ListSessions",
  }])
  const pending = await waitForPendingRequest(harness.pendingRequests, "request-1")
  pending.resolve({ ok: true })
  assert.deepEqual(await response, { ok: true })
})

test("request sender clears pending request on socket send failure", async () => {
  const harness = requestSenderHarness({ socketSendError: new Error("socket closed") })

  await assert.rejects(
    () => harness.sender.send({ AttachToSession: { session_id: "session-1" } }),
    /socket closed/,
  )
  assert.equal(harness.pendingRequests.count(), 0)
  assert.equal(harness.logs.some((log) => log.event === "relay_request_sent"), false)
})

test("request sender cancels an in-flight request and drops its correlation", async () => {
  const harness = requestSenderHarness()
  const controller = new AbortController()
  const response = harness.sender.send(
    { SearchEventGeneratorCatalog: { query: "git" } },
    { signal: controller.signal },
  )
  await waitForPendingCount(harness.pendingRequests, 1)

  controller.abort()

  await assert.rejects(response, (error: unknown) =>
    error instanceof DOMException && error.name === "AbortError")
  assert.equal(harness.pendingRequests.count(), 0)
})

test("request sender does not send a request cancelled during preparation", async () => {
  const encryption = deferred<void>()
  const harness = requestSenderHarness({ encryptGates: [encryption.promise] })
  const controller = new AbortController()
  const response = harness.sender.send(
    { SearchEventGeneratorCatalog: { query: "github" } },
    { signal: controller.signal },
  )
  await waitForArrayCount(harness.encryptCalls, 1)

  controller.abort()
  encryption.resolve()

  await assert.rejects(response, (error: unknown) =>
    error instanceof DOMException && error.name === "AbortError")
  assert.equal(harness.pendingRequests.count(), 0)
  assert.equal(harness.sentFrames.length, 0)
})

function requestSenderHarness(options: {
  readonly protocol?: number
  readonly onRequestWritten?: () => void
  readonly daemonPublicKey?: string | null
  readonly requestIds?: string[]
  readonly commandIds?: string[]
  readonly encryptGates?: Array<Promise<void>>
  readonly socketSendError?: Error
  readonly socketSendErrors?: Array<Error | null>
  readonly socketReadyStates?: number[]
  readonly requireRelayTarget?: () => RelayTarget
  readonly prepareRequestKeypair?: (request:unknown)=>Promise<RelayKeypair|undefined>
  readonly supportsCommandEnvelope?: boolean
  readonly stableSocket?: boolean
  /** The first N control-socket acquisitions fail (the kernel is momentarily offline). */
  readonly controlSocketFailures?: number
  readonly waits?: number[]
  /** Injected clock and the time each control-socket acquisition takes (ms). */
  readonly clock?: { now: number }
  readonly acquireMs?: number
  readonly initialBinding?: (request: unknown) => Promise<InitialRelayBinding | null>
} = {}): {
  readonly sender: BrowserKernelRequestSender
  readonly reconnect: () => void
  readonly pendingRequests: BrowserKernelRequestCorrelation
  readonly sentFrames: string[]
  readonly logs: Array<{ level: string; event: string; fields: Record<string, unknown> }>
  readonly encryptCalls: Array<{ publicKey: string; plaintext: string }>
  readonly keypair: RelayKeypair
  readonly payload: EncryptedRelayPayload
} {
  const pendingRequests = new BrowserKernelRequestCorrelation()
  const sentFrames: string[] = []
  const logs: Array<{ level: string; event: string; fields: Record<string, unknown> }> = []
  const encryptCalls: Array<{ publicKey: string; plaintext: string }> = []
  const keypair = fakeRelayKeypair()
  const payload = fakeEncryptedRelayPayload()
  let requestIdIndex = 0
  let commandIdIndex = 0
  let encryptionIndex = 0
  let socketSendIndex = 0
  let socketIndex = 0
  let socketFailures = options.controlSocketFailures ?? 0
  const openSocket = () => ({
    readyState: options.socketReadyStates?.[socketIndex++] ?? WebSocket.OPEN,
    send: (frame: string) => {
      const sendError = options.socketSendErrors?.[socketSendIndex] ?? options.socketSendError
      socketSendIndex += 1
      if (sendError) {
        throw sendError
      }
      sentFrames.push(frame)
    },
  } as unknown as WebSocket)
  let live = options.stableSocket ? openSocket() : undefined

  return {
    reconnect: () => { if (live) (live as { readyState: number }).readyState = WebSocket.CLOSED; live = openSocket() },
    pendingRequests,
    sentFrames,
    logs,
    encryptCalls,
    keypair,
    payload,
    sender: new BrowserKernelRequestSender({
      onRequestWritten: options.onRequestWritten,
      ...(options.initialBinding ? {initialBinding:options.initialBinding} : {}),
      ensureControlSocket: async () => { if (options.clock) options.clock.now += options.acquireMs ?? 0; if (socketFailures > 0) { socketFailures -= 1; throw new Error("cloud_request_http_400") } return live ?? openSocket() },
      wait: async (ms: number) => { options.waits?.push(ms); if (options.clock) options.clock.now += ms },
      ...(options.clock ? { now: () => options.clock!.now } : {}),
      controlDaemonPublicKey: () => options.daemonPublicKey === undefined
        ? "daemon-public-key"
        : options.daemonPublicKey,
      requireRelayTarget: options.requireRelayTarget ?? (() => ({ daemon_id: "daemon-1" })),
      supportsCommandEnvelope: () => options.supportsCommandEnvelope ?? true,
      localDaemonProtocolVersion: () => options.protocol,
      pendingRequests,
      prepareRequestKeypair: options.prepareRequestKeypair,
      logTransport: (level, event, fields) => logs.push({ level, event, fields }),
      encryptRelayPayload: async (publicKey, plaintext) => {
        encryptCalls.push({ publicKey, plaintext })
        const gate = options.encryptGates?.[encryptionIndex]
        encryptionIndex += 1
        await gate
        return { keypair, payload }
      },
      requestId: () => options.requestIds?.[requestIdIndex++] ?? "request-1",
      commandId: () => options.commandIds?.[commandIdIndex++] ?? "command-1",
    }),
  }
}

function fakeRelayKeypair(): RelayKeypair {
  return {
    privateKey: {} as CryptoKey,
    publicKeyBase64: "sender-public-key",
  }
}

function fakeEncryptedRelayPayload(): EncryptedRelayPayload {
  return {
    sender_public_key: "sender-public-key",
    nonce: "nonce",
    ciphertext: "ciphertext",
  }
}

async function waitForPendingRequest(
  pendingRequests: BrowserKernelRequestCorrelation,
  requestId = "request-1",
) {
  for (let attempt = 0; attempt < 5; attempt += 1) {
    const pending = pendingRequests.take(requestId)
    if (pending) {
      return pending
    }
    await Promise.resolve()
  }
  throw new Error("pending request was not registered")
}

async function waitForPendingCount(
  pendingRequests: BrowserKernelRequestCorrelation,
  count: number,
) {
  for (let attempt = 0; attempt < 5; attempt += 1) {
    if (pendingRequests.count() === count) {
      return
    }
    await Promise.resolve()
  }
  throw new Error(`pending request count did not become ${count}`)
}

function deferred<T>() {
  let resolve!: (value: T | PromiseLike<T>) => void
  let reject!: (reason?: unknown) => void
  const promise = new Promise<T>((resolvePromise, rejectPromise) => {
    resolve = resolvePromise
    reject = rejectPromise
  })
  return { promise, resolve, reject }
}

async function waitForArrayCount(values: readonly unknown[], count: number): Promise<void> {
  for (let attempt = 0; attempt < 10; attempt += 1) {
    if (values.length === count) {
      return
    }
    await Promise.resolve()
  }
  throw new Error(`array count did not become ${count}`)
}

test("App host acceptance is rejected on control reconnect instead of being replayed", async () => {
  const harness = requestSenderHarness()
  const response = harness.sender.send({ AcceptAppHostAction: { session_id: "s", operation_id: "op" } })
  const rejected = assert.rejects(response, /acceptance is never replayed/)
  await waitForPendingCount(harness.pendingRequests, 1)
  assert.equal(await harness.sender.replayPendingControlRequests(), 0)
  await rejected
  assert.equal(harness.sentFrames.length, 1)
  assert.equal(harness.pendingRequests.count(), 0)
})

for (const request of [{ SubmitPrompt: { prompt: " /sudo authorize" } }, { RequestKernelAccess: {} }, { RequestKernelSudo: {} }, { ExtendKernelSudo: {} }]) {
  test(`authorization ${Object.keys(request)[0]} has no browser timer and is never replayed`, async () => {
    const h = requestSenderHarness()
    const response = h.sender.send(request, { timeoutMs: 1, retryOnTimeout: true })
    const rejected = assert.rejects(response, /awaiting kernel authorization.*not replayed/)
    await waitForArrayCount(h.sentFrames, 1)
    const pending = h.pendingRequests.list("control")[0]!
    assert.equal(pending.timeoutMs, 0)
    assert.equal(pending.timeout, null)
    await new Promise(resolve => setTimeout(resolve, 5))
    assert.equal(h.pendingRequests.count(), 1)
    assert.equal(await h.sender.replayPendingControlRequests(), 0)
    await rejected
    assert.equal(h.sentFrames.length, 1)
  })
}
test("refused replay preparation does not block later control requests",async t=>{
 let retired=false
 const h=requestSenderHarness({requestIds:["retired","valid"],commandIds:["a","b"],prepareRequestKeypair:async r=>{if(retired&&(r as any).ListSessions===null)throw Error("display registration retired");return undefined}})
 t.after(()=>h.pendingRequests.rejectAll("cleanup"))
 const first=h.sender.send({ListSessions:null}),second=h.sender.send({RelayStatus:null})
 void first.catch(()=>{});void second.catch(()=>{})
 await waitForPendingCount(h.pendingRequests,2);retired=true
 assert.equal(await h.sender.replayPendingControlRequests(),1)
 await assert.rejects(first,/registration retired/)
 h.pendingRequests.take("valid")!.resolve({ok:true});assert.deepEqual(await second,{ok:true})
})

test("an uncertain Room display grant is never replayed on another connection",async t=>{
 for(const request of [
  {GetSliceDisplayEndpoint:{slice_ref:"slice-1",shared_display:{codecs:["avc1.420033"],bitrate:8000000,device_scale_factor:2}}},
  {KernelBrowser:{command:{op:"display_suspend",subscription_id:"room-display-one",generation:1}}},
  {KernelBrowser:{command:{op:"display_resume",subscription_id:"room-display-one",generation:1}}},
 ]){
  const harness=requestSenderHarness({requestIds:["lost-room-grant"],commandIds:["room-grant"]})
  t.after(()=>harness.pendingRequests.rejectAll("test cleanup"))
  const response=harness.sender.send(request);void response.catch(()=>{})
  await waitForArrayCount(harness.sentFrames,1)
  const refused=assert.rejects(response,/Room display connection changed/)
  assert.equal(await harness.sender.replayPendingControlRequests(new Set(["room-grant"])),0)
  await refused;assert.equal(harness.sentFrames.length,1)
 }
})

// a write receipt must never release a later input while
// encryption or admission of its predecessor is still pending.
test('written notification follows encryption, admission and the actual socket write',async t=>{
 const gate=deferred<void>(),h=requestSenderHarness({encryptGates:[gate.promise]});let written=false;
 t.after(()=>h.pendingRequests.rejectAll('test cleanup'));
 const response=h.sender.send({RelayStatus:null},{onWritten:()=>{assert.equal(h.sentFrames.length,1);written=true}} as any);void response.catch(()=>{});
 await waitForArrayCount(h.encryptCalls,1);assert.equal(written,false);assert.equal(h.sentFrames.length,0);gate.resolve();
 await waitForPendingCount(h.pendingRequests,1);await new Promise(resolve=>setTimeout(resolve,0));assert.equal(written,true);
 h.pendingRequests.take(h.pendingRequests.list()[0]!.requestId)!.resolve({ok:true});await response;
})

for (const op of ["input", "display_input"]) test(`a ${op} key waits out a kernel blip and keeps its order`, async () => {
  const waits: number[] = []
  const harness = requestSenderHarness({ controlSocketFailures: 3, waits, requestIds: ["r1", "r2", "r3"], commandIds: ["c1", "c2", "c3"] })
  const key = (text: string) => harness.sender.send({ KernelBrowser: { command: { op, tab_id: "tab", generation: 1, document_id: "d", input: { kind: "text", text } } } }, { timeoutMs: 8000 })
  const sent = ["a", "b", "c"].map(key)
  await new Promise(resolve => setTimeout(resolve, 20)) // the waits are injected: only microtasks and one macrotask
  assert.equal(harness.pendingRequests.list().length, 3)
  assert.deepEqual(harness.encryptCalls.map(call => JSON.parse(call.plaintext).request?.KernelBrowser?.command?.input?.text ?? JSON.parse(call.plaintext).KernelBrowser.command.input.text), ["a", "b", "c"])
  assert.deepEqual(waits, [250, 500, 1000])
  for (const pending of harness.pendingRequests.list()) pending.resolve({ ok: true })
  await Promise.all(sent)
})

test("a key stops waiting for the kernel once its own deadline is spent", async () => {
  const waits: number[] = []
  const harness = requestSenderHarness({ controlSocketFailures: 100, waits })
  await assert.rejects(harness.sender.send({ KernelBrowser: { command: { op: "display_input", tab_id: "tab", generation: 1, document_id: "d", input: { kind: "text", text: "x" } } } }, { timeoutMs: 1000 }), /cloud_request_http_400/)
  assert.equal(waits.reduce((total, ms) => total + ms, 0) <= 1000, true)
})

test("a request that is not a person's input still fails at once when the kernel is offline", async () => {
  const waits: number[] = []
  const harness = requestSenderHarness({ controlSocketFailures: 1, waits })
  await assert.rejects(harness.sender.send({ ListSessions: null }), /cloud_request_http_400/)
  assert.deepEqual(waits, [])
})

// Review #368 @b0446e329 P2: a key expires a fixed time after it was sent. Time queued behind earlier keys and
// slow socket attempts counts; an expired key is never written when the kernel is reachable again.
test("queued keys expire from the moment they were sent, not from when they reach the front", async () => {
  const clock = { now: 0 }
  const harness = requestSenderHarness({ clock, acquireMs: 5000, requestIds: ["r1", "r2", "r3"], commandIds: ["c1", "c2", "c3"] })
  const key = (text: string) => harness.sender.send({ KernelBrowser: { command: { op: "display_input", tab_id: "tab", generation: 1, document_id: "d", input: { kind: "text", text } } } }, { timeoutMs: 8000 })
  const sent = ["a", "b", "c"].map(text => key(text).then(() => text, () => `${text}-expired`))
  await new Promise(resolve => setTimeout(resolve, 20))
  for (const pending of harness.pendingRequests.list()) pending.resolve({ ok: true })
  assert.deepEqual(await Promise.all(sent), ["a", "b-expired", "c-expired"], "only the first key was still within its 8 s")
  assert.equal(harness.sentFrames.length, 1)
})

// Review #368 @7b8b9ed98 P2: the absolute input deadline holds through asynchronous preparation and recovery
// and is checked at every physical write.
const textKey = (op = "display_input") => ({ KernelBrowser: { command: { op, tab_id: "tab", generation: 1, document_id: "d", input: { kind: "text", text: "x" } } } })

test("a key whose encryption finishes after its deadline is never written", async () => {
  const clock = { now: 0 }, gate = deferred<void>()
  const harness = requestSenderHarness({ clock, acquireMs: 7900, encryptGates: [gate.promise] })
  const sent = harness.sender.send(textKey(), { timeoutMs: 8000 })
  const settled = assert.rejects(sent, /expired/)
  await waitForArrayCount(harness.encryptCalls, 1)
  clock.now = 8100
  gate.resolve()
  await settled
  assert.equal(harness.sentFrames.length, 0)
  assert.equal(harness.pendingRequests.list().length, 0)
})

test("a pending key past its deadline is dropped, not replayed, after a reconnect", async () => {
  const clock = { now: 0 }
  const harness = requestSenderHarness({ clock, requestIds: ["r1"], commandIds: ["c1"] })
  const sent = harness.sender.send(textKey(), { timeoutMs: 8000 })
  const settled = assert.rejects(sent, /expired/)
  await new Promise(resolve => setTimeout(resolve, 20))
  clock.now = 8100
  assert.equal(await harness.sender.replayPendingControlRequests(), 0)
  await settled
  assert.equal(harness.sentFrames.length, 1)
})

test("a written key's reply wait is the remainder of its deadline", async t => {
  const clock = { now: 0 }
  const harness = requestSenderHarness({ clock, acquireMs: 3000 })
  t.after(() => harness.pendingRequests.rejectAll("test cleanup"))
  void harness.sender.send(textKey(), { timeoutMs: 8000 }).catch(() => {})
  await new Promise(resolve => setTimeout(resolve, 20))
  assert.equal(harness.pendingRequests.list()[0]!.timeoutMs, 5000)
})


test("requests over the kernel byte bound are refused before encryption or writing", async t => {
  for (const [name, prompt] of [["ASCII", "a".repeat(12 * 1024 * 1024)], ["UTF-8", "é".repeat(6 * 1024 * 1024)]] as const) {
    await t.test(name, async t => {
      const h = requestSenderHarness({})
      t.after(() => h.pendingRequests.rejectAll("test cleanup"))
      const sending = h.sender.send({ SubmitPrompt: { session_id: "s", attachment_id: "a", prompt, attachments: [] } })
      void sending.catch(() => {})
      for (let n = 0; n < 30; n++) await Promise.resolve()
      for (const pending of h.pendingRequests.list()) h.pendingRequests.take(pending.requestId)?.resolve({ ok: true })
      await assert.rejects(sending, /12 MiB relay request limit/)
      assert.equal(h.encryptCalls.length, 0)
      assert.equal(h.sentFrames.length, 0)
    })
  }
})

test("old kernels refuse large prompts locally and keep the next request usable", async t => {
  for (const protocol of [undefined, webFeatureMinimumProtocolVersion - 2, webFeatureMinimumProtocolVersion]) {
    const h = requestSenderHarness({ protocol })
    t.after(() => h.pendingRequests.rejectAll("test cleanup"))
    const request = { SubmitPrompt: { session_id: "s", prompt: "a".repeat(800 * 1024), attachments: [] } }
    if (protocol === webFeatureMinimumProtocolVersion) {
      const sending = h.sender.send(request)
      await waitForArrayCount(h.sentFrames, 1)
      h.pendingRequests.take("request-1")!.resolve({ ok: true })
      assert.deepEqual(await sending, { ok: true })
    } else {
      const sending = h.sender.send(request)
      void sending.catch(() => {})
      for (let n = 0; n < 60; n++) await Promise.resolve()
      h.pendingRequests.take("request-1")?.resolve({ ok: true })
      await assert.rejects(sending, new RegExp(`768 KiB.*protocol ${webFeatureMinimumProtocolVersion}`))
      assert.equal(h.sentFrames.length, 0)
      assert.equal(h.encryptCalls.length, 0)
    }
    const next = h.sender.send({ ListSessions: null })
    await waitForArrayCount(h.sentFrames, protocol === webFeatureMinimumProtocolVersion ? 2 : 1)
    h.pendingRequests.take("request-1")!.resolve({ sessions: [] })
    assert.deepEqual(await next, { sessions: [] })
  }
})

test("default request IDs tag browser mirror and display ops separately from unrelated kernel RPCs", async t => {
  const sentFrames: Array<{ request_id: string }> = []
  const pendingRequests = new BrowserKernelRequestCorrelation()
  t.after(() => pendingRequests.rejectAll("test cleanup"))
  const socket = {
    readyState: WebSocket.OPEN,
    send: (raw: string) => { sentFrames.push(JSON.parse(raw) as { request_id: string }) },
  } as unknown as WebSocket
  const sender = new BrowserKernelRequestSender({
    ensureControlSocket: async () => socket,
    controlDaemonPublicKey: () => "daemon-public-key",
    requireRelayTarget: () => ({ daemon_id: "daemon-1" }),
    supportsCommandEnvelope: () => true,
    pendingRequests,
    logTransport: () => {},
    encryptRelayPayload: async () => ({
      keypair: { publicKeyBase64: "pub", privateKey: {} as CryptoKey },
      payload: { sender_public_key: "pub", nonce: "0123456789abcdef", ciphertext: "AA==" } as EncryptedRelayPayload,
    }),
  })
  const cases = [
    { req: { KernelBrowser: { command: { op: "mirror_next", tab_id: "t1", generation: 1, subscription_id: "s1", after_sequence: 0 } } }, match: /^kb-mirror:/ },
    { req: { KernelBrowser: { command: { op: "display_ack", subscription_id: "d1", generation: 1 } } }, match: /^kb-display-ctl:/ },
    { req: { KernelBrowser: { command: { op: "room", session_id: "r1", command: { op: "display_input", subscription_id: "d1", generation: 1 } } } }, match: /^kb-display-ctl:/ },
    { req: { KernelBrowser: { command: { op: "room", session_id: "r1", command: { op: "mirror_input", tab_id: "t1", generation: 1 } } } }, match: /^kb-mirror:/ },
    { req: { KernelBrowser: { command: { op: "state" } } }, match: null },
    { req: { KernelBrowser: { command: { op: "state_wait", generation: 1 } } }, match: null },
    { req: { ListSessions: null }, match: null },
  ]
  const pending: Promise<unknown>[] = []
  for (let i = 0; i < cases.length; i++) {
    pending.push(sender.send(cases[i]!.req))
    await waitForArrayCount(sentFrames, i + 1)
    const id = sentFrames[i]!.request_id
    if (cases[i]!.match) assert.match(id, cases[i]!.match!)
    else assert.doesNotMatch(id, /^(?:kb-mirror|kb-display-ctl|local-auth):/)
    pendingRequests.take(id)!.resolve({ ok: true })
  }
  await Promise.all(pending)
})

test("Wi-Fi connect allows the owner card and join to finish and never replays on reconnect", async t => {
  const h = requestSenderHarness()
  t.after(() => h.pendingRequests.rejectAll("cleanup"))
  const response = h.sender.send({ Device: { command: { op: "wifi", action: "connect", ssid: "Home" } } })
  const rejected = assert.rejects(response, /Wi-Fi/)
  await waitForArrayCount(h.sentFrames, 1)
  assert.ok(h.pendingRequests.list("control")[0]!.timeoutMs > 90_000 + 30_000)
  assert.equal(await h.sender.replayPendingControlRequests(), 0)
  await rejected
  assert.equal(h.sentFrames.length, 1)
})

test("row 1436: CallUserAppView chariox.lease heartbeat never replays on reconnect while ordinary App calls still replay", async t => {
  const h = requestSenderHarness({ requestIds: ["lease-1", "call-1"], commandIds: ["cmd-lease", "cmd-call"], stableSocket: true })
  t.after(() => h.pendingRequests.rejectAll("cleanup"))
  const lease = h.sender.send({ CallUserAppView: { view_id: "user-app-1", method: "chariox.lease", input: {} } })
  const rejectedLease = assert.rejects(lease, /renewing App view lease/i)
  const appCall = h.sender.send<{ ok: true }>({ CallUserAppView: { view_id: "user-app-1", method: "list_messages", input: {} } })
  await waitForArrayCount(h.sentFrames, 2)

  h.reconnect()
  assert.equal(await h.sender.replayPendingControlRequests(), 1, "only the non-lease App call replays")
  await rejectedLease
  assert.equal(h.sentFrames.length, 3)
  assert.equal(JSON.parse(h.sentFrames[2] ?? "{}").request_id, "call-1")
  h.pendingRequests.take("call-1")!.resolve({ ok: true })
  assert.deepEqual(await appCall, { ok: true })
})
