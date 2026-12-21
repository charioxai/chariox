// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
import assert from "node:assert/strict"
import test from "node:test"

import type { EncryptedRelayPayload } from "./relay-crypto.js"
import { BrowserKernelRequestError } from "./browser-kernel-errors.js"
import { BrowserKernelRequestCorrelation } from "./browser-kernel-request-correlation.js"
import { BrowserKernelRelayResponseHandler } from "./browser-kernel-relay-response-handler.js"
import type { RelayResponseFrame } from "./browser-kernel-transport.js"

test("relay response handler logs unmatched response frames", async () => {
  const harness = responseHandlerHarness()

  await harness.handler.handle(responseFrame({
    requestId: "request-missing",
    encryptedResponse: fakeEncryptedPayload(),
  }))

  assert.deepEqual(harness.logs, [{
    level: "debug",
    event: "relay_response_unmatched_request",
    fields: {
      requestId: "request-missing",
      hasError: false,
      hasEncryptedResponse: true,
    },
  }])
})

test("relay response handler rejects relay errors with diagnostics", async () => {
  const harness = responseHandlerHarness({ nowMs: () => 1_050 })
  const rejected: string[] = []
  const rejectedErrors: Error[] = []
  harness.pendingRequests.register({
    lane: "control",
    requestId: "request-1",
    requestKind: "CreateSession",
    createdAtMs: 1_000,
    resolve: () => undefined,
    reject: (error) => {
      rejected.push(error.message)
      rejectedErrors.push(error)
    },
    relayDaemonPublicKey: "sender",
    relayPrivateKey: fakePrivateKey(),
    timeoutMs: 1_000,
    timeoutMessage: "timed out",
  })

  await harness.handler.handle({
    kind: "client_response",
    request_id: "request-1",
    encrypted_response: null,
    error: {
      message: "denied",
      code: "forbidden",
      retryable: false,
    },
  })

  assert.deepEqual(rejected, ["denied (code=forbidden retryable=false)"])
  assert.ok(rejectedErrors[0] instanceof BrowserKernelRequestError)
  assert.equal((rejectedErrors[0] as BrowserKernelRequestError).code, "forbidden")
  assert.equal((rejectedErrors[0] as BrowserKernelRequestError).retryable, false)
  assert.equal(harness.logs[0]?.event, "relay_request_failed")
  assert.equal(harness.logs[0]?.fields.rttMs, 50)
  assert.equal(harness.logs[0]?.level, "warn", "the one warning goes through the client's log, which limits it per window")
})

test("relay response handler takes a failure the caller expects as an answer, not a transport warning", async () => {
  const harness = responseHandlerHarness()
  const rejected: string[] = []
  harness.pendingRequests.register({
    lane: "control",
    requestId: "request-state",
    requestKind: "GetRoomEnvironmentState",
    createdAtMs: 1_000,
    expectedFailure: /\benvironment_not_found\b/,
    resolve: () => undefined,
    reject: error => rejected.push(error.message),
    relayPrivateKey: fakePrivateKey(),
    timeoutMs: 1_000,
    timeoutMessage: "timed out",
  })
  harness.pendingRequests.register({
    lane: "control",
    requestId: "request-other",
    requestKind: "GetRoomEnvironmentState",
    createdAtMs: 1_000,
    expectedFailure: /\benvironment_not_found\b/,
    resolve: () => undefined,
    reject: error => rejected.push(error.message),
    relayPrivateKey: fakePrivateKey(),
    timeoutMs: 1_000,
    timeoutMessage: "timed out",
  })

  await harness.handler.handle({ kind: "client_response", request_id: "request-state", encrypted_response: null, error: { message: "local transport `environment.state.get` failed: environment_not_found: Room `r` has no Environment", code: "local_transport", retryable: false } })
  assert.equal(rejected.length, 1, "the caller still receives the failure")
  assert.ok(harness.logs.every(entry => entry.level === "debug"), "nothing above debug")

  await harness.handler.handle({ kind: "client_response", request_id: "request-other", encrypted_response: null, error: { message: "kernel busy", code: "unavailable", retryable: true } })
  assert.equal(harness.logs.at(-1)?.event, "relay_request_failed", "any other failure is still a warning")
  assert.equal(harness.logs.at(-1)?.level, "warn")
})

test("expected lifecycle failures match codes as well as the shared refusal message", async () => {
  const harness = responseHandlerHarness()
  const rejected: string[] = []
  const expectedFailure = (_message: string, code?: string | null) => code === "user_domain_stale_reference"
  const register = (requestId: string) => harness.pendingRequests.register({
    lane: "control", requestId, requestKind: "KernelBrowser", createdAtMs: 1_000,
    expectedFailure, resolve: () => undefined, reject: error => rejected.push(error.message),
    relayPrivateKey: fakePrivateKey(), timeoutMs: 1_000, timeoutMessage: "timed out",
  })
  register("retired-binding")
  await harness.handler.handle({ kind: "client_response", request_id: "retired-binding", encrypted_response: null,
    error: { message: "User-domain request refused", code: "user_domain_stale_reference", retryable: false } })
  assert.equal(rejected.length, 1, "the caller still receives the lifecycle refusal")
  assert.deepEqual(harness.logs.filter(entry => entry.level === "warn"), [], "the caller declared this exact refusal expected")

  register("permission-denied")
  await harness.handler.handle({ kind: "client_response", request_id: "permission-denied", encrypted_response: null,
    error: { message: "User-domain request refused", code: "user_domain_not_granted", retryable: false } })
  assert.equal(rejected.length, 2)
  assert.equal(harness.logs.filter(entry => entry.level === "warn").length, 1, "the same generic message with another code still warns")
})

test("a request the kernel keeps refusing logs one warning per streak and one line when it recovers", async () => {
  const harness = responseHandlerHarness({ decryptPayload: async () => ({ ok: true }), nowMs: () => 1_005 })
  const register = (requestId: string) => harness.pendingRequests.register({
    lane: "control", requestId, requestKind: "GetClientCatalogSnapshot", createdAtMs: 1_000,
    resolve: () => undefined, reject: () => undefined, relayDaemonPublicKey: "sender", relayPrivateKey: fakePrivateKey(), timeoutMs: 1_000, timeoutMessage: "timed out",
  })
  const refuse = async (requestId: string) => {
    register(requestId)
    await harness.handler.handle({ kind: "client_response", request_id: requestId, encrypted_response: null, error: { message: "unsupported provider `dev-stub`", code: "local_transport_error", retryable: true } })
  }
  for (let attempt = 0; attempt < 50; attempt++) await refuse(`refused-${attempt}`)
  assert.equal(harness.logs.filter(entry => entry.level === "warn").length, 1, "one warning for the whole streak")

  register("answered")
  await harness.handler.handle(responseFrame({ requestId: "answered", encryptedResponse: fakeEncryptedPayload() }))
  const recovered = harness.logs.filter(entry => entry.event === "relay_request_recovered")
  assert.equal(recovered.length, 1, "one line when the kernel answers again")
  assert.equal(recovered[0]?.level, "info")
  assert.equal(recovered[0]?.fields.failures, 50)

  await refuse("refused-again")
  assert.equal(harness.logs.filter(entry => entry.level === "warn").length, 2, "a new streak warns again")
})

test("relay response handler lets transport recovery consume retryable relay errors", async () => {
  const recovered: string[] = []
  const rejected: string[] = []
  const harness = responseHandlerHarness({
    nowMs: () => 1_050,
    recoverRelayRequest: async (pending, error) => {
      recovered.push(`${pending.requestKind}:${error.code}`)
      return true
    },
  })
  harness.pendingRequests.register({
    lane: "control",
    requestId: "request-1",
    requestKind: "GetSessionHistoryOutline",
    createdAtMs: 1_000,
    resolve: () => undefined,
    reject: (error) => rejected.push(error.message),
    relayDaemonPublicKey: "sender",
    relayPrivateKey: fakePrivateKey(),
    timeoutMs: 1_000,
    timeoutMessage: "timed out",
  })

  await harness.handler.handle({
    kind: "client_response",
    request_id: "request-1",
    encrypted_response: null,
    error: {
      message: "target daemon disconnected from relay",
      code: "target_disconnected",
      retryable: true,
    },
  })

  assert.deepEqual(recovered, ["GetSessionHistoryOutline:target_disconnected"])
  assert.deepEqual(rejected, [])
  assert.equal(harness.logs[0]?.event, "relay_request_failed")
})

test("relay response handler rejects empty response envelopes", async () => {
  const harness = responseHandlerHarness({ nowMs: () => 2_025 })
  const rejected: string[] = []
  harness.pendingRequests.register({
    lane: "control",
    requestId: "request-1",
    requestKind: "GetSessionState",
    createdAtMs: 2_000,
    resolve: () => undefined,
    reject: (error) => rejected.push(error.message),
    relayDaemonPublicKey: "sender",
    relayPrivateKey: null,
    timeoutMs: 1_000,
    timeoutMessage: "timed out",
  })

  await harness.handler.handle(responseFrame({ requestId: "request-1" }))

  assert.deepEqual(rejected, ["kernel response envelope was empty"])
  assert.equal(harness.logs[0]?.event, "relay_request_empty_response")
  assert.equal(harness.logs[0]?.fields.rttMs, 25)
})

test("relay response handler decrypts successful responses", async () => {
  const harness = responseHandlerHarness({
    decryptPayload: async () => ({ ok: true }),
    nowMs: () => 3_009,
  })
  const resolved: unknown[] = []
  harness.pendingRequests.register({
    lane: "control",
    requestId: "request-1",
    requestKind: "GetSessionState",
    createdAtMs: 3_000,
    resolve: (value) => resolved.push(value),
    reject: () => undefined,
    relayDaemonPublicKey: "sender",
    relayPrivateKey: fakePrivateKey(),
    timeoutMs: 1_000,
    timeoutMessage: "timed out",
  })

  await harness.handler.handle(responseFrame({
    requestId: "request-1",
    encryptedResponse: fakeEncryptedPayload(),
  }))

  assert.deepEqual(resolved, [{ ok: true }])
  assert.equal(harness.logs[0]?.event, "relay_request_succeeded")
  assert.equal(harness.logs[0]?.level, "debug", "a per-request trace is a debug line")
  assert.equal(harness.logs[0]?.fields.rttMs, 9)
})

test("relay response handler logs decode failures with request diagnostics", async () => {
  const harness = responseHandlerHarness({
    decryptPayload: async () => { throw new SyntaxError("Unexpected token n in JSON at position 1") },
    nowMs: () => 4_012,
  })
  const rejected: string[] = []
  harness.pendingRequests.register({
    lane: "control",
    requestId: "request-1",
    commandId: "command-1",
    requestKind: "GetSessionState",
    createdAtMs: 4_000,
    resolve: () => undefined,
    reject: (error) => rejected.push(error.message),
    relayDaemonPublicKey: "sender",
    relayPrivateKey: fakePrivateKey(),
    timeoutMs: 1_000,
    timeoutMessage: "timed out",
  })

  await harness.handler.handle(responseFrame({
    requestId: "request-1",
    encryptedResponse: fakeEncryptedPayload(),
  }))

  assert.equal(rejected.length, 1)
  assert.match(rejected[0] ?? "", /Expected property name|Unexpected token/)
  assert.equal(harness.logs[0]?.event, "relay_request_decode_failed")
  assert.equal(harness.logs[0]?.fields.requestId, "request-1")
  assert.equal(harness.logs[0]?.fields.commandId, "command-1")
  assert.equal(harness.logs[0]?.fields.requestKind, "GetSessionState")
  assert.equal(harness.logs[0]?.fields.rttMs, 12)
})

function responseHandlerHarness(options: {
  readonly decryptPayload?: () => Promise<unknown>
  readonly recoverRelayRequest?: ConstructorParameters<typeof BrowserKernelRelayResponseHandler>[0]["recoverRelayRequest"]
  readonly nowMs?: () => number
} = {}): {
  readonly handler: BrowserKernelRelayResponseHandler
  readonly pendingRequests: BrowserKernelRequestCorrelation
  readonly logs: Array<{ level: string; event: string; fields: Record<string, unknown> }>
} {
  const pendingRequests = new BrowserKernelRequestCorrelation()
  const logs: Array<{ level: string; event: string; fields: Record<string, unknown> }> = []
  return {
    pendingRequests,
    logs,
    handler: new BrowserKernelRelayResponseHandler({
      pendingRequests,
      logTransport: (level, event, fields) => logs.push({ level, event, fields }),
      decryptPayload: options.decryptPayload
        ? async () => options.decryptPayload?.() ?? {}
        : undefined,
      recoverRelayRequest: options.recoverRelayRequest,
      nowMs: options.nowMs,
    }),
  }
}

function responseFrame(input: {
  readonly requestId: string
  readonly encryptedResponse?: EncryptedRelayPayload | null
}): RelayResponseFrame {
  return {
    kind: "client_response",
    request_id: input.requestId,
    encrypted_response: input.encryptedResponse ?? null,
    error: null,
  }
}

function fakePrivateKey(): CryptoKey {
  return {} as CryptoKey
}

function fakeEncryptedPayload(): EncryptedRelayPayload {
  return {
    sender_public_key: "sender",
    nonce: "nonce",
    ciphertext: "ciphertext",
  }
}
