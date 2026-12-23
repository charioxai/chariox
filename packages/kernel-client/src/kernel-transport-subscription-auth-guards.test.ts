import assert from "node:assert/strict"
import test from "node:test"
import { createKernelSessionSubscriptionStart } from "./kernel-subscriptions.js"
import { extractTransportRequest } from "./kernel-transport-requests.js"
import { localKernelAuthTokenPath } from "./local-kernel-auth-token.js"

test("extractTransportRequest rejects array/inherited transport envelopes and non-finite/negative numeric fields", () => {
  const inherited = Object.create({ __kernel_transport: { type: "unsubscribe" } })
  assert.equal(extractTransportRequest(inherited), null)

  const arr = Object.assign([], { __kernel_transport: { type: "unsubscribe" } })
  assert.equal(extractTransportRequest(arr), null)

  const parsed = extractTransportRequest({
    __kernel_transport: {
      type: "subscribe",
      session_id: "s1",
      attachment_id: "a1",
      resume_from_event_id: Number.NaN,
      heartbeat_interval_ms: -5,
    },
  })
  assert.deepEqual(parsed, {
    type: "subscribe",
    session_id: "s1",
    attachment_id: "a1",
    subscription_scope: null,
    resume_from_event_id: null,
  })
})

test("createKernelSessionSubscriptionStart drops non-finite heartbeats and negative/non-integer resume ids", () => {
  const previous = {
    sessionId: "s1",
    attachmentId: "a1",
    scope: "session" as const,
    relaySubscriptionId: null,
    relayPublicKey: null,
    relayDecryptEvent: null,
  }
  const started = createKernelSessionSubscriptionStart({
    previous,
    lastReceivedEventId: Number.NaN,
    sessionId: "s1",
    attachmentId: "a1",
    relaySubscriptionId: null,
    heartbeatIntervalMs: Number.POSITIVE_INFINITY,
  })
  assert.equal(started.resumeFromEventId, null)
  assert.equal(started.resetLastReceivedEventId, true)
  assert.equal("heartbeatIntervalMs" in started.subscription, false)
})

test("localKernelAuthTokenPath rejects port 0 and preserves literal kernel state directories", () => {
  assert.equal(localKernelAuthTokenPath("ws://127.0.0.1:0", { CHARIOX_HOME: "/tmp/c" }), null)
  // Match Rust config/paths.rs::default_state_dir: nonempty env paths (including trailing spaces) are verbatim.
  assert.equal(
    localKernelAuthTokenPath("ws://127.0.0.1:43118", {
      CHARIOX_HOME: "/tmp/kernel ",
      XDG_STATE_HOME: "/tmp/xdg",
    }),
    "/tmp/kernel /state/kernel-local-auth/43118.token",
  )
  assert.equal(
    localKernelAuthTokenPath("ws://127.0.0.1:43118", {
      CHARIOX_HOME: "",
      XDG_STATE_HOME: "/tmp/xdg ",
    }),
    "/tmp/xdg /chariox/kernel-local-auth/43118.token",
  )
})
