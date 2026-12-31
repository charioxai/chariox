// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
import { BrowserKernelRenewalDeniedError } from "./browser-kernel-bootstrap-state.js"
import { BrowserAuthenticationGenerationFence } from "./browser-authentication-generation.js"
import { BrowserKernelLocalDirect } from "./browser-kernel-local-direct.js"
import assert from "node:assert/strict"
import { readFileSync } from "node:fs"
import test from "node:test"

function recordedWireReply(name: "provider-catalog" | "session-state"): Record<string, unknown> {
  return JSON.parse(readFileSync(new URL(`../../../apps/kernel/tests/client-wire/${name}.json`, import.meta.url), "utf8"))
}

import {
  BrowserKernelClient,
  kernelTransportTraceStorageKey,
  type BrowserKernelBootstrap,
} from "./browser-kernel-client.js"
import { BrowserKernelReconnectController } from "./browser-kernel-reconnect-controller.js"
import { BrowserKernelSubscriptionDirectory } from "./browser-kernel-subscription-directory.js"
import { BrowserKernelSubscriptionStore } from "./browser-kernel-subscriptions.js"
import { BrowserKernelHeartbeatWatchdog } from "./browser-kernel-heartbeat-watchdog.js"
import { BrowserKernelRequestSender } from "./browser-kernel-request-sender.js"
import { BrowserKernelRequestCorrelation } from "./browser-kernel-request-correlation.js"
import { BrowserKernelRequestError } from "./browser-kernel-errors.js"
import { KernelTargetPacing } from "./browser-kernel-target-pacing.js"
import type {
  BrowserKernelRequestIdentity,
  BrowserKernelRequestOptions,
} from "./browser-kernel-request-sender.js"

/** Applies the kernel's local-connection preference as a consent change does, then waits for the carrier switch. */
async function setLocalConnectionEnabled(client: BrowserKernelClient, direct: BrowserKernelLocalDirect, enabled: boolean): Promise<void> {
  const kernelRef = client.kernelRef()
  assert.ok(kernelRef, "client has a kernel ref")
  if (enabled) direct.enable(kernelRef)
  else direct.disable(kernelRef)
  await (client as unknown as { carrierSwitch: Promise<void> }).carrierSwitch
}

// opening/encrypting may outlast the first watchdog tick.
for (const tracked of [false, true]) for (const slow of ["connection", "encryption"] as const) {
  test(`control liveness watches a first request after slow ${slow} (tracked: ${tracked})`, async t => {
    t.mock.timers.enable({ apis: ["Date", "setTimeout"] })
    const client = new BrowserKernelClient(bootstrap())
    const internals = client as unknown as {
      socketLifecycle: { ensure(): Promise<WebSocket>; daemonPublicKey(): string }
      requestSender: { dependencies: { encryptRelayPayload: () => Promise<unknown> } }
      pendingRequests: BrowserKernelRequestCorrelation
      controlLiveness: { deps: { lost(reason: string): void } }
    }
    let release!: () => void
    const gate = new Promise<void>(resolve => { release = resolve })
    const writes: unknown[] = [], losses: string[] = []
    const socket = { readyState: WebSocket.OPEN, send: (frame: string) => writes.push(JSON.parse(frame)) } as unknown as WebSocket
    t.mock.method(internals.socketLifecycle, "ensure", async () => { if (slow === "connection") await gate; return socket })
    t.mock.method(internals.socketLifecycle, "daemonPublicKey", () => "test-public-key")
    internals.requestSender.dependencies.encryptRelayPayload = async () => {
      if (slow === "encryption") await gate
      return { keypair: { privateKey: {} as CryptoKey, publicKeyBase64: "test-key" },
        payload: { sender_public_key: "test-key", nonce: "test-nonce", ciphertext: "test-ciphertext" } }
    }
    t.mock.method(internals.controlLiveness.deps, "lost", (reason: string) => { losses.push(reason) })
    const pending = tracked ? client.sendWithRelayTarget({ CreateSession: {} }) : client.send({ CreateSession: {} })
    const settled = pending.catch(() => undefined)
    try {
      for (let i = 0; i < 30; i++) await Promise.resolve()
      t.mock.timers.tick(4_000)
      assert.equal(internals.pendingRequests.count("control"), 0)
      release()
      for (let i = 0; i < 50 && !writes.length; i++) await Promise.resolve()
      assert.equal(writes.length, 1, "the first command is physically written")
      assert.equal(internals.pendingRequests.count("control"), 1)
      for (let i = 0; i < 24 && losses.length === 0; i++) {
        t.mock.timers.tick(1_000)
        for (let j = 0; j < 10; j++) await Promise.resolve()
      }
      assert.equal(losses.length, 1, "silence recovers promptly, without waiting 600 seconds")
      assert.match(losses[0]!, /kernel did not answer/)
      assert.equal(writes.length, 2, "the watchdog sends a real probe through the sender")
    } finally { release(); await client.close(); await settled }
  })
}

// retiring an opening carrier sends no request payload.
for (const boundary of ["same identity", "authentication changed", "disposed", "second retirement", "real failure"] as const) {
  test(`socket preparation after retirement: ${boundary}`, async () => {
    const fence = new BrowserAuthenticationGenerationFence()
    const client = new BrowserKernelClient(bootstrap(), { authenticationGeneration: fence })
    const internals = client as unknown as { socketLifecycle: { ensure(): Promise<WebSocket> } }
    const replacement = {} as WebSocket
    let attempts = 0
    internals.socketLifecycle.ensure = async () => {
      attempts++
      if (attempts === 1) {
        if (boundary === "authentication changed") fence.advance()
        if (boundary === "disposed") await client.close()
        throw new Error(boundary === "real failure" ? "relay admission denied" : "stale browser websocket connection attempt")
      }
      if (boundary === "second retirement") throw new Error("stale browser websocket connection attempt")
      return replacement
    }
    try {
      if (boundary === "same identity") {
        await client.connect()
        assert.equal(attempts, 2, "a superseded pre-write attempt joins the replacement carrier")
      } else {
        await assert.rejects(client.connect(), boundary === "authentication changed" ? /stale browser authentication generation/
          : boundary === "disposed" ? /kernel client closed/
          : boundary === "real failure" ? /relay admission denied/ : /stale browser websocket connection attempt/)
        assert.equal(attempts, boundary === "second retirement" ? 2 : 1, "retry is bounded and never crosses identity/disposal or real admission failure")
      }
    } finally { await client.close() }
  })
}

test("ordinary client protocol hooks do not block automatic carrier replay", async () => {
  const client = new BrowserKernelClient(bootstrap())
  const internals = client as unknown as {
    requestSender: BrowserKernelRequestSender
    pendingRequests: BrowserKernelRequestCorrelation
  }
  internals.requestSender = new BrowserKernelRequestSender({
    ensureControlSocket: async () => ({ readyState: WebSocket.OPEN, send: () => {} } as unknown as WebSocket),
    controlDaemonPublicKey: () => "test-public-key",
    requireRelayTarget: () => ({ daemon_id: "daemon-1" }),
    supportsCommandEnvelope: () => true,
    pendingRequests: internals.pendingRequests,
    logTransport: () => {},
    encryptRelayPayload: async () => ({ keypair: { privateKey: {} as CryptoKey, publicKeyBase64: "test-key" },
      payload: { sender_public_key: "test-key", nonce: "test-nonce", ciphertext: "test-ciphertext" } }),
  })
  const response = client.send({ GetProviderCatalog: { provider: null, account_profiles: {} } })
  try {
    for (let i = 0; i < 10 && internals.pendingRequests.count("control") === 0; i++) await Promise.resolve()
    assert.equal(internals.pendingRequests.count("control"), 1)
    assert.equal(internals.requestSender.canReplayPendingControlRequests(), true)
  } finally {
    const pending = internals.pendingRequests.list("control")[0]
    if (pending) internals.pendingRequests.take(pending.requestId)?.resolve(recordedWireReply("provider-catalog"))
    await response
    await client.close()
  }
})

for (const request of [
  { ControlAppWorker: { action: "restart" } },
  { CreateDisposableWorker: {} },
]) test(`Local recovery waits for pending ${Object.keys(request)[0]}`, async (t) => {
  t.mock.timers.enable({ apis: ["setTimeout"] })
  const direct = new BrowserKernelLocalDirect({ bindingKeypair: async () => { throw new Error("unused") }, storage: null })
  direct.retryDelayMs = () => 30_000
  const client = new BrowserKernelClient({ ...bootstrap(926), localConnectionAvailable: true }, { localDirect: direct })
  const internals = client as unknown as {
    pendingRequests: BrowserKernelRequestCorrelation
    socketLifecycle: { ensure(): Promise<WebSocket>; carrier(): string; close(lane: string): Promise<void> }
    requestSender: { replayPendingControlRequests(): Promise<number> }
  }
  const closed: string[] = []
  let replays = 0
  let resolved = 0
  let rejected = 0
  internals.socketLifecycle.carrier = () => "relay"
  ;(internals.socketLifecycle as unknown as { stageLocal(): Promise<boolean> }).stageLocal = async () => true
  internals.socketLifecycle.ensure = async () => ({} as WebSocket)
  internals.socketLifecycle.close = async lane => { closed.push(lane) }
  internals.requestSender.replayPendingControlRequests = async () => { replays++; return 1 }
  internals.pendingRequests.register({ lane: "control", requestId: "mutation", commandId: "mutation-command",
    request, requestKind: Object.keys(request)[0]!, relayPrivateKey: null,
    timeoutMs: 600_000, timeoutMessage: "kernel request timed out",
    resolve: () => { resolved++ }, reject: () => { rejected++ } })
  const flush = async () => { for (let i = 0; i < 30; i++) await Promise.resolve() }
  try {
    direct.notifyCarrierChange()
    t.mock.timers.tick(30_100); await flush()
    assert.deepEqual(closed, [], "Local timer interrupted an accepted mutation")
    assert.equal(replays, 0)
    assert.equal(rejected, 0)
    internals.pendingRequests.take("mutation")?.resolve({ ok: true })
    t.mock.timers.tick(30_100); await flush()
    assert.equal(resolved, 1)
    assert.deepEqual(closed.sort(), ["control", "event", "inventory_event"])
    assert.equal(replays, 0, "settled mutation was replayed")
  } finally { await client.close() }
})

for (const op of ["mirror_next", "display_next", "display_ack", "state_wait"]) test(`a pending ${op} moves with the carrier switch instead of holding the client on the relay`, async (t) => {
  t.mock.timers.enable({ apis: ["setTimeout"] })
  const direct = new BrowserKernelLocalDirect({ bindingKeypair: async () => { throw new Error("unused") }, storage: null })
  direct.retryDelayMs = () => 30_000
  const client = new BrowserKernelClient({ ...bootstrap(926), localConnectionAvailable: true }, { localDirect: direct })
  const internals = client as unknown as {
    pendingRequests: BrowserKernelRequestCorrelation
    socketLifecycle: { ensure(): Promise<WebSocket>; carrier(): string; close(lane: string): Promise<void> }
    requestSender: { replayPendingControlRequests(): Promise<number>; canReplayCommands(): boolean }
  }
  const closed: string[] = []
  let replays = 0
  let rejected = 0
  internals.socketLifecycle.carrier = () => "relay"
  ;(internals.socketLifecycle as unknown as { stageLocal(): Promise<boolean> }).stageLocal = async () => true
  internals.socketLifecycle.ensure = async () => ({} as WebSocket)
  internals.socketLifecycle.close = async lane => { closed.push(lane) }
  internals.requestSender.replayPendingControlRequests = async () => { replays++; return 1 }
  internals.requestSender.canReplayCommands = () => true
  internals.pendingRequests.register({ lane: "control", requestId: "credit", commandId: "credit-command",
    request: { KernelBrowser: { command: { op, subscription_id: "stream-1", generation: 1, after_sequence: 4 } } },
    requestKind: "KernelBrowser", relayPrivateKey: null,
    timeoutMs: 600_000, timeoutMessage: "kernel request timed out",
    resolve: () => {}, reject: () => { rejected++ } })
  const flush = async () => { for (let i = 0; i < 30; i++) await Promise.resolve() }
  try {
    direct.notifyCarrierChange()
    t.mock.timers.tick(30_100); await flush()
    assert.deepEqual(closed.sort(), ["control", "event", "inventory_event"], "a stream read must not pin the client to the relay")
    assert.equal(rejected, 0, "the stream's read is replayed on the new carrier, not failed")
    assert.equal(replays, 1)
  } finally { await client.close() }
})

for (const requestKind of ["ControlAppWorker", "CreateDisposableWorker", "UninstallApp"]) {
  test(`a forced carrier switch definitively rejects pending ${requestKind}`, async () => {
    const direct = new BrowserKernelLocalDirect({ bindingKeypair: async () => { throw new Error("unused") }, storage: null })
    const client = new BrowserKernelClient({ ...bootstrap(502), localConnectionAvailable: true }, { localDirect: direct })
    const internals = client as unknown as {
      pendingRequests: BrowserKernelRequestCorrelation
      socketLifecycle: { ensure(): Promise<WebSocket>; close(lane: string): Promise<void> }
      requestSender: { replayPendingControlRequests(): Promise<number> }
    }
    let replays = 0
    let error: Error | undefined
    internals.socketLifecycle.ensure = async () => ({} as WebSocket)
    internals.socketLifecycle.close = async () => {}
    internals.requestSender.replayPendingControlRequests = async () => { replays++; return 1 }
    internals.pendingRequests.register({ lane: "control", requestId: "mutation", commandId: "mutation-command",
      request: { [requestKind]: {} }, requestKind, relayPrivateKey: null,
      timeoutMs: 600_000, timeoutMessage: "kernel request timed out",
      resolve: () => assert.fail("unacknowledged mutation settled successfully"), reject: value => { error = value } })
    try {
      await setLocalConnectionEnabled(client, direct, true)
      assert.equal(replays, 0)
      assert.equal(internals.pendingRequests.count("control"), 0, "mutation left in limbo")
      assert.match(error?.message ?? "", /not replayed.*check.*result/i)
    } finally { await client.close() }
  })
}

test("carrier retirement preserves a mutation sent on the replacement control socket", async () => {
  const direct = new BrowserKernelLocalDirect({ bindingKeypair: async () => { throw new Error("unused") }, storage: null })
  const client = new BrowserKernelClient({ ...bootstrap(502), localConnectionAvailable: true }, { localDirect: direct })
  const internals = client as unknown as {
    pendingRequests: BrowserKernelRequestCorrelation
    socketLifecycle: { ensure(): Promise<WebSocket>; close(lane: string): Promise<void> }
    requestSender: BrowserKernelRequestSender
  }
  let releaseClose!: () => void
  const closing = new Promise<void>(resolve => { releaseClose = resolve })
  const sent: Array<{ request_id: string }> = []
  const replacement = { readyState: WebSocket.OPEN, send: (data: string) => sent.push(JSON.parse(data)) } as unknown as WebSocket
  internals.socketLifecycle.ensure = async () => replacement
  internals.socketLifecycle.close = lane => lane === "control" ? closing : Promise.resolve()
  internals.requestSender = new BrowserKernelRequestSender({
    ensureControlSocket: async () => replacement,
    controlDaemonPublicKey: () => "test-public-key",
    requireRelayTarget: () => ({ daemon_id: "daemon-1" }),
    supportsCommandEnvelope: () => true, pendingRequests: internals.pendingRequests, logTransport: () => {},
    encryptRelayPayload: async () => ({ keypair: { privateKey: {} as CryptoKey, publicKeyBase64: "test-key" },
      payload: { sender_public_key: "test-key", nonce: "test-nonce", ciphertext: "test-ciphertext" } }),
  })
  const switching = setLocalConnectionEnabled(client, direct, true)
  for (let i = 0; i < 20; i++) await Promise.resolve()
  const mutation = client.send({ SubmitPrompt: { session_id: "session-1", prompt: "once" } })
  const outcome = mutation.then(value => ({ value }), error => ({ error }))
  try {
    for (let i = 0; i < 20; i++) await Promise.resolve()
    assert.equal(sent.length, 1, "mutation must write on the replacement socket")
    releaseClose()
    await switching
    const pending = internals.pendingRequests.take(sent[0]!.request_id)
    assert(pending, "retired-lane cleanup discarded the replacement mutation")
    const response = { PromptSubmitted: { outcome: "started" } }
    pending.resolve(response)
    assert.deepEqual(await outcome, { value: response })
    assert.equal(sent.length, 1, "the replacement mutation was replayed")
  } finally {
    releaseClose()
    for (const pending of internals.pendingRequests.list("control")) internals.pendingRequests.take(pending.requestId)?.resolve({})
    await Promise.allSettled([mutation, switching])
    await client.close()
  }
})

test("explicit typing identity survives separate sends after a lost response", async () => {
  const client = new BrowserKernelClient(bootstrap())
  const identity = {commandId:"uncertain-key"}, seen:BrowserKernelRequestIdentity[]=[]
  let calls=0
  const internals=client as unknown as {requestSender: {createCommandIdentity():BrowserKernelRequestIdentity;canReplayCommands():boolean;send<T>(request:unknown,options:BrowserKernelRequestOptions,identity:BrowserKernelRequestIdentity):Promise<T>}}
  internals.requestSender={createCommandIdentity:()=>({commandId:"wrong-new-command"}),canReplayCommands:()=>true,send:async<T>(_request:unknown,_options:BrowserKernelRequestOptions,current:BrowserKernelRequestIdentity)=>{
    seen.push(current);if(++calls===1)throw Error("kernel request timed out");return {} as T
  }}
  const request={KernelBrowser:{command:{op:"mirror_input",action:{kind:"text",text:"a"}}}}
  try { await assert.rejects(client.send(request,{commandIdentity:identity,retryOnTimeout:false}),/timed out/)
    await client.send(request,{commandIdentity:identity,retryOnTimeout:false})
    assert.deepEqual(seen,[identity,identity]);assert(seen.every(i=>i===identity))
  } finally {await client.close()}
})

// A busy Room window held 51 000 console messages after a few hours, nearly all of them these per-request lines.
test("per-request transport tracing is silent by default and a developer flag brings it back", async t => {
  const written: string[] = []
  for (const level of ["debug", "info", "warn"] as const) t.mock.method(console, level, (message: string) => { written.push(`${level} ${message.split(" ")[1]}`) })
  const stored = new Map<string, string>()
  const original = Object.getOwnPropertyDescriptor(globalThis, "localStorage")
  Object.defineProperty(globalThis, "localStorage", { configurable: true, value: { getItem: (key: string) => stored.get(key) ?? null } })
  t.after(() => { if (original) Object.defineProperty(globalThis, "localStorage", original); else delete (globalThis as { localStorage?: unknown }).localStorage })
  const client = new BrowserKernelClient(bootstrap())
  const internals = client as unknown as Record<"requestSender" | "relayResponseHandler" | "relayEventHandler", { dependencies: { logTransport(level: string, event: string, fields: Record<string, unknown>): void } }>
  const trace = () => {
    internals.requestSender.dependencies.logTransport("debug", "relay_request_sent", {})
    internals.relayResponseHandler.dependencies.logTransport("debug", "relay_request_succeeded", {})
    internals.relayEventHandler.dependencies.logTransport("debug", "relay_event_delivered", {})
    internals.relayEventHandler.dependencies.logTransport("debug", "relay_inventory_event_delivered", {})
    internals.relayResponseHandler.dependencies.logTransport("warn", "relay_request_failed", {})
  }
  trace()
  assert.deepEqual(written, ["warn relay_request_failed"], "by default only the warning is logged")
  written.length = 0
  stored.set(kernelTransportTraceStorageKey, "1")
  trace()
  assert.deepEqual(written, ["debug relay_request_sent", "debug relay_request_succeeded", "debug relay_event_delivered", "debug relay_inventory_event_delivered"], "the warning was already logged once by this client, so its repeat is only counted")
})

test("a client logs the first warning of each kind in full and summarises the repeats once per window", async t => {
  t.mock.timers.enable({ apis: ["setTimeout"] })
  const written: { message: string; fields: Record<string, unknown> }[] = []
  t.mock.method(console, "warn", (message: string, fields: Record<string, unknown>) => { written.push({ message: message.split(" ").slice(0, 2).join(" "), fields }) })
  const client = new BrowserKernelClient(bootstrap())
  const warn = (event: string) => (client as unknown as { logTransport(level: string, event: string, fields: Record<string, unknown>): void }).logTransport("warn", event, {})
  try {
    for (let attempt = 0; attempt < 12; attempt++) warn("relay_event_reconnect_failed")
    warn("relay_websocket_connect_failed")
    assert.deepEqual(written.map(line => line.message), ["[chariox:kernel-transport] relay_event_reconnect_failed", "[chariox:kernel-transport] relay_websocket_connect_failed"], "twelve identical failures and one other make two warnings")
    t.mock.timers.tick(30_000)
    assert.deepEqual(written.slice(2).map(line => [line.message, line.fields.repeats]), [["[chariox:kernel-transport] repeated", { relay_event_reconnect_failed: 11 }]], "and one summary")
  } finally { await client.close() }
})

test("browser kernel timeout retry preserves the original command identity", async () => {
  const client = new BrowserKernelClient(bootstrap())
  const identities: BrowserKernelRequestIdentity[] = []
  const requests: unknown[] = []
  let sendCount = 0
  let closeCount = 0
  const internals = client as unknown as {
    requestSender: {
      createCommandIdentity(): BrowserKernelRequestIdentity
      canReplayCommands(): boolean
      send<T>(
        request: unknown,
        options: BrowserKernelRequestOptions,
        identity: BrowserKernelRequestIdentity,
      ): Promise<T>
    }
    socketLifecycle: { close(lane: "control"): Promise<void>; clear(lane: "control"): void }
  }
  internals.requestSender = {
    createCommandIdentity: () => ({ commandId: "stable-submit-command" }),
    canReplayCommands: () => true,
    send: async <T>(request: unknown, _options: BrowserKernelRequestOptions, identity: BrowserKernelRequestIdentity) => {
      requests.push(request)
      identities.push(identity)
      sendCount += 1
      if (sendCount === 1) {
        throw new Error("kernel request timed out")
      }
      return { PromptSubmitted: { outcome: { Started: { prompt: { id: "prompt-133" } } } } } as T
    },
  }
  internals.socketLifecycle = {
    close: async (lane) => {
      assert.equal(lane, "control")
      closeCount += 1
    },
    clear: () => undefined,
  }
  const request = {
    SubmitPrompt: {
      session_id: "session-1",
      attachment_id: "attachment-1",
      target_agent_id: "agent-1",
      prompt: "main",
      attachments: [],
    },
  }

  const response = await client.send(request, { timeoutMs: 10_000, retryOnTimeout: true })

  assert.deepEqual(response, {
    PromptSubmitted: { outcome: { Started: { prompt: { id: "prompt-133" } } } },
  })
  assert.deepEqual(requests, [request, request])
  assert.deepEqual(identities, [
    { commandId: "stable-submit-command" },
    { commandId: "stable-submit-command" },
  ])
  assert.equal(closeCount, 1)
})

test("browser kernel does not retry timed-out requests without command envelope support", async () => {
  const client = new BrowserKernelClient(bootstrap())
  let sendCount = 0
  let closeCount = 0
  const internals = client as unknown as {
    requestSender: {
      createCommandIdentity(): BrowserKernelRequestIdentity
      canReplayCommands(): boolean
      send<T>(
        request: unknown,
        options: BrowserKernelRequestOptions,
        identity: BrowserKernelRequestIdentity,
      ): Promise<T>
    }
    socketLifecycle: { close(lane: "control"): Promise<void>; clear(lane: "control"): void }
  }
  internals.requestSender = {
    createCommandIdentity: () => ({ commandId: "legacy-command" }),
    canReplayCommands: () => false,
    send: async <T>() => {
      sendCount += 1
      throw new Error("kernel request timed out")
    },
  }
  internals.socketLifecycle = {
    close: async () => {
      closeCount += 1
    },
    clear: () => undefined,
  }

  await assert.rejects(
    () => client.send({ SubmitPrompt: { prompt: "main" } }, { retryOnTimeout: true }),
    /kernel request timed out/,
  )
  assert.equal(sendCount, 1)
  assert.equal(closeCount, 0)
})

test("browser kernel retries raw after a target rejects the command envelope before dispatch", async () => {
  const client = new BrowserKernelClient(bootstrap(333))
  const envelopeSupport: boolean[] = []
  const identities: BrowserKernelRequestIdentity[] = []
  const internals = client as unknown as {
    commandEnvelopeSupported: boolean
    requestSender: {
      createCommandIdentity(): BrowserKernelRequestIdentity
      canReplayCommands(): boolean
      send<T>(
        request: unknown,
        options: BrowserKernelRequestOptions,
        identity: BrowserKernelRequestIdentity,
      ): Promise<T>
    }
  }
  internals.requestSender = {
    createCommandIdentity: () => ({ commandId: "stable-command" }),
    canReplayCommands: () => internals.commandEnvelopeSupported,
    send: async <T>(_request: unknown, _options: BrowserKernelRequestOptions, identity: BrowserKernelRequestIdentity) => {
      envelopeSupport.push(internals.commandEnvelopeSupported)
      identities.push(identity)
      if (envelopeSupport.length === 1) {
        throw new BrowserKernelRequestError({
          code: "invalid_request",
          retryable: false,
          message: "invalid relay request payload: unknown variant `command_id`, expected one of `ListSessions`, `GetProviderCatalog`",
        })
      }
      return { SessionsListed: { sessions: [] } } as T
    },
  }

  const response = await client.send({ ListSessions: {} })

  assert.deepEqual(response, { SessionsListed: { sessions: [] } })
  assert.deepEqual(envelopeSupport, [true, false])
  assert.deepEqual(identities, [
    { commandId: "stable-command" },
    { commandId: "stable-command" },
  ])
})

test("browser kernel retries raw after an older parser reports an invalid envelope map", async () => {
  const client = new BrowserKernelClient(bootstrap(333))
  const envelopeSupport: boolean[] = []
  const internals = client as unknown as {
    commandEnvelopeSupported: boolean
    requestSender: {
      createCommandIdentity(): BrowserKernelRequestIdentity
      canReplayCommands(): boolean
      send<T>(
        request: unknown,
        options: BrowserKernelRequestOptions,
        identity: BrowserKernelRequestIdentity,
      ): Promise<T>
    }
  }
  internals.requestSender = {
    createCommandIdentity: () => ({ commandId: "stable-invalid-map-command" }),
    canReplayCommands: () => internals.commandEnvelopeSupported,
    send: async <T>() => {
      envelopeSupport.push(internals.commandEnvelopeSupported)
      if (envelopeSupport.length === 1) {
        throw new BrowserKernelRequestError({
          code: "invalid_request",
          retryable: false,
          message: "invalid relay request payload: invalid type: map, expected a local daemon request variant",
        })
      }
      return { SessionsListed: { sessions: [] } } as T
    },
  }

  const response = await client.send({ ListSessions: {} })

  assert.deepEqual(response, { SessionsListed: { sessions: [] } })
  assert.deepEqual(envelopeSupport, [true, false])
})

test("browser kernel preserves replay for current-kernel payload and decryption failures", async () => {
  const messages = [
    "invalid relay request payload: unable to decrypt request payload",
    "invalid relay request payload: unknown variant `ImaginaryRequest`, expected one of `ListSessions`, `GetProviderCatalog`",
  ]

  for (const message of messages) {
    const client = new BrowserKernelClient(bootstrap(333))
    let sendCount = 0
    const internals = client as unknown as {
      commandEnvelopeSupported: boolean
      requestSender: {
        createCommandIdentity(): BrowserKernelRequestIdentity
        canReplayCommands(): boolean
        send<T>(
          request: unknown,
          options: BrowserKernelRequestOptions,
          identity: BrowserKernelRequestIdentity,
        ): Promise<T>
      }
    }
    internals.requestSender = {
      createCommandIdentity: () => ({ commandId: "current-kernel-command" }),
      canReplayCommands: () => internals.commandEnvelopeSupported,
      send: async <T>() => {
        sendCount += 1
        throw new BrowserKernelRequestError({
          code: "invalid_request",
          retryable: false,
          message,
        })
      },
    }

    await assert.rejects(() => client.send({ ListSessions: {} }), new RegExp(message.replace(/[.*+?^${}()|[\]\\]/g, "\\$&")))
    assert.equal(sendCount, 1)
    assert.equal(internals.commandEnvelopeSupported, true)
  }
})

test("browser kernel does not apply a legacy envelope rejection to a refreshed target", async () => {
  const refreshedBase = bootstrap(333)
  const refreshed: BrowserKernelBootstrap = {
    ...refreshedBase,
    target: {
      ...refreshedBase.target,
      daemonId: "daemon-2",
      kernelRef: "kernel-2",
    },
  }
  const client = new BrowserKernelClient(bootstrap(333), {
    refreshBootstrap: async () => refreshed,
  })
  let sendCount = 0
  const internals = client as unknown as {
    bootstrapState: { refreshNow(): Promise<void> }
    requestSender: {
      createCommandIdentity(): BrowserKernelRequestIdentity
      canReplayCommands(): boolean
      send<T>(
        request: unknown,
        options: BrowserKernelRequestOptions,
        identity: BrowserKernelRequestIdentity,
      ): Promise<T>
    }
  }
  internals.requestSender = {
    createCommandIdentity: () => ({ commandId: "old-target-command" }),
    canReplayCommands: () => true,
    send: async <T>() => {
      sendCount += 1
      await internals.bootstrapState.refreshNow()
      throw new BrowserKernelRequestError({
        code: "invalid_request",
        retryable: false,
        message: "invalid relay request payload: unknown variant `command_id`, expected one of `ListSessions`",
      })
    },
  }

  await assert.rejects(() => client.send({ ListSessions: {} }), /unknown variant `command_id`/)
  assert.equal(sendCount, 1)
})

test("browser kernel refreshes command replay support when protocol capability changes", async () => {
  const client = new BrowserKernelClient(bootstrap(147), {
    refreshBootstrap: async () => bootstrap(148),
  })
  const internals = client as unknown as {
    bootstrapState: { refreshNow(): Promise<void> }
    requestSender: { canReplayCommands(): boolean }
  }

  assert.equal(internals.requestSender.canReplayCommands(), false)
  await internals.bootstrapState.refreshNow()
  assert.equal(internals.requestSender.canReplayCommands(), true)
})

test("browser kernel exposes its own refreshed protocol version", async () => {
  const client = new BrowserKernelClient(bootstrap(393), {
    refreshBootstrap: async () => bootstrap(394),
  })
  const internals = client as unknown as { bootstrapState: { refreshNow(): Promise<void> } }
  assert.equal(client.localDaemonProtocolVersion, 393)
  await internals.bootstrapState.refreshNow()
  assert.equal(client.localDaemonProtocolVersion, 394)
})

test("browser kernel retries a concurrent envelope rejection after another request downgraded the client", async () => {
  const client = new BrowserKernelClient(bootstrap(333))
  let sendCount = 0
  const internals = client as unknown as {
    commandEnvelopeSupported: boolean
    requestSender: {
      createCommandIdentity(): BrowserKernelRequestIdentity
      canReplayCommands(): boolean
      send<T>(
        request: unknown,
        options: BrowserKernelRequestOptions,
        identity: BrowserKernelRequestIdentity,
      ): Promise<T>
    }
  }
  internals.requestSender = {
    createCommandIdentity: () => ({ commandId: "concurrent-command" }),
    canReplayCommands: () => internals.commandEnvelopeSupported,
    send: async <T>() => {
      sendCount += 1
      if (sendCount === 1) {
        internals.commandEnvelopeSupported = false
        throw new BrowserKernelRequestError({
          code: "invalid_request",
          retryable: false,
          message: "invalid relay request payload: unknown variant `command_id`, expected one of `ListSessions`",
        })
      }
      return { RoomListSnapshot: { snapshot: {} } } as T
    },
  }

  const response = await client.send({ GetRoomListSnapshot: null })

  assert.deepEqual(response, { RoomListSnapshot: { snapshot: {} } })
  assert.equal(sendCount, 2)
})

test("browser kernel does not retry a raw request rejected as invalid", async () => {
  const client = new BrowserKernelClient(bootstrap(147))
  let sendCount = 0
  const internals = client as unknown as {
    requestSender: {
      createCommandIdentity(): BrowserKernelRequestIdentity
      canReplayCommands(): boolean
      send<T>(
        request: unknown,
        options: BrowserKernelRequestOptions,
        identity: BrowserKernelRequestIdentity,
      ): Promise<T>
    }
  }
  internals.requestSender = {
    createCommandIdentity: () => ({ commandId: "raw-invalid-command" }),
    canReplayCommands: () => false,
    send: async <T>() => {
      sendCount += 1
      throw new BrowserKernelRequestError({
        code: "invalid_request",
        retryable: false,
        message: "invalid relay request payload: invalid type: map",
      })
    },
  }

  await assert.rejects(
    () => client.send({ ListSessions: {} }),
    /invalid relay request payload/,
  )
  assert.equal(sendCount, 1)
})

test("browser kernel tracked timeout retry returns the successful attempt's relay target", async () => {
  const client = new BrowserKernelClient(bootstrap())
  const identities: BrowserKernelRequestIdentity[] = []
  let sendCount = 0
  let closeCount = 0
  const internals = client as unknown as {
    requestSender: {
      createCommandIdentity(): BrowserKernelRequestIdentity
      canReplayCommands(): boolean
      sendTracked<T>(
        request: unknown,
        options: BrowserKernelRequestOptions,
        identity: BrowserKernelRequestIdentity,
      ): Promise<{ response: T; relayTarget: { daemon_id: string } }>
    }
    socketLifecycle: { close(lane: "control"): Promise<void>; clear(lane: "control"): void }
  }
  internals.requestSender = {
    createCommandIdentity: () => ({ commandId: "stable-invite-command" }),
    canReplayCommands: () => true,
    sendTracked: async <T>(
      _request: unknown,
      _options: BrowserKernelRequestOptions,
      identity: BrowserKernelRequestIdentity,
    ) => {
      identities.push(identity)
      sendCount += 1
      if (sendCount === 1) {
        throw new Error("kernel request timed out")
      }
      return {
        response: { SessionInviteCreated: { invite: { invite_token: "token" } } } as T,
        relayTarget: { daemon_id: "daemon-2" },
      }
    },
  }
  internals.socketLifecycle = {
    close: async (lane) => {
      assert.equal(lane, "control")
      closeCount += 1
    },
    clear: () => undefined,
  }

  const tracked = await client.sendWithRelayTarget<Record<string, unknown>>(
    { CreateSessionInvite: { session_id: "session-1" } },
    { retryOnTimeout: true },
  )

  assert.equal(tracked.relayTarget.daemon_id, "daemon-2")
  assert.deepEqual(identities, [
    { commandId: "stable-invite-command" },
    { commandId: "stable-invite-command" },
  ])
  assert.equal(closeCount, 1)
})

test("browser kernel arms liveness immediately after subscription acknowledgement", async () => {
  const client = new BrowserKernelClient(bootstrap())
  const armedSubscriptions: string[] = []
  const subscriptions: string[] = []
  const internals = client as unknown as {
    subscriptionController: {
      subscribeToKernelEvents(sessionId: string, attachmentId: string): Promise<void>
      subscribeToRoomList(): Promise<void>
    }
    heartbeatWatchdog: { noteActivity(lane: "event" | "inventory_event", watchKey?: string): void }
    reconnectController: { clear(): void }
  }
  internals.subscriptionController = {
    subscribeToKernelEvents: async (sessionId, attachmentId) => {
      subscriptions.push(`${sessionId}:${attachmentId}`)
    },
    subscribeToRoomList: async () => {
      subscriptions.push("inventory")
    },
  }
  internals.heartbeatWatchdog = {
    noteActivity: (lane, watchKey = lane) => armedSubscriptions.push(`${lane}:${watchKey}`),
  }
  internals.reconnectController = { clear: () => undefined }

  await client.subscribeToKernelEvents("session-1", "attachment-1")
  await client.subscribeToRoomList()
  await client.resumeRoomList()

  assert.deepEqual(subscriptions, ["session-1:attachment-1", "inventory", "inventory"])
  assert.deepEqual(armedSubscriptions, ["event:event", "inventory_event:inventory_event", "inventory_event:inventory_event"])
})

test("browser kernel records the heartbeat of any subscription as activity of its lane", () => {
  const client = new BrowserKernelClient(bootstrap())
  const activity: string[] = []
  const internals = client as unknown as {
    heartbeatWatchdog: { noteActivity(lane: "event" | "inventory_event", watchKey?: string): void }
    emitKernelEvent(
      event: { readonly event: string; readonly session_id?: string },
      context: {
        readonly scope: "session" | "room_list"
        readonly sessionId: string
        readonly attachmentId: string
      },
      lane: "event" | "inventory_event",
    ): void
  }
  internals.heartbeatWatchdog = {
    noteActivity: (lane, watchKey = lane) => activity.push(`${lane}:${watchKey}`),
  }

  internals.emitKernelEvent(
    { event: "heartbeat", session_id: "session-1" },
    { scope: "session", sessionId: "session-1", attachmentId: "attachment-1" },
    "event",
  )
  internals.emitKernelEvent(
    { event: "heartbeat", session_id: "session-2" },
    { scope: "session", sessionId: "session-2", attachmentId: "attachment-2" },
    "event",
  )
  internals.emitKernelEvent(
    { event: "room_list_changed" },
    { scope: "room_list", sessionId: "", attachmentId: "" },
    "inventory_event",
  )

  assert.deepEqual(activity, ["event:event", "event:event", "inventory_event:inventory_event"])
})

test("browser kernel stops event liveness after a close has entered reconnect", () => {
  const client = new BrowserKernelClient(bootstrap())
  const stoppedLanes: Array<"event" | "inventory_event" | undefined> = []
  const reconnectClosures: unknown[] = []
  const internals = client as unknown as {
    heartbeatWatchdog: { stopLane(lane: "event" | "inventory_event"): void }
    reconnectController: {
      canRecover(): boolean
      handleEventSocketClosed(input: unknown): void
    }
    socketLifecycle: { clear(lane: "control" | "event" | "inventory_event"): void }
  }
  internals.heartbeatWatchdog = {
    stopLane: (lane) => stoppedLanes.push(lane),
  }
  internals.reconnectController = {
    canRecover: () => true,
    handleEventSocketClosed: (input) => reconnectClosures.push(input),
  }
  internals.socketLifecycle = {
    clear: () => undefined,
  }

  ;(client as unknown as {
    handleSocketClosed(
      lane: "control" | "event" | "inventory_event",
      message: string,
      diagnostic: Record<string, unknown>,
    ): void
  }).handleSocketClosed("event", "socket closed", { code: 1006, wasClean: false })

  assert.deepEqual(stoppedLanes, ["event"])
  assert.equal(reconnectClosures.length, 1)
})

test("browser kernel heartbeat timeout does not re-close an already closed event socket", () => {
  const client = new BrowserKernelClient(bootstrap())
  let closeCalls = 0
  let reconnectCloseCalls = 0
  const stoppedLanes: Array<"event" | "inventory_event" | undefined> = []
  const internals = client as unknown as {
    heartbeatWatchdog: {
      stop(watchKey?: string): void
      stopLane(lane: "event" | "inventory_event"): void
    }
    reconnectController: {
      canRecoverLane(lane: "event" | "inventory_event"): boolean
      handleEventSocketClosed(input: unknown): void
    }
    socketLifecycle: {
      isOpen(lane: "event" | "inventory_event"): boolean
      close(lane: "event" | "inventory_event"): Promise<void>
    }
  }
  internals.heartbeatWatchdog = {
    stop: () => undefined,
    stopLane: (lane) => stoppedLanes.push(lane),
  }
  internals.reconnectController = {
    canRecoverLane: () => true,
    handleEventSocketClosed: () => {
      reconnectCloseCalls += 1
    },
  }
  internals.socketLifecycle = {
    isOpen: () => false,
    close: async () => {
      closeCalls += 1
    },
  }

  ;(client as unknown as {
    handleHeartbeatTimeout(lane: "event" | "inventory_event", watchKey: string): void
  }).handleHeartbeatTimeout("event", "session:session-1:attachment-1")

  assert.deepEqual(stoppedLanes, ["event"])
  assert.equal(closeCalls, 0)
  assert.equal(reconnectCloseCalls, 0)
})

test("browser kernel resumes only the ended subscription without closing the open lane socket", () => {
  const client = new BrowserKernelClient(bootstrap())
  const closedLanes: string[] = []
  const endedCalls: Array<{ lane: string; subscription: { sessionId: string; attachmentId: string; scope: string }; message: string; recoverable: boolean }> = []
  const internals = client as unknown as {
    reconnectController: {
      canRecoverLane(lane: "event" | "inventory_event"): boolean
      handleSubscriptionEnded(input: { lane: string; subscription: { sessionId: string; attachmentId: string; scope: string }; message: string; recoverable: boolean }): void
    }
    socketLifecycle: { isOpen(lane: "event" | "inventory_event"): boolean; close(lane: "event" | "inventory_event"): Promise<void> }
  }
  internals.reconnectController = {
    canRecoverLane: () => true,
    handleSubscriptionEnded: (input) => endedCalls.push(input),
  }
  internals.socketLifecycle = { isOpen: () => true, close: async (lane) => { closedLanes.push(lane) } }

  ;(client as unknown as {
    handleSubscriptionEnded(lane: "inventory_event", subscription: { sessionId: string; attachmentId: string; scope: string }): void
  }).handleSubscriptionEnded("inventory_event", { sessionId: "__room_list__", attachmentId: "__room_list__", scope: "room_list" })

  assert.deepEqual(closedLanes, [], "ending one subscription on an open lane must not close the socket or disturb sibling subscriptions")
  assert.deepEqual(endedCalls.map(({ lane, subscription, message, recoverable }) => ({ lane, subscription, message, recoverable })), [
    {
      lane: "inventory_event",
      subscription: { sessionId: "__room_list__", attachmentId: "__room_list__", scope: "room_list" },
      message: "kernel subscription ended",
      recoverable: true,
    },
  ])
})

test("row 2335: stopping the last bound subscription on event lane stops its heartbeat watchdog and suppresses stale pageShown timeout", () => {
  const client = new BrowserKernelClient(bootstrap())
  const stoppedLanes: string[] = []
  let heartbeatTimeouts = 0
  const eventSub = {
    key: "session:s1:a1",
    sessionId: "s1",
    attachmentId: "a1",
    scope: "session" as const,
    relaySubscriptionId: "sub-1",
    relayKeypair: { privateKey: {} as CryptoKey, publicKeyBase64: "pk" },
    lastReceivedEventId: 1,
  }
  const internals = client as unknown as {
    subscriptionController: { directory: { values(): typeof eventSub[] } }
    heartbeatWatchdog: { stopLane(lane: "event" | "inventory_event"): void; tighten(lane: "event" | "inventory_event", delayMs: number): void }
    reconnectController: {
      canRecoverLane(lane: "event" | "inventory_event"): boolean
      handleSubscriptionEnded(input: { subscription: typeof eventSub }): void
      linkRestored(): void
    }
    socketLifecycle: { isOpen(lane: "event" | "inventory_event"): boolean; isCurrentOpen(lane: "control" | "event" | "inventory_event"): boolean }
    localRetry: { schedule(a: boolean, b: boolean): void }
    controlReplaySupervisor: { linkRestored(): void }
    lastEventLaneInboundAtMs: number
    handleHeartbeatTimeout(): void
    pageShown(): void
  }
  internals.subscriptionController = { directory: { values: () => [eventSub] } }
  internals.heartbeatWatchdog = { stopLane: lane => stoppedLanes.push(lane), tighten: () => undefined }
  internals.reconnectController = {
    canRecoverLane: () => true,
    handleSubscriptionEnded: ({ subscription }) => { subscription.relayKeypair = null as never },
    linkRestored: () => undefined,
  }
  internals.socketLifecycle = { isOpen: () => true, isCurrentOpen: lane => lane === "event" }
  internals.localRetry = { schedule: () => undefined }
  internals.controlReplaySupervisor = { linkRestored: () => undefined }
  internals.lastEventLaneInboundAtMs = Date.now() - 60_000
  internals.handleHeartbeatTimeout = () => { heartbeatTimeouts += 1 }

  ;(client as unknown as {
    handleSubscriptionEnded(lane: "event", subscription: typeof eventSub): void
  }).handleSubscriptionEnded("event", eventSub)
  assert.deepEqual(stoppedLanes, ["event"], "lane with zero remaining bound subscriptions must stop its heartbeat watchdog")

  const prevDoc = globalThis.document
  ;(globalThis as { document?: unknown }).document = { visibilityState: "visible" }
  try {
    internals.pageShown()
  } finally {
    ;(globalThis as { document?: unknown }).document = prevDoc
  }
  assert.equal(heartbeatTimeouts, 0, "pageShown must not fire heartbeat timeout on a lane with zero bound subscriptions")
})

test("browser kernel rearms event liveness after a reconnect subscription acknowledgement", async () => {
  const client = new BrowserKernelClient(bootstrap())
  const armedSubscriptions: string[] = []
  const internals = client as unknown as {
    subscriptionController: {
      sendRelaySubscribe(subscription: {
        key: string
        scope: "session" | "room_list"
      }, resumeFromEventId: number | null): Promise<void>
    }
    heartbeatWatchdog: { noteActivity(lane: "event" | "inventory_event", watchKey?: string): void }
    reconnectController: {
      dependencies: {
        sendRelaySubscribe(subscription: {
          key: string
          scope: "session" | "room_list"
        }, resumeFromEventId: number | null): Promise<void>
      }
    }
  }
  internals.subscriptionController = {
    sendRelaySubscribe: async () => undefined,
  }
  internals.heartbeatWatchdog = {
    noteActivity: (lane, watchKey = lane) => armedSubscriptions.push(`${lane}:${watchKey}`),
  }

  await internals.reconnectController.dependencies.sendRelaySubscribe(
    { key: "session:session-1:attachment-1", scope: "session" },
    42,
  )

  assert.deepEqual(armedSubscriptions, ["event:event"])
})

test("a poll that finds the Room list subscription already live does not count as proof the socket is alive", async () => {
  const client = new BrowserKernelClient(bootstrap())
  const armed: string[] = []
  const internals = client as unknown as {
    subscriptionController: { subscribeToRoomList(): Promise<"subscribed" | "reused"> }
    heartbeatWatchdog: { noteActivity(lane: "event" | "inventory_event", watchKey?: string): void }
  }
  let outcome: "subscribed" | "reused" = "reused"
  internals.subscriptionController = { subscribeToRoomList: async () => outcome }
  internals.heartbeatWatchdog = { noteActivity: (lane, watchKey = lane) => armed.push(`${lane}:${watchKey}`) }

  // The directory polls every 15 s, the watchdog's own timeout: re-arming on every poll would keep a silent socket forever.
  await client.subscribeToRoomList()
  await client.resumeRoomList()
  assert.deepEqual(armed, [])
  outcome = "subscribed"
  await client.subscribeToRoomList()
  assert.deepEqual(armed, ["inventory_event:inventory_event"])
})

test("browser kernel keeps an active subscription alive for authenticated events without heartbeats", async () => {
  const client = new BrowserKernelClient(bootstrap())
  const clock = fakeTimer()
  const timedOut: string[] = []
  const watchdog = new BrowserKernelHeartbeatWatchdog({
    timeoutMs: 15_000,
    isActive: () => true,
    onTimeout: (_lane, watchKey) => timedOut.push(watchKey),
    timer: clock.timer,
  })
  const owner = {}
  const received: string[] = []
  client.onKernelEvent((event) => received.push(event.event))
  const internals = client as unknown as {
    heartbeatWatchdog: BrowserKernelHeartbeatWatchdog
    eventDispatcher: { registerOwner(owner: object): void }
    emitKernelEvent(
      event: { readonly event: string; readonly [key: string]: unknown },
      context: {
        readonly scope: "session"
        readonly sessionId: string
        readonly attachmentId: string
        readonly eventId: number
      },
      lane: "event",
      owner: object,
    ): void
  }
  internals.heartbeatWatchdog = watchdog
  internals.eventDispatcher.registerOwner(owner)

  // This is the same post-authentication seam used by the relay event handler.
  // The event lane remains healthy even when heartbeats are absent because any
  // authenticated event proves that the subscription is still receiving data.
  for (const [eventId, event] of [
    [1, { event: "terminal_output", records: [] }],
    [2, { event: "assistant_message_completed", session_id: "session-1", provider_run_id: "run-1" }],
    [3, { event: "runtime_notices", notices: [] }],
  ] as const) {
    const staleTimerId = clock.timers[0]?.id
    internals.emitKernelEvent(event, {
      scope: "session",
      sessionId: "session-1",
      attachmentId: "attachment-1",
      eventId,
    }, "event", owner)
    if (staleTimerId !== undefined) {
      clock.fireCleared(staleTimerId)
    }
    assert.deepEqual(timedOut, [])
  }

  assert.deepEqual(received, ["terminal_output", "assistant_message_completed", "runtime_notices"])
  assert.equal(clock.timers.length, 1)

  // With the active subscription now silent, the same bounded watchdog must
  // trip once and continue watching for the reconnect path.
  clock.fire()
  assert.deepEqual(timedOut, ["event"])
  assert.equal(clock.timers.length, 1)
})

function bootstrap(localDaemonProtocolVersion?: number): BrowserKernelBootstrap {
  return {
    relayUrl: "wss://relay.example/socket",
    relayToken: "token",
    relayTokenExpiresAt: "2999-01-01T00:00:00.000Z",
    target: {
      kernelRef: "kernel-1",
      daemonId: "daemon-1",
      name: "daemon",
      status: "online",
      ...(localDaemonProtocolVersion === undefined ? {} : { localDaemonProtocolVersion }),
    },
  }
}

type FakeTimer = {
  id: number
  callback: () => void
  delayMs: number
}

function fakeTimer() {
  const timers: FakeTimer[] = []
  const callbacks = new Map<number, () => void>()
  let nextId = 1
  return {
    timers,
    timer: {
      setTimeout(callback: () => void, delayMs: number): number {
        const id = nextId++
        timers.push({ id, callback, delayMs })
        callbacks.set(id, callback)
        return id
      },
      clearTimeout(id: number): void {
        const index = timers.findIndex((entry) => entry.id === id)
        if (index >= 0) {
          timers.splice(index, 1)
        }
      },
    },
    fire(): void {
      const next = timers.shift()
      next?.callback()
    },
    fireCleared(id: number): void {
      callbacks.get(id)?.()
    },
  }
}

// leaving inventory while a Room reconnect is pending cannot cancel session recovery.
test("inventory suspension preserves a pending Room reconnect", async () => {
  const { BrowserKernelReconnectController } = await import("./browser-kernel-reconnect-controller.js")
  const client = new BrowserKernelClient(bootstrap())
  const internals = client as unknown as {
    subscriptionController: import("./browser-kernel-subscription-controller.js").BrowserKernelSubscriptionController
    reconnectController: InstanceType<typeof BrowserKernelReconnectController>
    socketLifecycle: { close(lane: string): Promise<void>; isOpen(lane: string): boolean }
  }
  internals.socketLifecycle = { close: async () => undefined, isOpen: () => false }
  const directory = internals.subscriptionController.directory
  const session: import("./browser-kernel-subscriptions.js").KernelSubscriptionState = {
    key: "session:session-1:attachment-1", sessionId: "session-1", attachmentId: "attachment-1",
    scope: "session", relaySubscriptionId: "relay-session", relayKeypair: null, lastReceivedEventId: 42,
  }
  directory.set(session)
  directory.set({ ...session, key: "room_list", scope: "room_list", relaySubscriptionId: "relay-inventory" })
  const timers = new Map<number, () => void>()
  let nextTimer = 0
  const resumed: string[] = []
  internals.reconnectController = new BrowserKernelReconnectController({
    subscriptionDirectory: directory, hasEventHandlers: () => true,
    sendRelaySubscribe: async (subscription) => { resumed.push(subscription.key) },
    emitKernelEvent: () => undefined, logTransport: () => undefined, random: () => 0,
    timer: { setTimeout: (callback) => { timers.set(++nextTimer, callback); return nextTimer }, clearTimeout: (id) => { timers.delete(id) } },
  })
  internals.reconnectController.handleEventSocketClosed({ lane: "event", message: "queue full", recoverable: true,
    pendingRequestCount: 0, diagnostic: { code: 1006 } })
  assert.equal(timers.size, 1)
  client.suspendRoomList()
  assert.equal(directory.values().some((subscription) => subscription.scope === "room_list"), false)
  assert.equal(timers.size, 1, "Room reconnect timer survives inventory suspension")
  await internals.reconnectController.resumeKernelSubscriptions()
  assert.deepEqual(resumed, [session.key])
})

test("client exposes its actual target protocol for feature admission", () => {
  for (const protocol of [369, 371]) {
    const source = bootstrap()
    const client = new BrowserKernelClient({ ...source, target: { ...source.target, localDaemonProtocolVersion: protocol } })
    assert.equal(client.localDaemonProtocolVersion, protocol)
  }
})


test("carrier switching leaves other clients on the shared authentication fence", async () => {
  const fence = new BrowserAuthenticationGenerationFence()
  const localDirect = new BrowserKernelLocalDirect({ bindingKeypair: async () => { throw new Error("unused") }, storage: null })
  const first = new BrowserKernelClient(bootstrap(), { authenticationGeneration: fence, localDirect, refreshBootstrap: async () => bootstrap() })
  const second = new BrowserKernelClient(bootstrap(), { authenticationGeneration: fence })
  const start = fence.current()
  const internals = first as unknown as {
    socketLifecycle: { close(lane: string): Promise<void> }
    requestSender: { replayPendingControlRequests(): Promise<number> }
    reconnectController: { resumeKernelSubscriptions(): Promise<void> }
  }
  const closed: string[] = []
  const close = internals.socketLifecycle.close.bind(internals.socketLifecycle)
  internals.socketLifecycle.close = async (lane) => { closed.push(lane); await close(lane) }
  const peer = second as unknown as { authenticationGeneration: BrowserAuthenticationGenerationFence }
  await setLocalConnectionEnabled(first, localDirect, true)
  assert.equal(fence.current(), start)
  assert.equal(peer.authenticationGeneration.current(), start)
  assert.deepEqual(closed.sort(), ["control", "event", "inventory_event"])
})


test("a direct-capable kernel retries without a click", async (t) => {
  const direct = new BrowserKernelLocalDirect({ bindingKeypair: async () => { throw new Error("unused") }, storage: null })
  direct.retryDelayMs = () => 30_000
  const client = new BrowserKernelClient({ ...bootstrap(926), localConnectionAvailable: true }, { localDirect: direct })
  const internals = client as unknown as {
    socketLifecycle: { ensure(lane: string): Promise<WebSocket>; carrier(lane: string): string; close(lane: string): Promise<void>; stageLocal(lanes: string[]): Promise<boolean> }
  }
  const opened: string[] = []
  const closed: string[] = []
  internals.socketLifecycle.ensure = async (lane) => { opened.push(lane); return {} as WebSocket }
  internals.socketLifecycle.carrier = () => "relay"
  internals.socketLifecycle.stageLocal = async () => true
  const close = internals.socketLifecycle.close.bind(internals.socketLifecycle)
  internals.socketLifecycle.close = async (lane) => { closed.push(lane); await close(lane) }
  t.mock.timers.enable({ apis: ["setTimeout"] })
  direct.notifyCarrierChange()
  assert.deepEqual(opened, [])
  t.mock.timers.tick(30_100)
  for (let index = 0; index < 20; index++) await Promise.resolve()
  assert.deepEqual(closed.sort(), ["control", "event", "inventory_event"])
  assert.deepEqual(opened, ["control"])
  await client.close()
  t.mock.timers.tick(60_000)
  assert.deepEqual(opened, ["control"])
})

for (const event of ["change", "online"] as const) for (const armed of [true, false]) {
  test(`a ${event} event retries direct promptly (long cooldown already armed: ${armed})`, async (t) => {
    const listeners = new Map<string, () => void>()
    const target = { addEventListener: (name: string, listener: () => void) => { listeners.set(name, listener) }, removeEventListener: () => {} }
    const navigatorDescriptor = Object.getOwnPropertyDescriptor(globalThis, "navigator")
    const addEventListener = (globalThis as { addEventListener?: unknown }).addEventListener
    Object.defineProperty(globalThis, "navigator", { configurable: true, value: { connection: target } })
    ;(globalThis as { addEventListener?: unknown }).addEventListener = target.addEventListener
    t.after(() => {
      if (navigatorDescriptor) Object.defineProperty(globalThis, "navigator", navigatorDescriptor)
      else delete (globalThis as { navigator?: unknown }).navigator
      ;(globalThis as { addEventListener?: unknown }).addEventListener = addEventListener
    })
    const direct = new BrowserKernelLocalDirect({ bindingKeypair: async () => { throw new Error("unused") }, storage: null, nowMs: () => Date.now() })
    const client = new BrowserKernelClient({ ...bootstrap(926), localConnectionAvailable: true }, { localDirect: direct })
    const internals = client as unknown as {
      socketLifecycle: { ensure(lane: string): Promise<WebSocket>; carrier(lane: string): string; stageLocal(lanes: string[]): Promise<boolean> }
    }
    const staged: string[][] = []
    internals.socketLifecycle.ensure = async () => ({}) as WebSocket
    internals.socketLifecycle.carrier = () => "relay"
    internals.socketLifecycle.stageLocal = async (lanes) => { staged.push(lanes); return false }
    t.mock.timers.enable({ apis: ["Date", "setTimeout"] })
    ;(direct as unknown as { kernels: Map<string, unknown> }).kernels.set("daemon-1", {
      cooldownUntilMs: Date.now() + 600_000, cooldownMs: 600_000, proven: true, warmed: true, blockedReason: null, lastStatus: "relay", opening: 0,
    })
    if (armed) direct.notifyCarrierChange()
    t.mock.timers.tick(1_000)
    assert.equal(staged.length, 0, "the long cooldown holds until the network changes")
    listeners.get(event)!()
    t.mock.timers.tick(1_100)
    for (let index = 0; index < 30; index++) await Promise.resolve()
    assert.equal(staged.length, 1, "the new network is tried directly within about a second, not after the old deadline")
    await client.close()
  })
}

test("the retry leaves the relay only after direct is proven on the lanes the relay carries", async (t) => {
  const direct = new BrowserKernelLocalDirect({ bindingKeypair: async () => { throw new Error("unused") }, storage: null })
  direct.retryDelayMs = () => 30_000
  const client = new BrowserKernelClient({ ...bootstrap(926), localConnectionAvailable: true }, { localDirect: direct })
  const internals = client as unknown as {
    socketLifecycle: { ensure(lane: string): Promise<WebSocket>; carrier(lane: string): string; close(lane: string): Promise<void>; stageLocal(lanes: string[]): Promise<boolean> }
  }
  const closed: string[] = []
  const staged: string[][] = []
  let proven = false
  internals.socketLifecycle.ensure = async () => ({}) as WebSocket
  internals.socketLifecycle.carrier = (lane) => lane === "inventory_event" ? "" : "relay"
  internals.socketLifecycle.stageLocal = async (lanes) => { staged.push(lanes); return proven }
  const close = internals.socketLifecycle.close.bind(internals.socketLifecycle)
  internals.socketLifecycle.close = async (lane) => { closed.push(lane); await close(lane) }
  t.mock.timers.enable({ apis: ["setTimeout"] })
  direct.notifyCarrierChange()
  t.mock.timers.tick(30_100)
  for (let index = 0; index < 20; index++) await Promise.resolve()
  assert.deepEqual(staged, [["control", "event"]])
  assert.deepEqual(closed, [], "UDP still blocked: the relay keeps carrying the view")
  proven = true
  t.mock.timers.tick(30_100)
  for (let index = 0; index < 20; index++) await Promise.resolve()
  assert.equal(staged.length, 2)
  assert.deepEqual(closed.sort(), ["control", "event", "inventory_event"], "proven: the lanes switch to the adopted direct sockets")
  await client.close()
})

test("one return to direct runs at a time, and a command sent meanwhile keeps the relay until it settles", async () => {
  const direct = new BrowserKernelLocalDirect({ bindingKeypair: async () => { throw new Error("unused") }, storage: null })
  const client = new BrowserKernelClient({ ...bootstrap(), localConnectionAvailable: true }, { localDirect: direct })
  const internals = client as unknown as {
    pendingRequests: BrowserKernelRequestCorrelation
    returnToLocalCarrier(): Promise<void>
    socketLifecycle: { ensure(lane: string): Promise<WebSocket>; carrier(lane: string): string; close(lane: string): Promise<void>; stageLocal(lanes: string[]): Promise<boolean>; dropStaged(): void }
  }
  const closed: string[] = []
  let stagings = 0
  let dropped = 0
  let prove!: (proven: boolean) => void
  internals.socketLifecycle.ensure = async () => ({}) as WebSocket
  internals.socketLifecycle.carrier = () => "relay"
  internals.socketLifecycle.stageLocal = () => { stagings++; return new Promise(resolve => { prove = resolve }) }
  internals.socketLifecycle.dropStaged = () => { dropped++ }
  internals.socketLifecycle.close = async (lane) => { closed.push(lane) }
  const first = internals.returnToLocalCarrier()
  const second = internals.returnToLocalCarrier()
  assert.equal(stagings, 1, "a second trigger joins the running proof")
  internals.pendingRequests.register({ lane: "control", requestId: "prompt", commandId: "prompt-command",
    request: { SubmitPrompt: { session_id: "s", prompt: "once" } }, requestKind: "SubmitPrompt", relayPrivateKey: null,
    timeoutMs: 600_000, timeoutMessage: "kernel request timed out", resolve: () => {}, reject: () => { throw new Error("the command was rejected by the switch") } })
  prove(true)
  await Promise.all([first, second])
  assert.deepEqual(closed, [], "the relay keeps carrying the command it accepted")
  assert.equal(dropped, 1, "the proven sockets are released for the next retry")
  internals.pendingRequests.take("prompt")?.resolve({})
  await client.close()
})

test("choosing Relay only drops the direct sockets a return has proven", async () => {
  const direct = new BrowserKernelLocalDirect({ bindingKeypair: async () => { throw new Error("unused") }, storage: null })
  const client = new BrowserKernelClient({ ...bootstrap(), localConnectionAvailable: true }, { localDirect: direct })
  const internals = client as unknown as {
    socketLifecycle: { carrier(lane: string): string; dropStaged(): void }
  }
  let dropped = 0
  internals.socketLifecycle.carrier = () => "relay"
  internals.socketLifecycle.dropStaged = () => { dropped++ }
  direct.disable("daemon-1")
  assert.equal(dropped, 1, "a preference change invalidates the staged attempts")
  await client.close()
})

test("a failed direct carrier moves the lanes to the relay without signalling a lost control transport", async () => {
  const direct = new BrowserKernelLocalDirect({ bindingKeypair: async () => { throw new Error("unused") }, storage: null })
  const client = new BrowserKernelClient({ ...bootstrap(), localConnectionAvailable: true }, { localDirect: direct })
  const internals = client as unknown as {
    socketLifecycle: { ensure(lane: string): Promise<WebSocket>; dependencies: { onLocalCarrierLost?: (message: string) => void } }
  }
  const opened: string[] = []
  let lost = 0
  internals.socketLifecycle.ensure = async (lane) => { opened.push(lane); return {} as WebSocket }
  client.onControlTransportLost(() => { lost++ })
  assert.equal(typeof internals.socketLifecycle.dependencies.onLocalCarrierLost, "function")
  internals.socketLifecycle.dependencies.onLocalCarrierLost!("direct path silent")
  for (let index = 0; index < 30; index++) await Promise.resolve()
  assert.equal(lost, 0, "the view is not told its kernel connection was lost: it keeps its mirror and display")
  assert.deepEqual(opened, ["control"], "the control lane reopens at once, over the relay")
  await client.close()
})

test("an offline bootstrap during automatic retry does not stop restart recovery", async (t) => {
  const direct = new BrowserKernelLocalDirect({ bindingKeypair: async () => { throw new Error("unused") }, storage: null })
  let cooldown = 30_000
  direct.retryDelayMs = () => cooldown
  const client = new BrowserKernelClient({ ...bootstrap(926), localConnectionAvailable: true }, { localDirect: direct })
  const internals = client as unknown as { socketLifecycle: { ensure(): Promise<WebSocket>; carrier(): string } }
  let attempts = 0
  internals.socketLifecycle.carrier = () => "relay"
  ;(internals.socketLifecycle as unknown as { stageLocal(): Promise<boolean> }).stageLocal = async () => true
  internals.socketLifecycle.ensure = async () => { attempts++; throw new Error("kernel bootstrap temporarily offline") }
  t.mock.timers.enable({ apis: ["setTimeout"] })
  direct.notifyCarrierChange()
  cooldown = 0
  t.mock.timers.tick(30_100)
  for (let index = 0; index < 30; index++) await Promise.resolve()
  assert.equal(attempts, 1)
  t.mock.timers.tick(30_100)
  for (let index = 0; index < 30; index++) await Promise.resolve()
  assert.equal(attempts, 2, "restart retry stopped after a transient bootstrap failure")
  await client.close()
})

test("a kernel below the direct protocol keeps relay lanes across retry deadlines", async (t) => {
  const direct = new BrowserKernelLocalDirect({ bindingKeypair: async () => { throw new Error("unused") }, storage: null })
  direct.retryDelayMs = () => 30_000
  const client = new BrowserKernelClient({ ...bootstrap(502), localConnectionAvailable: true }, { localDirect: direct })
  const internals = client as unknown as { socketLifecycle: { carrier(lane: string): string; close(lane: string): Promise<void> } }
  internals.socketLifecycle.carrier = () => "relay"
  const closed: string[] = []
  const close = internals.socketLifecycle.close.bind(internals.socketLifecycle)
  internals.socketLifecycle.close = async (lane) => { closed.push(lane); await close(lane) }
  t.mock.timers.enable({ apis: ["setTimeout"] })
  direct.notifyCarrierChange()
  for (let i = 0; i < 3; i++) {
    t.mock.timers.tick(60_100)
    for (let j = 0; j < 30; j++) await Promise.resolve()
  }
  assert.deepEqual(closed, [], "unproven remote target retired healthy relay lanes")
  await client.close()
})


for (const phase of ["close", "replay", "resume"] as const) {
  test(`disposal fences a carrier switch waiting for ${phase}`, async () => {
    const direct = new BrowserKernelLocalDirect({ bindingKeypair: async () => { throw new Error("unused") }, storage: null })
    const client = new BrowserKernelClient({ ...bootstrap(502), localConnectionAvailable: true }, { localDirect: direct })
    const internals = client as unknown as {
      socketLifecycle: { close(lane: string): Promise<void>; ensure(lane: string): Promise<WebSocket> }
      requestSender: { replayPendingControlRequests(): Promise<number> }
      reconnectController: { resumeKernelSubscriptions(): Promise<void> }
      pendingCount(lane: string): number
    }
    let release!: () => void
    const gate = new Promise<void>((resolve) => { release = resolve })
    let waiting!: () => void
    const paused = new Promise<void>((resolve) => { waiting = resolve })
    const opened: string[] = []
    let firstClose = true
    internals.socketLifecycle.close = async (lane) => {
      if (phase === "close" && lane === "control" && firstClose) {
        firstClose = false
        waiting()
        await gate
      }
    }
    internals.socketLifecycle.ensure = async (lane) => { opened.push(lane); return {} as WebSocket }
    internals.pendingCount = () => phase === "replay" ? 1 : 0
    internals.requestSender.replayPendingControlRequests = async () => {
      if (phase === "replay") { waiting(); await gate }
      return 0
    }
    internals.reconnectController.resumeKernelSubscriptions = async () => {
      if (phase === "resume") { waiting(); await gate }
    }
    const switching = setLocalConnectionEnabled(client, direct, true)
    await paused
    await client.close()
    release()
    await switching
    assert.deepEqual(opened, [], "disposed client admitted an unowned replacement socket")
    direct.notifyCarrierChange()
    await new Promise((resolve) => setTimeout(resolve, 10))
    assert.deepEqual(opened, [], "disposed recovery admitted another socket")
  })
}


test("disposal during real subscription key generation cannot reopen a lane", async () => {
  const direct = new BrowserKernelLocalDirect({ bindingKeypair: async () => { throw new Error("unused") }, storage: null })
  const client = new BrowserKernelClient({ ...bootstrap(502), localConnectionAvailable: true }, { localDirect: direct })
  const internals = client as unknown as {
    socketLifecycle: { ensure(lane: string): Promise<WebSocket>; close(lane: string): Promise<void>; isOpen(lane: string): boolean }
    subscriptionController: {
      directory: import("./browser-kernel-subscription-directory.js").BrowserKernelSubscriptionDirectory
      sender: { dependencies: { createRelayKeypair: () => Promise<import("./relay-crypto.js").RelayKeypair> } }
    }
    pendingRequests: import("./browser-kernel-request-correlation.js").BrowserKernelRequestCorrelation
  }
  client.onKernelEvent(() => {})
  const directory = internals.subscriptionController.directory
  directory.set({ key: "room_list", sessionId: "__room_list__", attachmentId: "__room_list__",
    scope: "room_list", relaySubscriptionId: "resume-1", relayKeypair: null, lastReceivedEventId: null })
  let release!: () => void
  const gate = new Promise<void>(resolve => { release = resolve })
  let waiting!: () => void
  const paused = new Promise<void>(resolve => { waiting = resolve })
  internals.subscriptionController.sender.dependencies.createRelayKeypair = async () => {
    waiting(); await gate
    return { privateKey: {} as CryptoKey, publicKeyBase64: "test-public-key" }
  }
  const opened: string[] = [], frames: string[] = []
  const sockets: Array<{ readyState: number }> = []
  internals.socketLifecycle.ensure = async lane => {
    opened.push(lane)
    const socket = { readyState: WebSocket.OPEN as number, send(frame: string) {
      frames.push(frame)
      const request = JSON.parse(frame) as { request_id: string }
      internals.pendingRequests.take(request.request_id)?.resolve(undefined)
    } }
    sockets.push(socket)
    return socket as unknown as WebSocket
  }
  internals.socketLifecycle.isOpen = () => false
  internals.socketLifecycle.close = async () => { for (const socket of sockets) socket.readyState = WebSocket.CLOSED }
  const switching = setLocalConnectionEnabled(client, direct, true)
  await paused
  await client.close()
  release()
  await switching
  assert.deepEqual(opened, ["inventory_event"], "disposed resume reacquired a socket")
  assert.deepEqual(frames, [], "removed subscription sent a request")
  assert.equal(directory.size, 0)
  assert.equal(directory.getByRelayId("resume-1"), null)
  assert.equal(internals.pendingRequests.count(), 0)
  direct.notifyCarrierChange()
  await new Promise(resolve => setTimeout(resolve, 10))
  assert.deepEqual(opened, ["inventory_event"], "disposed lease/recovery admitted a socket")
})

test("local key mismatch leaves the serving relay carrier unchanged", async () => {
  const direct = new BrowserKernelLocalDirect({ bindingKeypair: async () => { throw new Error("unused") }, storage: null })
  direct.blockedReason = () => "Local endpoint did not prove the pinned kernel key."
  const client = new BrowserKernelClient({ ...bootstrap(), localConnectionAvailable: true }, { localDirect: direct })
  const internals = client as unknown as { socketLifecycle: { carrier(): string } }
  internals.socketLifecycle.carrier = () => "relay"
  try {
    assert.equal(client.localConnectionStatus(), "relay", "the serving carrier stays independent of local admission")
  } finally { await client.close() }
})

// lane transport faults retain the admitted deadline.
for (const message of ["relay renewal socket retired", "relay renewal acknowledgement timed out", "relay renewal send failed"]) {
  test(`browser client retries transient renewal ${message} without expiring other lanes`, async (t) => {
    t.mock.timers.enable({ apis: ["Date", "setTimeout"], now: 1_000_000 })
    const original = { ...bootstrap(), relayTokenExpiresAt: new Date(Date.now() + 300_000).toISOString() }
    const client = new BrowserKernelClient(original, {
      refreshBootstrap: async () => ({ ...original, relayToken: "renewed", relayTokenExpiresAt: new Date(Date.now() + 300_000).toISOString() }),
    })
    const internals = client as unknown as {
      relayRenewal: import("./browser-kernel-relay-renewal.js").BrowserKernelRelayRenewal
      socketLifecycle: { admittedExpiryMs(): number; renewAuthorization(token: string, expiresAtMs: number): Promise<void> }
      authenticationRecoveryBlocked: boolean
    }
    // This focused fixture models one admitted lane and advances it only after
    // the successful acknowledgement, just like the socket lifecycle does.
    let admittedExpiryMs = Date.parse(original.relayTokenExpiresAt)
    internals.socketLifecycle.admittedExpiryMs = () => admittedExpiryMs
    let attempts = 0
    internals.socketLifecycle.renewAuthorization = async (_token, expiresAtMs) => {
      if (++attempts === 1) throw new Error(message)
      admittedExpiryMs = expiresAtMs
    }
    try {
      internals.relayRenewal.start()
      t.mock.timers.tick(240_000)
      for (let n = 0; n < 30; n++) await Promise.resolve()
      assert.equal(attempts, 1)
      assert.equal(internals.authenticationRecoveryBlocked, false, "a transient lane failure must not revoke browser authority")
      t.mock.timers.tick(1_000)
      for (let n = 0; n < 30; n++) await Promise.resolve()
      assert.equal(attempts, 2, "retry the socket acknowledgement within the previous grant")
      assert.equal(internals.authenticationRecoveryBlocked, false)
      t.mock.timers.tick(59_000)
      for (let n = 0; n < 30; n++) await Promise.resolve()
      assert.equal(internals.authenticationRecoveryBlocked, false, "the acknowledged retry extends the deadline")
    } finally { client.close() }
  })
}

// connection creation can replace the cached protocol before dispatch.
test("retiring the earliest admitted lane rearms renewal during an issuer outage", async (t) => {
  t.mock.timers.enable({ apis: ["Date", "setTimeout"], now: 1_000_000 })
  const original = { ...bootstrap(), relayTokenExpiresAt: new Date(Date.now() + 300_000).toISOString() }
  let outage = false
  let attempts = 0
  const client = new BrowserKernelClient(original, { refreshBootstrap: async () => {
    if (outage) { attempts++; throw new Error("issuer temporarily unavailable") }
    return original
  } })
  const internals = client as unknown as {
    socketLifecycle: Pick<import("./browser-kernel-socket-lifecycle.js").BrowserKernelSocketLifecycle, "ensure" | "close" | "admittedExpiryMs"> & {
      dependencies: {
        relayTokenExpiresAtMs(): number
        openSocket(input: import("./browser-kernel-socket-connector.js").OpenBrowserKernelWebSocketInput): Promise<WebSocket>
      }
    }
    authenticationRecoveryBlocked: boolean
  }
  let expiry = Date.now() + 300_000
  internals.socketLifecycle.dependencies.relayTokenExpiresAtMs = () => expiry
  internals.socketLifecycle.dependencies.openSocket = async (input) => {
    const socket = new EventTarget() as WebSocket
    Object.assign(socket, { readyState: WebSocket.OPEN, close() {
      Object.assign(socket, { readyState: WebSocket.CLOSED })
      socket.dispatchEvent(new Event("close"))
    } })
    input.onConnected(socket, `${input.lane}-key`)
    return socket
  }
  const flush = async () => { for (let n = 0; n < 30; n++) await Promise.resolve() }
  try {
    await internals.socketLifecycle.ensure("event")
    expiry += 300_000
    const control = await internals.socketLifecycle.ensure("control")
    assert.equal(internals.socketLifecycle.admittedExpiryMs(), 1_300_000, "the later control grant cannot extend the event lane")
    outage = true
    t.mock.timers.tick(240_000)
    await flush()
    assert.equal(attempts, 1)
    await internals.socketLifecycle.close("event")
    assert.equal(internals.socketLifecycle.admittedExpiryMs(), 1_600_000)
    t.mock.timers.tick(60_000)
    await flush()
    assert.equal(internals.authenticationRecoveryBlocked, false, "the retired event deadline cannot expire valid control authority")
    assert.equal(control.readyState, WebSocket.OPEN)
    t.mock.timers.tick(240_000)
    await flush()
    assert.equal(attempts, 2, "renew using the surviving admission's deadline")
    await internals.socketLifecycle.close("control")
    t.mock.timers.tick(60_000)
    await flush()
    assert.equal(attempts, 2, "retiring every admitted lane disarms renewal")
    assert.equal(internals.authenticationRecoveryBlocked, false)
  } finally { await client.close() }
})

for (const failure of ["outage", "refusal", "binding"] as const) test(`issuer ${failure}: only binding changes require authentication recovery`, async (t) => {
  t.mock.timers.enable({ apis: ["Date", "setTimeout"], now: 1_000_000 })
  const original = { ...bootstrap(), relayTokenExpiresAt: new Date(Date.now() + 300_000).toISOString() }
  let outage = false
  const client = new BrowserKernelClient(original, { refreshBootstrap: async () => {
    if (outage) {
      if (failure === "binding") throw new BrowserKernelRenewalDeniedError("relay renewal changed browser identity or target")
      throw Object.assign(new Error("issuer unavailable"), { status: failure === "refusal" ? 403 : 503 })
    }
    return { ...original, relayTokenExpiresAt: new Date(Date.now() + 300_000).toISOString() }
  } })
  const internals = client as unknown as {
    socketLifecycle: Pick<import("./browser-kernel-socket-lifecycle.js").BrowserKernelSocketLifecycle, "ensure" | "admittedExpiryMs"> & {
      dependencies: { openSocket(input: import("./browser-kernel-socket-connector.js").OpenBrowserKernelWebSocketInput): Promise<WebSocket> }
    }
    authenticationRecoveryBlocked: boolean
    reconnectController: { schedule(): void }
  }
  const closed: WebSocket[] = []
  let scheduled = 0
  let controlLosses = 0
  client.onControlTransportLost(() => { controlLosses++ })
  internals.reconnectController.schedule = () => { scheduled++ }
  internals.socketLifecycle.dependencies.openSocket = async input => {
    const socket = new EventTarget() as WebSocket
    Object.assign(socket, { readyState: WebSocket.OPEN, close() {
      Object.assign(socket, { readyState: WebSocket.CLOSED }); closed.push(socket); socket.dispatchEvent(new Event("close"))
    } })
    input.onConnected(socket, `${input.lane}-key`)
    return socket
  }
  const flush = async () => { for (let n = 0; n < 40; n++) await Promise.resolve() }
  try {
    for (const lane of ["control", "event", "inventory_event"] as const) await internals.socketLifecycle.ensure(lane)
    outage = true
    t.mock.timers.tick(240_000); await flush()
    t.mock.timers.tick(60_000); await flush()
    assert.equal(closed.length, 3, "no lane may retain expired authority")
    assert.equal(controlLosses, failure === "binding" ? 0 : 1, "retiring the relay grant wakes the link that owns connection status")
    assert.equal(internals.authenticationRecoveryBlocked, failure === "binding")
    assert.equal(scheduled, failure === "binding" ? 0 : 1, "a fresh grant can recover a refusal; binding changes remain blocked")
    if (failure !== "binding") {
      await assert.rejects(internals.socketLifecycle.ensure("control"), /issuer unavailable/)
      assert.equal(internals.socketLifecycle.admittedExpiryMs(), Number.POSITIVE_INFINITY, "no old authority is readmitted while the fresh grant fails")
    }
    outage = false
    if (failure === "binding") await assert.rejects(internals.socketLifecycle.ensure("control"), /authentication recovery is pending/)
    else {
      const recovered = await internals.socketLifecycle.ensure("control")
      assert.equal(recovered.readyState, WebSocket.OPEN)
      assert.ok(internals.socketLifecycle.admittedExpiryMs() > Date.now())
    }
  } finally { await client.close() }
})

test("runtime requests and subscriptions use the browser key admitted by bootstrap", async () => {
  const {BrowserRoomDisplayClient} = await import("./browser-room-display-client.js")
  const {createRelayKeypair, decryptRelayPayload} = await import("./relay-crypto.js")
  const display = new BrowserRoomDisplayClient()
  const key = () => (display as any).runtimeRelayKeypair()
  const client = new BrowserKernelClient(bootstrap(), {relayKeypair:key} as any)
  const internals = client as any
  const encrypt = internals.requestSender.dependencies.encryptRelayPayload
  const subscriptionKey = internals.subscriptionController.dependencies.createRelayKeypair
  assert.equal(typeof encrypt, "function")
  assert.equal(typeof subscriptionKey, "function")
  const peer = await createRelayKeypair()
  const first = await encrypt(peer.publicKeyBase64, "first")
  const second = await encrypt(peer.publicKeyBase64, "second")
  const binding = await display.binding()
  assert.equal(first.payload.sender_public_key, binding.viewerPublicKey)
  assert.equal(second.payload.sender_public_key, binding.viewerPublicKey)
  assert.equal((await subscriptionKey()).publicKeyBase64, binding.viewerPublicKey)
  assert.notEqual(first.payload.nonce, second.payload.nonce)
  assert.equal(await decryptRelayPayload(peer.privateKey, first.payload), "first")
  assert.equal(await decryptRelayPayload(peer.privateKey, second.payload), "second")
})

test("display registration and credits use the paired browser key", async () => {
  const {createRelayKeypair, decryptRelayPayload} = await import("./relay-crypto.js")
  const browser = await createRelayKeypair()
  const kernel = await createRelayKeypair()
  const client = new BrowserKernelClient(bootstrap(506), {relayKeypair:async () => browser})
  const internals = client as any
  const frames: any[] = []
  const errors: unknown[] = []
  const socket = {
    readyState: WebSocket.OPEN,
    send(raw: string) {
      const frame = JSON.parse(raw)
      frames.push(frame)
      void (async () => {
        if (frame.kind === "client_subscribe" || frame.kind === "client_unsubscribe") {
          internals.pendingRequests.take(frame.request_id).resolve({ok:true,display_attached:true})
        } else {
          const request = JSON.parse(await decryptRelayPayload(kernel.privateKey, frame.encrypted_request))
          assert.equal(request.request.KernelBrowser.command.op, "display_next")
          internals.pendingRequests.take(frame.request_id).resolve({KernelBrowser:{result:{frame_sent:true}}})
        }
      })().catch(error => { errors.push(error); internals.pendingRequests.rejectAll(String(error)) })
    },
  }
  internals.socketLifecycle.ensure = async () => socket
  internals.socketLifecycle.daemonPublicKey = () => kernel.publicKeyBase64
  try {
    const release = await client.registerBrowserDisplay("paired-display", 1)
    const releaseChrome = await client.registerBrowserDisplay("chrome-band", 1, { role: "chrome" })
    await client.send({KernelBrowser:{command:{op:"display_next",subscription_id:"paired-display",generation:1,after_sequence:0}}})
    assert.match(String(frames[0].subscription_id), /^kb-page:/)
    assert.match(String(frames[1].subscription_id), /^kb-chrome:/)
    assert.equal(frames[0].client_public_key, browser.publicKeyBase64)
    assert.equal(frames[2].encrypted_request.sender_public_key, browser.publicKeyBase64)
    await release()
    await releaseChrome()
    assert.equal(frames[3].client_public_key, browser.publicKeyBase64)
    assert.equal(internals.pendingRequests.count(), 0)
    assert.deepEqual(errors, [])
  } finally {
    internals.displayTransport.clear()
    internals.pendingRequests.rejectAll("test finished")
  }
})

test('catalog coalescing preserves caller admission and cancellation',async()=>{
 const client=new BrowserKernelClient(bootstrap());let resolve!:(value:unknown)=>void,sent=0
 const held=new Promise<unknown>(r=>{resolve=r})
 const internals=client as unknown as {requestSender:{createCommandIdentity():BrowserKernelRequestIdentity;canReplayCommands():boolean;send<T>(request:unknown,options:BrowserKernelRequestOptions,identity:BrowserKernelRequestIdentity):Promise<T>}}
 internals.requestSender={createCommandIdentity:()=>({commandId:'catalog-read'}),canReplayCommands:()=>false,send:<T>()=>{sent++;return held as Promise<T>}}
 const request={GetProviderCatalog:{account_profiles:{},execution_location:{kind:'local'}}}
 const a=client.send(request),b=client.send(request);assert.equal(sent,1)
 const admitted=client.send(request,{beforeSend:()=>{}}),cancellable=client.send(request,{signal:new AbortController().signal});assert.equal(sent,3)
 resolve(recordedWireReply('provider-catalog'));await Promise.all([a,b,admitted,cancellable]);
})

test('catalog coalescing does not add a generation fence to replayed commands',async()=>{
 const client=new BrowserKernelClient(bootstrap());const internals=client as unknown as {authenticationGeneration:{advance():number};requestSender:{createCommandIdentity():BrowserKernelRequestIdentity;canReplayCommands():boolean;send<T>():Promise<T>}}
 internals.requestSender={createCommandIdentity:()=>({commandId:'replayed-command'}),canReplayCommands:()=>true,send:async<T>()=>{internals.authenticationGeneration.advance();return{PromptSubmitted:{}} as T}}
 assert.deepEqual(await client.send({SubmitPrompt:{prompt:'test'}}),{PromptSubmitted:{}})
})


for(const changed of ['authentication','target'] as const)test(`a deferred catalog cannot dispatch after ${changed} changes`,async()=>{
 const client=new BrowserKernelClient(bootstrap()),release=client.prioritizeInteractiveDisplay();let sent=0
 const internals=client as unknown as {authenticationGeneration:{advance():number};bootstrapState:{safeRelayTarget():unknown};requestSender:{createCommandIdentity():BrowserKernelRequestIdentity;canReplayCommands():boolean;send<T>():Promise<T>}}
 internals.requestSender={createCommandIdentity:()=>({commandId:'deferred-catalog'}),canReplayCommands:()=>false,send:async<T>()=>{sent++;return{} as T}}
 const pending=client.send({GetProviderCatalog:{account_profiles:{},execution_location:{kind:'local'}}})
 if(changed==='authentication')internals.authenticationGeneration.advance();else internals.bootstrapState.safeRelayTarget=()=>({changed:true})
 release();await assert.rejects(pending,/authentication|target changed/i);assert.equal(sent,0)
})

test('a deferred catalog dispatches its captured request even if the caller mutates the original object',async()=>{
 const client=new BrowserKernelClient(bootstrap()),release=client.prioritizeInteractiveDisplay();let written:unknown
 const internals=client as unknown as {requestSender:{createCommandIdentity():BrowserKernelRequestIdentity;canReplayCommands():boolean;send<T>(request:unknown):Promise<T>}}
 internals.requestSender={createCommandIdentity:()=>({commandId:'captured-catalog'}),canReplayCommands:()=>false,send:async<T>(request:unknown)=>{written=request;return{} as T}}
 const request:Record<string,unknown>={GetProviderCatalog:{account_profiles:{},execution_location:{kind:'local'}}}
 const pending=client.send(request);delete request.GetProviderCatalog;request.SubmitPrompt={prompt:'must not dispatch'}
 release();await pending;assert.deepEqual(written,{GetProviderCatalog:{account_profiles:{},execution_location:{kind:'local'}}})
})

test("a relay close frame saying the kernel left holds the next connect until the target is back", async () => {
  let online = true
  const client = new BrowserKernelClient(bootstrap(), { refreshBootstrap: async () => {
    if (!online) throw new Error("Selected relay kernel target is not online; next: start it")
    return bootstrap()
  } })
  const internals = client as unknown as {
    socketLifecycle: Pick<import("./browser-kernel-socket-lifecycle.js").BrowserKernelSocketLifecycle, "ensure"> & {
      dependencies: { openSocket(input: import("./browser-kernel-socket-connector.js").OpenBrowserKernelWebSocketInput): Promise<WebSocket> }
    }
  }
  const opened: Array<import("./browser-kernel-socket-connector.js").OpenBrowserKernelWebSocketInput> = []
  internals.socketLifecycle.dependencies.openSocket = async input => {
    opened.push(input)
    const socket = new EventTarget() as WebSocket
    Object.assign(socket, { readyState: WebSocket.OPEN, close() { Object.assign(socket, { readyState: WebSocket.CLOSED }) } })
    input.onConnected(socket, `${input.lane}-key`)
    return socket
  }
  try {
    await internals.socketLifecycle.ensure("inventory_event")
    online = false
    // The relay sends its reason as a frame; the socket's own close then has no reason.
    opened[0]!.onMessage(JSON.stringify({ kind: "close", reason: "target daemon disconnected from relay" }))
    await new Promise(resolve => setTimeout(resolve, 0))
    await assert.rejects(internals.socketLifecycle.ensure("inventory_event"), /not online/)
    assert.equal(opened.length, 1, "no socket is opened for a kernel the Cloud still reports offline")
  } finally { await client.close() }
})

test("connect loops asking for a kernel the Cloud reports offline cost one bootstrap request, not one each", async () => {
  let online = true
  let bootstraps = 0
  const client = new BrowserKernelClient(bootstrap(), { refreshBootstrap: async () => {
    bootstraps += 1
    if (!online) throw new Error("Selected relay kernel target is not online; next: start it")
    return bootstrap()
  } })
  const internals = client as unknown as {
    socketLifecycle: Pick<import("./browser-kernel-socket-lifecycle.js").BrowserKernelSocketLifecycle, "ensure"> & {
      dependencies: { openSocket(input: import("./browser-kernel-socket-connector.js").OpenBrowserKernelWebSocketInput): Promise<WebSocket> }
    }
  }
  const opened: Array<import("./browser-kernel-socket-connector.js").OpenBrowserKernelWebSocketInput> = []
  internals.socketLifecycle.dependencies.openSocket = async input => {
    opened.push(input)
    const socket = new EventTarget() as WebSocket
    Object.assign(socket, { readyState: WebSocket.OPEN, close() { Object.assign(socket, { readyState: WebSocket.CLOSED }) } })
    input.onConnected(socket, `${input.lane}-key`)
    return socket
  }
  try {
    await internals.socketLifecycle.ensure("inventory_event")
    online = false
    opened[0]!.onMessage(JSON.stringify({ kind: "close", reason: "target daemon disconnected from relay" }))
    await new Promise(resolve => setTimeout(resolve, 0))
    bootstraps = 0
    for (let ask = 0; ask < 40; ask += 1) await assert.rejects(internals.socketLifecycle.ensure("inventory_event"), /not online/)
    assert.equal(bootstraps, 1, "forty connect attempts in a row ask the Cloud once")
  } finally { await client.close() }
})

// The owner's killed kernel: the Cloud went on reporting it online for about 30 s, so every probe succeeded and every command
// queued behind the dead link posted a bootstrap again: 127 in 33 s.
test("commands queued for a dead kernel the Cloud still reports online cost one bootstrap request, not one each", async () => {
  let bootstraps = 0
  const client = new BrowserKernelClient(bootstrap(), { refreshBootstrap: async () => { bootstraps += 1; return bootstrap() } })
  const internals = client as unknown as {
    socketLifecycle: { dependencies: { openSocket(input: import("./browser-kernel-socket-connector.js").OpenBrowserKernelWebSocketInput): Promise<WebSocket> } }
  }
  const opened: Array<import("./browser-kernel-socket-connector.js").OpenBrowserKernelWebSocketInput> = []
  let kernelUp = true
  internals.socketLifecycle.dependencies.openSocket = async input => {
    if (!kernelUp) throw new Error("target daemon is not connected to relay (code=target_not_connected retryable=true)")
    opened.push(input)
    const socket = new EventTarget() as WebSocket
    Object.assign(socket, { readyState: WebSocket.OPEN, close() { Object.assign(socket, { readyState: WebSocket.CLOSED }) } })
    input.onConnected(socket, `${input.lane}-key`)
    return socket
  }
  try {
    await client.connect()
    kernelUp = false
    opened[0]!.onMessage(JSON.stringify({ kind: "close", reason: "target daemon disconnected from relay" }))
    await new Promise(resolve => setTimeout(resolve, 0))
    bootstraps = 0
    for (let command = 0; command < 40; command += 1) await assert.rejects(client.send({ GetDaemonHealth: null }, { timeoutMs: 50 }))
    assert.ok(bootstraps <= 1, `forty queued commands made ${bootstraps} bootstrap requests`)
  } finally { await client.close() }
})

test("the clients of a page share the forced bootstrap after their sockets fail", async () => {
  let bootstraps = 0
  const pacing = new KernelTargetPacing()
  const clients = Array.from({ length: 6 }, () => new BrowserKernelClient(bootstrap(), { pacing, refreshBootstrap: async () => { bootstraps += 1; return bootstrap() } }))
  try {
    for (const client of clients) {
      const internals = client as unknown as { socketLifecycle: { dependencies: { openSocket(): Promise<WebSocket> } } }
      internals.socketLifecycle.dependencies.openSocket = async () => { throw new Error("relay handshake failed") }
    }
    bootstraps = 0
    for (let round = 0; round < 5; round += 1) for (const client of clients) await assert.rejects(client.connect())
    assert.ok(bootstraps <= 1, `${bootstraps} forced bootstraps from six clients of one kernel`)
  } finally { await Promise.all(clients.map(client => client.close())) }
})

// A Room window kept open beside a dead kernel logged the response handler's own line for every kind of request it refused.
test("a kernel that refuses several kinds of request is warned about once in the console, with the repeats counted", async t => {
  const written: string[] = []
  t.mock.method(console, "warn", (message: string) => { written.push(message.split(" ")[1] ?? message) })
  const client = new BrowserKernelClient(bootstrap())
  const internals = client as unknown as {
    pendingRequests: BrowserKernelRequestCorrelation
    relayResponseHandler: { handle(frame: unknown): Promise<void> }
  }
  try {
    for (const requestKind of ["GetUserConfig", "GetClientCatalogSnapshot", "GetRoomListSnapshot", "ListWorkspaceWorktrees"]) {
      internals.pendingRequests.register({ lane: "control", requestId: requestKind, requestKind, createdAtMs: Date.now(), resolve: () => undefined, reject: () => undefined, relayPrivateKey: {} as CryptoKey, timeoutMs: 1_000, timeoutMessage: "timed out" })
      await internals.relayResponseHandler.handle({ kind: "client_response", request_id: requestKind, encrypted_response: null, error: { message: "kernel is restarting", code: "local_transport_error", retryable: true } })
    }
    assert.deepEqual(written, ["relay_request_failed"], "the first refusal is logged in full; the other three are counted for the window's summary")
  } finally { await client.close() }
})

test("browser kernel reports the last inbound kernel event, not transport state changes", () => {
  const client = new BrowserKernelClient(bootstrap())
  const internals = client as unknown as {
    emitKernelEvent(event: { readonly event: string }): void
  }
  assert.equal(client.kernelActivityAtMs(), undefined)
  internals.emitKernelEvent({ event: "transport_closed" })
  assert.equal(client.kernelActivityAtMs(), undefined)
  const before = Date.now()
  internals.emitKernelEvent({ event: "heartbeat" })
  const seen = client.kernelActivityAtMs()
  assert.ok(seen !== undefined && seen >= before)
})

test("browser kernel keeps the event stream lost when the display socket closes after it", () => {
  const client = new BrowserKernelClient(bootstrap())
  const internals = client as unknown as {
    emitKernelEvent(event: { readonly event: string; readonly recoverable?: boolean }): void
  }
  internals.emitKernelEvent({ event: "heartbeat" })
  const seen = client.kernelActivityAtMs()
  internals.emitKernelEvent({ event: "transport_closed", recoverable: true })
  const lostAt = client.eventLinkLostSinceMs()
  assert.ok(lostAt !== undefined)
  // The browser's own note that the display socket closed is not a packet from the kernel.
  internals.emitKernelEvent({ event: "display_transport_lost" })
  assert.equal(client.eventLinkLostSinceMs(), lostAt)
  assert.equal(client.kernelActivityAtMs(), seen)
})

test("browser kernel reports its event stream as lost until a kernel event or a resume follows", () => {
  const client = new BrowserKernelClient(bootstrap())
  const internals = client as unknown as {
    emitKernelEvent(event: { readonly event: string; readonly recoverable?: boolean }): void
  }
  assert.equal(client.eventLinkLostSinceMs(), undefined)
  internals.emitKernelEvent({ event: "transport_closed", recoverable: false })
  assert.equal(client.eventLinkLostSinceMs(), undefined, "a dropped subscription is not a lost kernel")
  internals.emitKernelEvent({ event: "transport_closed", recoverable: true })
  const lostAt = client.eventLinkLostSinceMs()
  assert.ok(lostAt !== undefined)
  internals.emitKernelEvent({ event: "transport_closed", recoverable: true })
  assert.equal(client.eventLinkLostSinceMs(), lostAt, "a second close keeps the first loss time")
  internals.emitKernelEvent({ event: "transport_resumed" })
  assert.equal(client.eventLinkLostSinceMs(), undefined)
  internals.emitKernelEvent({ event: "transport_closed", recoverable: true })
  internals.emitKernelEvent({ event: "heartbeat" })
  assert.equal(client.eventLinkLostSinceMs(), undefined)
})

type LostControlInternals = {
  requestSender: {
    createCommandIdentity(): BrowserKernelRequestIdentity
    canReplayCommands(): boolean
    send<T>(request: unknown, options: BrowserKernelRequestOptions, identity: BrowserKernelRequestIdentity): Promise<T>
  }
  socketLifecycle: { close(lane: string): Promise<void>; clear(lane: string): void }
  controlReplaySupervisor: { schedule(message: string, pendingRequestCount?: number): void; clear(): void }
  pendingRequests: BrowserKernelRequestCorrelation
  controlLiveness: { check(): void }
}

function lostControlHarness(send: LostControlInternals["requestSender"]["send"]) {
  const client = new BrowserKernelClient(bootstrap())
  const internals = client as unknown as LostControlInternals
  const scheduled: Array<{ message: string; pendingRequestCount?: number }> = []
  const closed: string[] = []
  internals.requestSender = { createCommandIdentity: () => ({ commandId: "command-1" }), canReplayCommands: () => true, send }
  internals.socketLifecycle = { close: async lane => { closed.push(lane) }, clear: () => undefined }
  internals.controlReplaySupervisor = { schedule: (message, pendingRequestCount) => { scheduled.push({ message, pendingRequestCount }) }, clear: () => undefined }
  // Another request already written to the same control socket (session attach of a start).
  let otherRejected: Error | null = null
  internals.pendingRequests.register({
    lane: "control", requestId: "attach-1", commandId: "attach-command", requestKind: "AttachToSession",
    createdAtMs: Date.now() - 30_000, timeoutMs: 600_000, timeoutMessage: "kernel request timed out",
    resolve: () => undefined, reject: (error) => { otherRejected = error }, relayPrivateKey: null,
  })
  return { client, internals, scheduled, closed, otherRejected: () => otherRejected, done: () => internals.pendingRequests.rejectAll("test done") }
}

// (staging 10-22 "Creating session"): closing a socket the browser
// never saw close used to strand every other request written to it.
test("a timed-out control request hands the other requests on its socket to replay", async () => {
  let sends = 0
  const h = lostControlHarness(async <T>() => {
    sends += 1
    if (sends === 1) throw new Error("kernel request timed out")
    return recordedWireReply("session-state") as T
  })
  try {
    await h.client.send({ GetSessionState: { session_id: "session-1" } }, { timeoutMs: 10_000, retryOnTimeout: true })
    assert.deepEqual(h.closed, ["control"])
    assert.equal(h.scheduled.length, 1, "the attach written to the dead socket is replayed, not left to its 600 s timeout")
    assert.equal(h.scheduled[0]?.pendingRequestCount, 1)
  } finally { h.done() }
})

test("a silent control socket is probed and, when the probe goes unanswered, lost and replayed", async () => {
  const probes: unknown[] = []
  const h = lostControlHarness(async (request) => {
    probes.push(request)
    throw new Error("kernel request timed out")
  })
  try {
    h.internals.controlLiveness.check()
    await new Promise(resolve => setImmediate(resolve))
    assert.deepEqual(probes, [{ GetDaemonHealth: null }])
    assert.deepEqual(h.closed, ["control"])
    assert.equal(h.scheduled.length, 1)
    assert.equal(h.scheduled[0]?.message, "kernel did not answer on the control socket")
    assert.equal(h.otherRejected(), null, "replayable requests are replayed on the new socket")
  } finally { h.done() }
})

test("a request waiting for a person is never treated as a silent socket", async () => {
  const probes: unknown[] = []
  const h = lostControlHarness(async (request) => { probes.push(request); throw new Error("kernel request timed out") })
  try {
    h.done()
    h.internals.pendingRequests.register({
      lane: "control", requestId: "sudo-1", requestKind: "RequestKernelSudo", createdAtMs: Date.now() - 60_000, timeoutMs: 0,
      timeoutMessage: "kernel request timed out", resolve: () => undefined, reject: () => undefined, relayPrivateKey: null,
    })
    h.internals.controlLiveness.check()
    await new Promise(resolve => setImmediate(resolve))
    assert.deepEqual(probes, [])
    assert.deepEqual(h.closed, [])
  } finally { h.done() }
})

// (transport4): once an idle view parked its reads for ten seconds, every park looked like a
// silent socket and sent a 13 KB health probe.
test("a parked Browser read is never treated as a silent socket", async () => {
  const probes: unknown[] = []
  const h = lostControlHarness(async (request) => { probes.push(request); throw new Error("kernel request timed out") })
  try {
    h.done()
    for (const op of ["state_wait", "mirror_next"]) h.internals.pendingRequests.register({
      lane: "control", requestId: `park-${op}`, requestKind: "KernelBrowser", request: { KernelBrowser: { command: { op } } }, createdAtMs: Date.now() - 60_000, timeoutMs: 30_000,
      timeoutMessage: "kernel request timed out", resolve: () => undefined, reject: () => undefined, relayPrivateKey: null,
    })
    h.internals.controlLiveness.check()
    await new Promise(resolve => setImmediate(resolve))
    assert.deepEqual(probes, [])
    assert.deepEqual(h.closed, [])
  } finally { h.done() }
})

test("browser kernel heartbeat timeout rejects requests written to the dead event socket", () => {
  const client = new BrowserKernelClient(bootstrap())
  const internals = client as unknown as {
    heartbeatWatchdog: { stop(watchKey?: string): void; stopLane(lane: string): void }
    reconnectController: { canRecoverLane(): boolean; handleEventSocketClosed(input: unknown): void }
    socketLifecycle: { isOpen(): boolean; close(): Promise<void> }
    pendingRequests: BrowserKernelRequestCorrelation
  }
  internals.heartbeatWatchdog = { stop: () => undefined, stopLane: () => undefined }
  internals.reconnectController = { canRecoverLane: () => true, handleEventSocketClosed: () => undefined }
  internals.socketLifecycle = { isOpen: () => true, close: async () => undefined }
  let rejected: Error | null = null
  internals.pendingRequests.register({
    lane: "event", requestId: "subscribe-1", requestKind: "SubscribeSession", timeoutMs: 120_000,
    timeoutMessage: "kernel request timed out", resolve: () => undefined, reject: (error) => { rejected = error }, relayPrivateKey: null,
  })
  ;(client as unknown as { handleHeartbeatTimeout(lane: "event", watchKey: string): void })
    .handleHeartbeatTimeout("event", "session:session-1:attachment-1")
  assert.match(String(rejected), /kernel heartbeat timeout/)
  assert.equal(internals.pendingRequests.list("event").length, 0)
})

test("inventory retains its socket through a twenty-second peer outage", t => {
  t.mock.timers.enable({ apis: ["setTimeout"] })
  const client = new BrowserKernelClient(bootstrap())
  const internals = client as any, closed: string[] = []
  internals.heartbeatWatchdog.deps.isActive = () => true
  internals.heartbeatWatchdog.deps.timer = { setTimeout: (callback: () => void, delay: number) => setTimeout(callback, delay), clearTimeout: (id: ReturnType<typeof setTimeout>) => clearTimeout(id) }
  internals.reconnectController = { canRecoverLane: () => true, handleEventSocketClosed: () => {} }
  internals.socketLifecycle = { isOpen: () => true, isReceivingResponse: () => false, close: async (lane: string) => { closed.push(lane) } }
  internals.heartbeatWatchdog.noteActivity("inventory_event", "room_list")
  t.mock.timers.tick(20_000)
  assert.deepEqual(closed, [], "a temporary relay outage must retain the inventory socket")
  t.mock.timers.tick(10_001)
  assert.deepEqual(closed, ["inventory_event"], "a silent inventory still recovers")
  internals.heartbeatWatchdog.noteActivity("event", "session:a:b")
  t.mock.timers.tick(15_001)
  assert.deepEqual(closed, ["inventory_event", "event"], "session recovery keeps its shorter deadline")
  internals.heartbeatWatchdog.stop()
})

test("row 548: a relay kernel_reload close on one client notifies sibling clients of the same kernel", async () => {
  const pacing = new KernelTargetPacing()
  const navigatorClient = new BrowserKernelClient(bootstrap(), { pacing })
  const roomBrowserClient = new BrowserKernelClient(bootstrap(), { pacing })
  try {
    let reloads = 0
    const off = roomBrowserClient.onKernelReload(() => { reloads += 1 })
    const internals = navigatorClient as unknown as { frameRouter: { handle(data: string, lane: "event"): Promise<void> } }
    await internals.frameRouter.handle(JSON.stringify({ kind: "close", reason: "target daemon disconnected from relay", kernel_reload: true }), "event")

    assert.equal(reloads, 1, "sibling control-only Room Browser client hears the relay kernel_reload close")
    off()
  } finally {
    await Promise.all([navigatorClient.close(), roomBrowserClient.close()])
  }
})

test("row 548: BrowserKernelClient.close unsubscribes onKernelReload from shared KernelTargetPacing and a disposed client returns a no-op", async () => {
  const pacing = new KernelTargetPacing()
  const navigatorClient = new BrowserKernelClient(bootstrap(), { pacing })
  const roomBrowserClient = new BrowserKernelClient(bootstrap(), { pacing })
  try {
    let reloads = 0
    // Intentionally do not call the returned unsubscribe before closing roomBrowserClient.
    roomBrowserClient.onKernelReload(() => { reloads += 1 })
    const internals = navigatorClient as unknown as { frameRouter: { handle(data: string, lane: "event"): Promise<void> } }
    await internals.frameRouter.handle(JSON.stringify({ kind: "close", reason: "target daemon disconnected from relay", kernel_reload: true }), "event")
    assert.equal(reloads, 1)

    await roomBrowserClient.close()

    let disposedReloads = 0
    const offDisposed = roomBrowserClient.onKernelReload(() => { disposedReloads += 1 })
    await internals.frameRouter.handle(JSON.stringify({ kind: "close", reason: "target daemon disconnected from relay", kernel_reload: true }), "event")
    assert.equal(reloads, 1, "closed client must not leak onKernelReload listeners into shared KernelTargetPacing")
    assert.equal(disposedReloads, 0, "disposed client must return a no-op from onKernelReload")
    offDisposed()
  } finally {
    await Promise.all([navigatorClient.close(), roomBrowserClient.close()])
  }
})

for (const protocol of [undefined, null, "950", 0, -1, 950.5, NaN, Infinity]) test(`protocol discovery rejects ${String(protocol)}`, async t => {
  const client = new BrowserKernelClient(bootstrap())
  t.mock.method(client, "send", async () => ({ RelayStatus: { status: { local_daemon_protocol_version: protocol } } }))
  try {
    await assert.rejects(client.readProtocol(), /Update the machine and reconnect/)
    assert.equal(client.localDaemonProtocolVersion, undefined)
  } finally { await client.close() }
})

test("local UI receives the chosen machine name or hostname from protocol discovery", async t => {
  const names: string[] = []
  const client = new BrowserKernelClient(bootstrap(), { onMachineName: (name: string) => names.push(name) })
  let alias = "My phone"
  t.mock.method(client, "send", async () => ({ RelayStatus: { status: {
    local_daemon_protocol_version: 1041, machine_alias: alias, os_machine_name: "mobian",
  } } }))
  try {
    await client.readProtocol()
    alias = " "
    await client.readProtocol()
    assert.deepEqual(names, ["My phone", "mobian"])
  } finally { await client.close() }
})

test("protocol discovery gives a kernel that just connected seconds to answer, not 1.25 s, so a slow answer does not close a link about to be ready", async t => {
  const client = new BrowserKernelClient(bootstrap())
  let budget: number | undefined
  t.mock.method(client, "send", async (_request: unknown, options?: { readonly timeoutMs?: number }) => { budget = options?.timeoutMs; return { RelayStatus: { status: { local_daemon_protocol_version: 999 } } } })
  try {
    await client.readProtocol()
    assert.ok((budget ?? 0) >= 3_000 && (budget ?? 0) < 10_000, `discovery was given ${budget} ms, inside the link's ten second attempt`)
    assert.equal(client.localDaemonProtocolVersion, 999)
  } finally { await client.close() }
})

test("late protocol discovery cannot change a retired client", async t => {
  const client = new BrowserKernelClient(bootstrap())
  let release!: (value: unknown) => void
  t.mock.method(client, "send", () => new Promise(resolve => { release = resolve }))
  const pending = client.readProtocol()
  await client.close()
  release({ RelayStatus: { status: { local_daemon_protocol_version: 950 } } })
  await assert.rejects(pending, /Kernel changed/)
  assert.equal(client.localDaemonProtocolVersion, undefined)
})

for (const change of ["kernel", "owner", "authentication"] as const) test(`late protocol discovery is fenced across ${change} changes`, async t => {
  const fence = new BrowserAuthenticationGenerationFence()
  const source = bootstrap()
  const next = change === "kernel" ? { ...source, target: { ...source.target, daemonId: "other-kernel" } }
    : { ...source, profile: { accountId: "another-account", realmId: "realm", userId: "user" } }
  const client = new BrowserKernelClient(source, { authenticationGeneration: fence, refreshBootstrap: async () => next })
  let release!: (value: unknown) => void
  t.mock.method(client, "send", () => new Promise(resolve => { release = resolve }))
  const pending = client.readProtocol()
  if (change === "authentication") fence.advance()
  else await (client as unknown as { bootstrapState: { refreshNow(): Promise<void> } }).bootstrapState.refreshNow()
  release({ RelayStatus: { status: { local_daemon_protocol_version: 950 } } })
  try {
    await assert.rejects(pending, /Kernel changed|stale browser authentication generation/)
    assert.equal(client.localDaemonProtocolVersion, undefined)
  } finally { await client.close() }
})

// A Room collaborator reaches the kernel through the relay, which refuses every request without a session
// scope except the few a Room client needs (relay_collaborator_gate.rs). The connection must live on those.
const roomClientRequests = ["GetDaemonHealth", "GetRoomListSnapshot", "GetTerminalCommandCatalog", "GetProviderCatalog", "GetClientCatalogSnapshot", "GetClientCatalogRevisions"]

test("the control socket's liveness probe is a request a Room collaborator may send", async () => {
  const probes: object[] = []
  const h = lostControlHarness(async (request) => {
    probes.push(request as object)
    throw new Error("kernel request timed out")
  })
  try {
    h.internals.controlLiveness.check()
    await new Promise(resolve => setImmediate(resolve))
    assert.equal(probes.length, 1)
    assert.ok(roomClientRequests.includes(Object.keys(probes[0]!)[0]!), `the probe ${JSON.stringify(probes[0])} is refused to a collaborator`)
  } finally { h.done() }
})

test("a kernel that refuses a collaborator its status still connects with the protocol its grant names", async t => {
  const client = new BrowserKernelClient(bootstrap(572))
  t.mock.method(client, "send", async () => {
    throw new BrowserKernelRequestError({ code: "kernel_request_failed", message: "user `collaborator` cannot perform `use this kernel outside a room` on `this kernel` owned by `owner`", retryable: false })
  })
  try {
    await client.readProtocol()
    assert.equal(client.localDaemonProtocolVersion, 572)
  } finally { await client.close() }
})

test("a status read that is lost, not refused, still fails protocol discovery", async t => {
  const client = new BrowserKernelClient(bootstrap(572))
  t.mock.method(client, "send", async () => { throw new Error("kernel request timed out") })
  try {
    await assert.rejects(client.readProtocol(), /timed out/)
  } finally { await client.close() }
})

for (const stage of ["in flight", "retrying"] as const) test(`a new Room subscription preserves the inventory recovery ${stage}`, async t => {
  const client = new BrowserKernelClient(bootstrap())
  const directory = new BrowserKernelSubscriptionDirectory(new BrowserKernelSubscriptionStore("recovery", null))
  directory.set({ key: "room_list", sessionId: "", attachmentId: "", scope: "room_list",
    relaySubscriptionId: "inventory", relayKeypair: null, lastReceivedEventId: null })
  const timers = new Map<number, () => void>()
  const events: string[] = []
  let nextTimer = 0, attempts = 0
  let release = () => {}
  const pending = new Promise<void>(resolve => { release = resolve })
  const recovery = new BrowserKernelReconnectController({
    subscriptionDirectory: directory, hasEventHandlers: () => true,
    emitKernelEvent: event => { events.push(event.event) }, logTransport: () => {}, random: () => 0,
    timer: { setTimeout: callback => { const id = ++nextTimer; timers.set(id, callback); return id }, clearTimeout: id => { timers.delete(id) } },
    sendRelaySubscribe: async () => { if (++attempts === 1) { if (stage === "retrying") throw new Error("kernel is away"); await pending } },
  })
  const internals = client as unknown as {
    reconnectController: BrowserKernelReconnectController
    subscriptionController: { subscribeToKernelEvents(sessionId: string, attachmentId: string): Promise<void> }
    heartbeatWatchdog: { noteActivity(): void }
  }
  internals.reconnectController = recovery
  t.mock.method(internals.subscriptionController, "subscribeToKernelEvents", async () => {})
  t.mock.method(internals.heartbeatWatchdog, "noteActivity", () => {})
  try {
    const resuming = recovery.resumeKernelSubscriptions()
    if (stage === "retrying") await resuming
    await client.subscribeToKernelEvents("new-room", "new-attachment")
    if (stage === "retrying") {
      assert.equal(timers.size, 1, "the inventory retry remains scheduled after the Room subscribes")
      const callback = timers.values().next().value!
      timers.clear(); callback()
      for (let i = 0; i < 20; i++) await Promise.resolve()
    } else { release(); await resuming }
    assert.ok(events.includes("transport_resumed"), "the other subscription completes its own recovery")
  } finally { release(); await client.close() }
})

test("the session lane stays watched until its last subscription ends, one heartbeat serving them all", async () => {
  const client = new BrowserKernelClient(bootstrap())
  const live = [{ scope: "session" }, { scope: "session" }]
  const stopped: string[] = []
  const internals = client as unknown as {
    subscriptionController: { unsubscribeFromKernelEvents(sessionId: string, attachmentId: string): Promise<void>; directory: { values(): unknown[] } }
    heartbeatWatchdog: { stopLane(lane: string): void }
  }
  internals.subscriptionController = {
    unsubscribeFromKernelEvents: async () => { live.pop() },
    directory: { values: () => live },
  }
  internals.heartbeatWatchdog = { stopLane: lane => stopped.push(lane) }

  await client.unsubscribeFromKernelEvents("session-1", "attachment-2")
  assert.deepEqual(stopped, [], "another subscription still carries the lane's heartbeat")
  await client.unsubscribeFromKernelEvents("session-1", "attachment-1")
  assert.deepEqual(stopped, ["event"])
})

test("row 341: protocol discovery keeps the kernel's advertised capabilities; a kernel that names none advertises none", async t => {
  const client = new BrowserKernelClient(bootstrap())
  let status: Record<string, unknown> = { local_daemon_protocol_version: 1015, capabilities: ["viewer_density_stills_v1", 7] }
  t.mock.method(client, "send", async () => ({ RelayStatus: { status } }))
  try {
    assert.deepEqual(client.localDaemonCapabilities, [], "nothing is assumed before discovery")
    await client.readProtocol()
    assert.deepEqual(client.localDaemonCapabilities, ["viewer_density_stills_v1"], "strings only")
    status = { local_daemon_protocol_version: 1015 }
    await client.readProtocol()
    assert.deepEqual(client.localDaemonCapabilities, [], "the same protocol number without the capability")
  } finally { await client.close() }
})

test("V3: visibilitychange to visible probes an open control socket via controlLiveness.probeNow()", async t => {
  const listeners = new Map<string, Set<() => void>>()
  const fakeDoc = {
    visibilityState: "hidden",
    addEventListener(type: string, fn: () => void) { (listeners.get(type) ?? listeners.set(type, new Set()).get(type)!).add(fn) },
    removeEventListener(type: string, fn: () => void) { listeners.get(type)?.delete(fn) },
  }
  const priorDoc = (globalThis as Record<string, unknown>).document
  Object.defineProperty(globalThis, "document", { value: fakeDoc, configurable: true, writable: true })
  const client = new BrowserKernelClient(bootstrap())
  let probed = 0
  const internals = client as unknown as {
    socketLifecycle: { isCurrentOpen(lane: string): boolean }
    controlLiveness: { probeNow?: () => void }
  }
  t.mock.method(internals.socketLifecycle, "isCurrentOpen", (lane: string) => lane === "control")
  const origProbeNow = internals.controlLiveness.probeNow
  internals.controlLiveness.probeNow = () => { probed++; origProbeNow?.call(internals.controlLiveness) }
  try {
    assert.equal(typeof origProbeNow, "function", "controlLiveness exposes probeNow()")
    fakeDoc.visibilityState = "visible"
    for (const fn of listeners.get("visibilitychange") ?? []) fn()
    assert.equal(probed, 1, "returning to visible proactively probes the open control socket")
  } finally {
    await client.close()
    if (priorDoc === undefined) delete (globalThis as Record<string, unknown>).document
    else Object.defineProperty(globalThis, "document", { value: priorDoc, configurable: true, writable: true })
  }
})

test("row 1290: visibilitychange to visible wakes throttled reconnect and tightens/recovers a silent event lane", async t => {
  const listeners = new Map<string, Set<() => void>>()
  const fakeDoc = {
    visibilityState: "hidden",
    addEventListener(type: string, fn: () => void) { (listeners.get(type) ?? listeners.set(type, new Set()).get(type)!).add(fn) },
    removeEventListener(type: string, fn: () => void) { listeners.get(type)?.delete(fn) },
  }
  const priorDoc = (globalThis as Record<string, unknown>).document
  Object.defineProperty(globalThis, "document", { value: fakeDoc, configurable: true, writable: true })
  const client = new BrowserKernelClient(bootstrap())
  let linkRestoredCalls = 0
  let recoveredLanes: string[] = []
  let tightened: { lane: string; timeoutMs: number }[] = []
  const internals = client as unknown as {
    subscriptionController: { directory: { set(sub: Record<string, unknown>): void } }
    socketLifecycle: { isCurrentOpen(lane: string): boolean }
    reconnectController: { canRecoverLane(lane: string): boolean; linkRestored(): void }
    heartbeatWatchdog: { tighten?: (lane: string, timeoutMs: number) => void }
    lastEventLaneInboundAtMs?: number
    handleHeartbeatTimeout: (lane: string, watchKey: string) => void
  }
  internals.subscriptionController.directory.set({
    key: "session:s1:a1",
    sessionId: "s1",
    attachmentId: "a1",
    scope: "session",
    relaySubscriptionId: "sub-event-1",
    relayKeypair: { privateKey: {} as CryptoKey, publicKeyBase64: "pk" },
    lastReceivedEventId: 1,
  })
  t.mock.method(internals.socketLifecycle, "isCurrentOpen", (lane: string) => lane === "event")
  t.mock.method(internals.reconnectController, "canRecoverLane", (lane: string) => lane === "event")
  t.mock.method(internals.reconnectController, "linkRestored", () => { linkRestoredCalls++ })
  t.mock.method(internals, "handleHeartbeatTimeout", (lane: string) => { recoveredLanes.push(lane) })
  const origTighten = internals.heartbeatWatchdog.tighten
  internals.heartbeatWatchdog.tighten = (lane: string, timeoutMs: number) => {
    tightened.push({ lane, timeoutMs })
    origTighten?.call(internals.heartbeatWatchdog, lane, timeoutMs)
  }
  try {
    // Case A: event lane quiet for 8s (more than one 5s heartbeat) -> wakes reconnect + tightens watchdog to <= 1s.
    internals.lastEventLaneInboundAtMs = Date.now() - 8_000
    fakeDoc.visibilityState = "visible"
    for (const fn of listeners.get("visibilitychange") ?? []) fn()
    assert.equal(linkRestoredCalls, 1, "returning to visible wakes throttled reconnect backoff")
    assert.deepEqual(tightened, [{ lane: "event", timeoutMs: 1_000 }], "stale event lane tightens watchdog to 1s")
    assert.deepEqual(recoveredLanes, [], "8s quiet tightens rather than immediately dropping")

    // Case B: event lane quiet for >= 15s (watchdog expired while tab was frozen) -> recovers immediately.
    internals.lastEventLaneInboundAtMs = Date.now() - 20_000
    for (const fn of listeners.get("visibilitychange") ?? []) fn()
    assert.deepEqual(recoveredLanes, ["event"], "event lane silent past watchdog window recovers immediately on wake")
  } finally {
    await client.close()
    if (priorDoc === undefined) delete (globalThis as Record<string, unknown>).document
    else Object.defineProperty(globalThis, "document", { value: priorDoc, configurable: true, writable: true })
  }
})

test("row 1290: control-only failure preserves healthy event lane past its 5s heartbeat and only recovers if heartbeat is missed", async t => {
  t.mock.timers.enable({ apis: ["setTimeout", "Date"], now: 100_000 })
  const client = new BrowserKernelClient(bootstrap())
  const recovered: string[] = []
  const internals = client as unknown as {
    socketLifecycle: { isCurrentOpen(lane: string): boolean; isOpen(lane: string): boolean; close(lane: string): Promise<void>; clear(lane: string): void }
    subscriptionController: { directory: { values(): readonly { scope: string }[] } }
    reconnectController: { canRecoverLane(lane: string): boolean }
    heartbeatWatchdog: { noteActivity(lane: string): void }
    lastEventLaneInboundAtMs: number
    loseControlSocket(reason: string): Promise<void>
    handleHeartbeatTimeout(lane: string, watchKey: string): void
  }
  t.mock.method(internals.socketLifecycle, "isCurrentOpen", (lane: string) => lane === "event")
  t.mock.method(internals.socketLifecycle, "isOpen", (lane: string) => lane === "event")
  t.mock.method(internals.socketLifecycle, "close", async () => {})
  t.mock.method(internals.subscriptionController.directory, "values", () => [{ scope: "session" }])
  t.mock.method(internals.reconnectController, "canRecoverLane", (lane: string) => lane === "event")
  t.mock.method(internals, "handleHeartbeatTimeout", (lane: string) => { recovered.push(lane) })
  try {
    // Heartbeat received at t = 0.
    internals.lastEventLaneInboundAtMs = Date.now()
    internals.heartbeatWatchdog.noteActivity("event")

    // Control probe fails at t = 2.5 s (control-only half-open failure).
    t.mock.timers.tick(2_500)
    await internals.loseControlSocket("kernel did not answer on the control socket")

    // At t = 3.5 s and t = 5.0 s the healthy event lane must still be alive waiting for its 5 s heartbeat.
    t.mock.timers.tick(1_000)
    assert.deepEqual(recovered, [], "event lane must not close at t=3.5s before its 5s heartbeat is due")
    t.mock.timers.tick(1_500)
    assert.deepEqual(recovered, [], "event lane stays alive through the 5s heartbeat deadline")

    // Normal heartbeat arrives at t = 5.0 s -> resets watchdog to full 15 s.
    internals.lastEventLaneInboundAtMs = Date.now()
    internals.heartbeatWatchdog.noteActivity("event")
    t.mock.timers.tick(3_000)
    assert.deepEqual(recovered, [], "a normal heartbeat at 5s keeps the event lane open")

    // If control fails again and NO heartbeat arrives past the 5s + 1s tolerance window, event lane recovers.
    await internals.loseControlSocket("kernel did not answer on the control socket")
    t.mock.timers.tick(2_999)
    assert.deepEqual(recovered, [], "still within 5s + 1s tolerance window")
    t.mock.timers.tick(1)
    assert.deepEqual(recovered, ["event"], "missed heartbeat after control loss recovers the event lane at 6s")
  } finally {
    await client.close()
  }
})

test("device_area lock transition to unlocked wakes pending reconnects immediately", async t => {
  const client = new BrowserKernelClient(bootstrap())
  let linkRestoredCalls = 0
  const internals = client as unknown as {
    reconnectController: { linkRestored(): void }
    emitKernelEvent: (event: Record<string, unknown>) => void
  }
  t.mock.method(internals.reconnectController, "linkRestored", () => { linkRestoredCalls++ })
  try {
    internals.emitKernelEvent({
      event: "kernel_resource_changed",
      resource: "device_area",
      params: { area: "lock" },
      revision: "1",
      body: { snapshot: { data: { result: { op: "lock", lock: { locked: true } } } } },
    })
    assert.equal(linkRestoredCalls, 0, "locked snapshot must not wake deferred subscriptions")

    internals.emitKernelEvent({
      event: "kernel_resource_changed",
      resource: "device_area",
      params: { area: "lock" },
      revision: "2",
      body: { snapshot: { data: { result: { op: "lock", lock: { locked: false } } } } },
    })
    assert.equal(linkRestoredCalls, 1, "unlocked snapshot wakes deferred room_list/session reconnects immediately")
  } finally {
    await client.close()
  }
})

test("row 2296: target daemon disconnect on an event lane drops control and notifies control-loss listeners at once", async t => {
  const client = new BrowserKernelClient(bootstrap())
  let controlLosses = 0
  let closedControl = 0
  client.onControlTransportLost(() => { controlLosses++ })
  const internals = client as unknown as {
    socketLifecycle: {
      isOpen: (lane: "control" | "event" | "inventory_event") => boolean
      close: (lane: "control" | "event" | "inventory_event") => Promise<void>
      clear: (lane: "control" | "event" | "inventory_event") => void
    }
    handleSocketClosed: (lane: "control" | "event" | "inventory_event", message: string, diagnostic?: Record<string, unknown>) => void
  }
  let controlOpen = true
  t.mock.method(internals.socketLifecycle, "isOpen", (lane: string) => lane === "control" && controlOpen)
  t.mock.method(internals.socketLifecycle, "close", async (lane: string) => { if (lane === "control") { controlOpen = false; closedControl++ } })
  t.mock.method(internals.socketLifecycle, "clear", (lane: string) => { if (lane === "control") controlOpen = false })
  try {
    internals.handleSocketClosed("event", "target daemon disconnected from relay", {})
    await new Promise(resolve => setTimeout(resolve, 10))
    assert.equal(closedControl, 1, "open control socket is closed when relay announces target daemon disconnected")
    assert.equal(controlLosses, 1, "onControlTransportLost fires immediately instead of waiting for liveness timeout")
  } finally {
    await client.close()
  }
})
