import assert from "node:assert/strict"
import test from "node:test"

import {
  createRelayKeypair,
  decryptRelayPayload,
  relayPublicKeyFromPrivateKey,
  RelayClientIdentity,
} from "./relay-crypto.js"
import {
  buildRelayConnectFrame,
  buildRelaySubscribeFrame,
  buildRelayUnsubscribeFrame,
  decryptRelayPayloadFromExpectedSender,
  normalizeRelayRequest,
  requireRelayTarget,
} from "./relay-transport.js"

test("relay requests preserve the request id as the kernel command id", () => {
  const daemon = createRelayKeypair()
  const request = {
    PumpTerminalOutput: {
      session_id: "session-1",
      attachment_id: "attachment-1",
    },
  }
  const normalized = normalizeRelayRequest(
    "request-1",
    request,
    { daemon_id: "daemon-1", daemon_alias: null },
    daemon.publicKeyBase64,
  )

  assert.deepEqual(
    JSON.parse(decryptRelayPayload(daemon.privateKey, normalized.frame.encrypted_request)),
    {
      command_id: "request-1",
      request,
    },
  )
})

test("relay requests use the persistent CLI public key and decrypt with that same identity", () => {
  const privateKey = createRelayKeypair().privateKey
  const identity = new RelayClientIdentity(privateKey)
  const daemon = createRelayKeypair()
  const normalized = normalizeRelayRequest(
    "request-identity",
    { GetDaemonHealth: null },
    { daemon_id: "daemon-1", daemon_alias: null },
    daemon.publicKeyBase64,
    identity,
  )

  assert.equal(normalized.frame.encrypted_request.sender_public_key, identity.publicKeyBase64)
  assert.deepEqual(
    JSON.parse(decryptRelayPayload(daemon.privateKey, normalized.frame.encrypted_request)),
    { command_id: "request-identity", request: { GetDaemonHealth: null } },
  )
  assert.equal(typeof normalized.decryptResponse, "function")
  assert.equal(Object.keys(identity).includes("privateKey"), false)
  assert.throws(() => identity.decrypt({
    ...normalized.frame.encrypted_request,
    sender_public_key: "foreign-server-key",
  }, daemon.publicKeyBase64), /sender identity mismatch/)
  privateKey.fill(0)
})

for (const persistent of [false, true]) {
  test(`relay responses pin the ${persistent ? "persistent" : "ephemeral"} caller key to the daemon sender`, () => {
    const clientKeypair = createRelayKeypair()
    const identity = persistent ? new RelayClientIdentity(clientKeypair.privateKey) : null
    const daemon = new RelayClientIdentity(createRelayKeypair().privateKey)
    const foreignDaemon = new RelayClientIdentity(createRelayKeypair().privateKey)
    const normalized = normalizeRelayRequest(
      `request-${persistent ? "persistent" : "ephemeral"}-sender-pin`,
      { GetDaemonHealth: null },
      { daemon_id: "daemon-1", daemon_alias: null },
      daemon.publicKeyBase64,
      identity,
    )
    const clientPublicKey = normalized.frame.encrypted_request.sender_public_key
    const responseText = JSON.stringify({ accepted: true })
    const validResponse = daemon.encrypt(clientPublicKey, responseText)
    const wrongSenderResponse = foreignDaemon.encrypt(clientPublicKey, responseText)

    assert.equal(normalized.decryptResponse(validResponse), responseText)
    assert.throws(() => normalized.decryptResponse(wrongSenderResponse), /relay sender identity mismatch/)
    clientKeypair.privateKey.fill(0)
  })
}

test("reconnected relay requests keep the same paired caller identity", () => {
  const privateKey = createRelayKeypair().privateKey
  const identity = new RelayClientIdentity(privateKey)
  const firstDaemon = new RelayClientIdentity(createRelayKeypair().privateKey)
  const reconnectedDaemon = new RelayClientIdentity(createRelayKeypair().privateKey)
  const first = normalizeRelayRequest(
    "request-before-reconnect",
    { GetDaemonHealth: null },
    { daemon_id: "daemon-1", daemon_alias: null },
    firstDaemon.publicKeyBase64,
    identity,
  )
  const reconnected = normalizeRelayRequest(
    "request-after-reconnect",
    { GetDaemonHealth: null },
    { daemon_id: "daemon-1", daemon_alias: null },
    reconnectedDaemon.publicKeyBase64,
    identity,
  )

  assert.equal(first.frame.encrypted_request.sender_public_key, identity.publicKeyBase64)
  assert.equal(reconnected.frame.encrypted_request.sender_public_key, identity.publicKeyBase64)
  assert.notEqual(first.frame.encrypted_request.nonce, reconnected.frame.encrypted_request.nonce)
  const firstRecipient = first.frame.encrypted_request.sender_public_key
  const reconnectedRecipient = reconnected.frame.encrypted_request.sender_public_key
  assert.equal(first.decryptResponse(firstDaemon.encrypt(firstRecipient, "first-generation")), "first-generation")
  assert.throws(
    () => reconnected.decryptResponse(firstDaemon.encrypt(reconnectedRecipient, "stale-generation")),
    /relay sender identity mismatch/,
  )
  assert.equal(
    reconnected.decryptResponse(reconnectedDaemon.encrypt(reconnectedRecipient, "reconnected-generation")),
    "reconnected-generation",
  )
  privateKey.fill(0)
})

test("relay requests do not double-envelope an already normalized command", () => {
  const daemon = createRelayKeypair()
  const request = {
    ImportSliceProviderAuth: {
      slice_ref: "workspace-slice-5pwn7",
      provider: "codex",
      account_profile: "default",
    },
  }
  const normalized = normalizeRelayRequest(
    "relay-request-1",
    { command_id: "web-command-1", request },
    { daemon_id: "home-kernel", daemon_alias: null },
    daemon.publicKeyBase64,
  )

  assert.deepEqual(
    JSON.parse(decryptRelayPayload(daemon.privateKey, normalized.frame.encrypted_request)),
    {
      command_id: "web-command-1",
      request,
    },
  )
})

test("buildRelaySubscribeFrame projects scoped relay subscriptions", () => {
  const frame = buildRelaySubscribeFrame({
    requestId: "request-1",
    subscriptionId: "subscription-1",
    target: { daemon_id: "daemon-1", daemon_alias: null },
    sessionId: "session-1",
    attachmentId: "attachment-1",
    clientPublicKey: "client-public-key",
    resumeFromEventId: 42,
    subscriptionScope: "room_list",
  })

  assert.deepEqual(frame, {
    kind: "client_subscribe",
    request_id: "request-1",
    subscription_id: "subscription-1",
    target: { daemon_id: "daemon-1", daemon_alias: null },
    session_id: "session-1",
    attachment_id: "attachment-1",
    client_public_key: "client-public-key",
    resume_from_event_id: 42,
    subscription_scope: "room_list",
  })
})

test("buildRelaySubscribeFrame omits absent subscription scope", () => {
  const frame = buildRelaySubscribeFrame({
    requestId: "request-1",
    subscriptionId: "subscription-1",
    target: { daemon_id: null, daemon_alias: "machine" },
    sessionId: "session-1",
    attachmentId: "attachment-1",
    clientPublicKey: "client-public-key",
    resumeFromEventId: null,
  })

  assert.equal(frame.subscription_scope, undefined)
})

test("buildRelayUnsubscribeFrame derives the client public key", () => {
  const keypair = createRelayKeypair()

  assert.deepEqual(buildRelayUnsubscribeFrame(
    "request-1",
    "subscription-1",
    relayPublicKeyFromPrivateKey(keypair.privateKey),
  ), {
    kind: "client_unsubscribe",
    request_id: "request-1",
    subscription_id: "subscription-1",
    client_public_key: relayPublicKeyFromPrivateKey(keypair.privateKey),
  })
})

test("relay subscription frames require a target", () => {
  assert.throws(() => requireRelayTarget(null), /relay target daemon id or alias is required/)
  assert.throws(() => buildRelaySubscribeFrame({
    requestId: "request-1",
    subscriptionId: "subscription-1",
    target: {},
    sessionId: "session-1",
    attachmentId: "attachment-1",
    clientPublicKey: "client-public-key",
    resumeFromEventId: null,
  }), /relay target daemon id or alias is required/)
})

test("relay subscribe frames carry the requested heartbeat interval only when asked", () => {
  const input = {
    requestId: "request-1",
    subscriptionId: "subscription-1",
    target: { daemon_id: "daemon-1", daemon_alias: null },
    sessionId: "session-1",
    attachmentId: "attachment-1",
    clientPublicKey: "client-key",
    resumeFromEventId: null,
  }
  assert.equal("heartbeat_interval_ms" in buildRelaySubscribeFrame(input), false)
  assert.equal(buildRelaySubscribeFrame({ ...input, heartbeatIntervalMs: 1000 }).heartbeat_interval_ms, 1000)
})

test("relay transport frame builders reject blank tokens/targets, null payloads, and invalid numeric fields", () => {
  assert.throws(() => buildRelayConnectFrame("   ", { daemon_id: "d1", daemon_alias: null }), /relay auth token/)
  assert.throws(() => requireRelayTarget({ daemon_id: "   ", daemon_alias: "  " }), /relay target/)
  assert.throws(
    () => decryptRelayPayloadFromExpectedSender(Buffer.alloc(32), null as never, "sender-key"),
    /relay sender identity mismatch/,
  )
  assert.throws(
    () => decryptRelayPayloadFromExpectedSender(Buffer.alloc(32), { sender_public_key: "   ", nonce: "", ciphertext: "" }, "   "),
    /relay sender identity mismatch/,
  )
  const validSub = {
    requestId: "r1",
    subscriptionId: "s1",
    target: { daemon_id: "d1", daemon_alias: null },
    sessionId: "sess-1",
    attachmentId: "att-1",
    clientPublicKey: "pub-1",
    resumeFromEventId: null as number | null,
  }
  assert.throws(() => buildRelaySubscribeFrame({ ...validSub, resumeFromEventId: -1 }), /resume event id/)
  assert.throws(() => buildRelaySubscribeFrame({ ...validSub, resumeFromEventId: 1.5 }), /resume event id/)
  assert.throws(() => buildRelaySubscribeFrame({ ...validSub, heartbeatIntervalMs: 0 }), /heartbeat interval/)
  assert.throws(() => buildRelaySubscribeFrame({ ...validSub, heartbeatIntervalMs: Number.NaN }), /heartbeat interval/)
  assert.throws(() => buildRelayUnsubscribeFrame(" ", "s1", "pub-1"), /relay request id/)
})
