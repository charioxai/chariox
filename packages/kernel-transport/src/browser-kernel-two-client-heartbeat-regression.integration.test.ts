// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
import { BrowserAuthenticationGenerationFence } from "./browser-authentication-generation.js"
import assert from "node:assert/strict"
import { readFileSync } from "node:fs"
import test from "node:test"

function recordedSessionStateReply(): { SessionState: Record<string, unknown> } {
  return JSON.parse(readFileSync(new URL("../../../apps/kernel/tests/client-wire/session-state.json", import.meta.url), "utf8"))
}

import {
  BrowserKernelClient,
  type BrowserKernelBootstrap,
  type KernelEvent,
} from "./browser-kernel-client.js"
import { relayCommandEnvelopeMinimumProtocolVersion } from "./browser-kernel-request-sender.js"
import {
  createRelayKeypair,
  decryptRelayPayload,
  encryptRelayPayloadWithKeypair,
  type EncryptedRelayPayload,
  type RelayKeypair,
} from "./relay-crypto.js"

const sessionId = "session-two-client"
const agentId = "agent-terminal"
const expiredBeforeDisconnectAttachmentId = "attachment-expired-before-disconnect"
const siblingAttachmentId = "attachment-sibling"
const recoveredAttachmentId = "attachment-recovered"

test("an open browser client replays missed terminal updates after authentication recovery", async () => {
  const clock = new FakeClock()
  const relay = await FakeRelayNetwork.create()
  const previousWebSocket = globalThis.WebSocket
  const previousWindow = (globalThis as unknown as { window?: unknown }).window
  let bootstrapRefreshes = 0
  const clientA = new BrowserKernelClient(bootstrap(), {
    refreshBootstrap: async () => {
      bootstrapRefreshes += 1
      return {
        ...bootstrap(),
        relayToken: `reauthenticated-relay-token-${bootstrapRefreshes}`,
      }
    },
  })
  const clientB = new BrowserKernelClient(bootstrap())

  ;(globalThis as unknown as { WebSocket: typeof WebSocket }).WebSocket = FakeWebSocket as unknown as typeof WebSocket
  ;(globalThis as unknown as { window: unknown }).window = {
    setTimeout: (callback: () => void, delayMs: number) => clock.setTimeout(callback, delayMs),
    clearTimeout: (timerId: number) => clock.clearTimeout(timerId),
    location: { hostname: "fake-relay.test" },
  }
  FakeWebSocket.network = relay

  const clientAEvents: KernelEvent[] = []
  const clientBEvents: KernelEvent[] = []
  const disposeA = clientA.onKernelEvent((event) => clientAEvents.push(event))
  const disposeB = clientB.onKernelEvent((event) => clientBEvents.push(event))

  try {
    await clientA.subscribeToKernelEvents(sessionId, expiredBeforeDisconnectAttachmentId)
    await clientB.subscribeToKernelEvents(sessionId, siblingAttachmentId)
    await flushMicrotasks(12)

    // Heartbeat traffic keeps the old pane's subscription apparently healthy.
    // The next two authoritative events are delivered only to the fresh pane,
    // while the relay retains them for a cursor-based recovery of the old one.
    await relay.sendHeartbeatForAttachment(expiredBeforeDisconnectAttachmentId)
    await relay.publishSessionEventAndRetainFor(
      siblingAttachmentId,
      expiredBeforeDisconnectAttachmentId,
      { event: "assistant_message_completed", session_id: sessionId, agent_id: agentId },
    )
    await relay.publishSessionEventAndRetainFor(
      siblingAttachmentId,
      expiredBeforeDisconnectAttachmentId,
      {
        event: "agent_activity_changed",
        session_id: sessionId,
        agent_activity: { [agentId]: { status: "idle", busy: false } },
        agent_activity_revision: 12,
      },
    )
    await flushMicrotasks(12)

    assert.equal(
      clientAEvents.some((event) => event.event === "assistant_message_completed"),
      false,
      "the old pane must miss updates while its stale subscription remains open",
    )
    assert.equal(
      clientBEvents.some((event) => event.event === "assistant_message_completed"),
      true,
      "the fresh pane must receive the authoritative completion",
    )

    const recoverAfterAuthentication = (clientA as unknown as {
      recoverAfterAuthentication?: () => Promise<void>
    }).recoverAfterAuthentication
    assert.equal(typeof recoverAfterAuthentication, "function")
    await recoverAfterAuthentication?.call(clientA)
    await driveUntil(clock, () => (
      clientAEvents.some((event) => event.event === "assistant_message_completed")
        && clientAEvents.some((event) => event.event === "agent_activity_changed")
    ))
    await flushMicrotasks(12)

    const oldPaneAttempts = relay.sessionSubscribeResumeCursors.filter((attempt) => (
      attempt.attachmentId === expiredBeforeDisconnectAttachmentId
    ))
    assert.equal(bootstrapRefreshes, 1, "auth recovery must refresh the relay bootstrap once")
    assert.equal(
      oldPaneAttempts.at(-1)?.resumeFromEventId,
      3,
      "auth recovery must resubscribe from the last heartbeat cursor",
    )
    assert.equal(
      clientAEvents.some((event) => event.event === "transport_resumed"),
      true,
      "the old pane must observe the scoped rebind boundary",
    )
    assert.equal(
      clientAEvents.some((event) => event.event === "transport_reconnect_completed"),
      true,
      "the old pane must observe completed recovery before settling",
    )
    assert.equal(
      clientAEvents.some((event) => event.event === "agent_activity_changed"),
      true,
      "the old pane must replay the authoritative activity settlement",
    )
  } finally {
    disposeA()
    disposeB()
    await clientA.close().catch(() => undefined)
    await clientB.close().catch(() => undefined)
    FakeWebSocket.network = null
    if (previousWebSocket === undefined) {
      delete (globalThis as unknown as { WebSocket?: unknown }).WebSocket
    } else {
      ;(globalThis as unknown as { WebSocket: typeof WebSocket }).WebSocket = previousWebSocket
    }
    if (previousWindow === undefined) {
      delete (globalThis as unknown as { window?: unknown }).window
    } else {
      ;(globalThis as unknown as { window: unknown }).window = previousWindow
    }
  }
})

test("authentication recovery supersedes a held pre-auth bootstrap before reopening a control lane", async () => {
  const clock = new FakeClock()
  const relay = await FakeRelayNetwork.create()
  const previousWebSocket = globalThis.WebSocket
  const previousWindow = (globalThis as unknown as { window?: unknown }).window
  let bootstrapRefreshes = 0
  let resolvePreAuthenticationRefresh!: (value: BrowserKernelBootstrap) => void
  const preAuthenticationRefresh = new Promise<BrowserKernelBootstrap>((resolve) => {
    resolvePreAuthenticationRefresh = resolve
  })
  const client = new BrowserKernelClient(bootstrap(), {
    refreshBootstrap: async () => {
      bootstrapRefreshes += 1
      if (bootstrapRefreshes === 1) {
        return preAuthenticationRefresh
      }
      return {
        ...bootstrap(),
        relayToken: "post-authentication-relay-token",
      }
    },
  })

  ;(globalThis as unknown as { WebSocket: typeof WebSocket }).WebSocket = FakeWebSocket as unknown as typeof WebSocket
  ;(globalThis as unknown as { window: unknown }).window = {
    setTimeout: (callback: () => void, delayMs: number) => clock.setTimeout(callback, delayMs),
    clearTimeout: (timerId: number) => clock.clearTimeout(timerId),
    location: { hostname: "fake-relay.test" },
  }
  FakeWebSocket.network = relay

  try {
    await client.connect()

    const bootstrapState = (client as unknown as {
      bootstrapState: { refreshNow(): Promise<void> }
    }).bootstrapState
    const staleRefresh = bootstrapState.refreshNow()
    void staleRefresh.catch(() => undefined)
    await waitForHostCondition(
      () => bootstrapRefreshes === 1,
      "the pre-authentication bootstrap refresh did not start",
    )

    let recoverySettled = false
    const recovery = client.recoverAfterAuthentication().then(
      () => { recoverySettled = true },
      (error: unknown) => {
        recoverySettled = true
        throw error
      },
    )
    await waitForHostCondition(
      () => relay.openSocketCount() === 0,
      "authentication recovery did not retire the pre-authentication control lane",
    )
    await flushMicrotasks(8)
    assert.equal(recoverySettled, false, "recovery must not adopt the held pre-authentication refresh")

    resolvePreAuthenticationRefresh({
      ...bootstrap(),
      relayToken: "discarded-pre-authentication-relay-token",
    })
    await recovery
    assert.equal(bootstrapRefreshes, 2, "authentication recovery must issue a new bootstrap request")

    await client.send({ GetSessionState: { session_id: sessionId } })
    assert.deepEqual(relay.handshakeTokens, [
      "test-relay-token",
      "post-authentication-relay-token",
    ], "only the post-authentication bootstrap credentials may reach the new control handshake")
  } finally {
    await client.close().catch(() => undefined)
    FakeWebSocket.network = null
    if (previousWebSocket === undefined) {
      delete (globalThis as unknown as { WebSocket?: unknown }).WebSocket
    } else {
      ;(globalThis as unknown as { WebSocket: typeof WebSocket }).WebSocket = previousWebSocket
    }
    if (previousWindow === undefined) {
      delete (globalThis as unknown as { window?: unknown }).window
    } else {
      ;(globalThis as unknown as { window: unknown }).window = previousWindow
    }
  }
})

test("authentication generation fences a coalesced lifecycle refresh from a request during recovery", async () => {
  const clock = new FakeClock()
  const relay = await FakeRelayNetwork.create()
  const previousWebSocket = globalThis.WebSocket
  const previousWindow = (globalThis as unknown as { window?: unknown }).window
  let bootstrapRefreshes = 0
  let resolvePreAuthenticationRefresh!: (value: BrowserKernelBootstrap) => void
  let resolvePostAuthenticationRefresh!: (value: BrowserKernelBootstrap) => void
  const preAuthenticationRefresh = new Promise<BrowserKernelBootstrap>((resolve) => {
    resolvePreAuthenticationRefresh = resolve
  })
  const postAuthenticationRefresh = new Promise<BrowserKernelBootstrap>((resolve) => {
    resolvePostAuthenticationRefresh = resolve
  })
  const client = new BrowserKernelClient(expiredBootstrap("initial-expired-token"), {
    refreshBootstrap: async () => {
      bootstrapRefreshes += 1
      if (bootstrapRefreshes === 1) {
        // force the next open to refresh inside the skew, while
        // keeping the currently admitted socket valid during this identity race.
        return { ...expiredBootstrap("pre-authentication-relay-token"),
          relayTokenExpiresAt: new Date(Date.now() + 30_000).toISOString() }
      }
      if (bootstrapRefreshes === 2) {
        return preAuthenticationRefresh
      }
      if (bootstrapRefreshes === 3) {
        return postAuthenticationRefresh
      }
      return bootstrapWithRelayToken("post-authentication-relay-token")
    },
  })

  ;(globalThis as unknown as { WebSocket: typeof WebSocket }).WebSocket = FakeWebSocket as unknown as typeof WebSocket
  ;(globalThis as unknown as { window: unknown }).window = {
    setTimeout: (callback: () => void, delayMs: number) => clock.setTimeout(callback, delayMs),
    clearTimeout: (timerId: number) => clock.clearTimeout(timerId),
    location: { hostname: "fake-relay.test" },
  }
  FakeWebSocket.network = relay

  try {
    await client.connect()
    await client.send({ GetSessionState: { session_id: sessionId } })
    assert.deepEqual(relay.handshakeTokens, ["pre-authentication-relay-token"])

    const socketLifecycle = (client as unknown as {
      socketLifecycle: { close(lane: "control"): Promise<void> }
    }).socketLifecycle
    await socketLifecycle.close("control")

    const preAuthenticationRequest = client.send({ GetSessionState: { session_id: sessionId } })
    void preAuthenticationRequest.catch(() => undefined)
    await waitForHostCondition(
      () => bootstrapRefreshes === 2,
      "the lifecycle-level pre-authentication refresh did not start",
    )

    const recovery = client.recoverAfterAuthentication()
    // Recovery synchronously blocks new socket work and retires the current
    // lane before it waits for the held bootstrap response.
    await flushMicrotasks(4)
    const requestDuringRecovery = client.send({ GetSessionState: { session_id: sessionId } })
    void requestDuringRecovery.catch(() => undefined)

    resolvePreAuthenticationRefresh(expiredBootstrap("discarded-pre-authentication-token"))
    await waitForHostCondition(
      () => bootstrapRefreshes === 3,
      "the post-authentication bootstrap refresh did not start",
    )
    await assert.rejects(
      requestDuringRecovery,
      /browser authentication recovery is pending|stale browser websocket connection attempt/,
      "a request during recovery must not join the pre-authentication lifecycle refresh",
    )
    assert.deepEqual(
      relay.handshakeTokens,
      ["pre-authentication-relay-token"],
      "the request during recovery must not open a second old-identity control socket",
    )
    await assert.rejects(
      preAuthenticationRequest,
      /stale browser websocket connection attempt|stale browser authentication generation/,
    )

    resolvePostAuthenticationRefresh(bootstrapWithRelayToken("post-authentication-relay-token"))
    await recovery
    await client.send({ GetSessionState: { session_id: sessionId } })
    assert.deepEqual(relay.handshakeTokens, [
      "pre-authentication-relay-token",
      "post-authentication-relay-token",
    ])
  } finally {
    await client.close().catch(() => undefined)
    FakeWebSocket.network = null
    if (previousWebSocket === undefined) {
      delete (globalThis as unknown as { WebSocket?: unknown }).WebSocket
    } else {
      ;(globalThis as unknown as { WebSocket: typeof WebSocket }).WebSocket = previousWebSocket
    }
    if (previousWindow === undefined) {
      delete (globalThis as unknown as { window?: unknown }).window
    } else {
      ;(globalThis as unknown as { window: unknown }).window = previousWindow
    }
  }
})

test("a second authentication marker supersedes held control replay and event resubscribe", async () => {
  const clock = new FakeClock()
  const relay = await FakeRelayNetwork.create()
  const previousWebSocket = globalThis.WebSocket
  const previousWindow = (globalThis as unknown as { window?: unknown }).window
  let bootstrapRefreshes = 0
  let resolveFirstAuthenticationRefresh!: (value: BrowserKernelBootstrap) => void
  let resolveSecondAuthenticationRefresh!: (value: BrowserKernelBootstrap) => void
  const firstAuthenticationRefresh = new Promise<BrowserKernelBootstrap>((resolve) => {
    resolveFirstAuthenticationRefresh = resolve
  })
  const secondAuthenticationRefresh = new Promise<BrowserKernelBootstrap>((resolve) => {
    resolveSecondAuthenticationRefresh = resolve
  })
  const client = new BrowserKernelClient(bootstrap(), {
    refreshBootstrap: async () => {
      bootstrapRefreshes += 1
      if (bootstrapRefreshes === 1) {
        return firstAuthenticationRefresh
      }
      if (bootstrapRefreshes === 2) {
        return secondAuthenticationRefresh
      }
      return bootstrapWithRelayToken(`unexpected-authentication-refresh-${bootstrapRefreshes}`)
    },
  })

  ;(globalThis as unknown as { WebSocket: typeof WebSocket }).WebSocket = FakeWebSocket as unknown as typeof WebSocket
  ;(globalThis as unknown as { window: unknown }).window = {
    setTimeout: (callback: () => void, delayMs: number) => clock.setTimeout(callback, delayMs),
    clearTimeout: (timerId: number) => clock.clearTimeout(timerId),
    location: { hostname: "fake-relay.test" },
  }
  FakeWebSocket.network = relay

  const events: KernelEvent[] = []
  const dispose = client.onKernelEvent((event) => events.push(event))
  let firstRecovery: Promise<void> | null = null
  let sameGenerationRecovery: Promise<void> | null = null
  let secondRecovery: Promise<void> | null = null
  try {
    await client.connect()
    await client.subscribeToKernelEvents(sessionId, expiredBeforeDisconnectAttachmentId)
    await flushMicrotasks(12)

    // Keep the request pending so the first recovery must replay it. The
    // initial response is abandoned with its old control socket.
    relay.holdNextSessionHistoryOutlineResponse()
    const replayableRequest = client.send<Record<string, unknown>>({
      GetSessionHistoryOutline: { session_id: sessionId },
    })
    void replayableRequest.catch(() => undefined)
    await waitForHostCondition(
      () => relay.hasPendingSessionHistoryOutlineResponse,
      "the initial replayable control request was not held",
    )

    firstRecovery = client.recoverAfterAuthentication(1)
    void firstRecovery.catch(() => undefined)
    await waitForHostCondition(
      () => bootstrapRefreshes === 1 && relay.openSocketCount() === 0,
      "the first authentication recovery did not retire the old lanes",
    )

    relay.releasePendingSessionHistoryOutlineResponse()
    relay.holdNextSessionHistoryOutlineResponse()
    relay.holdNextSessionSubscribeResponse(expiredBeforeDisconnectAttachmentId)
    resolveFirstAuthenticationRefresh(bootstrapWithRelayToken("authentication-generation-1-token"))
    await waitForHostCondition(
      () => relay.hasPendingSessionHistoryOutlineResponse
        && relay.hasPendingSessionSubscribeResponse,
      "the first recovery did not reach held control replay and event resubscribe",
    )

    // A duplicate marker for the active generation must join the first
    // recovery, while the newer marker must start an independent recovery.
    sameGenerationRecovery = client.recoverAfterAuthentication(1)
    void sameGenerationRecovery.catch(() => undefined)
    await flushMicrotasks(8)
    assert.equal(
      bootstrapRefreshes,
      1,
      "a duplicate marker for the active generation must not start another refresh",
    )
    secondRecovery = client.recoverAfterAuthentication(2)
    void secondRecovery.catch(() => undefined)
    await waitForHostCondition(
      () => bootstrapRefreshes === 2,
      "the newer authentication marker did not start a fresh bootstrap refresh",
    )
    await waitForHostCondition(
      () => relay.openSocketCount() === 0,
      "the newer authentication marker did not retire the held old-generation lanes",
    )

    // Late responses from the abandoned generation must not settle the
    // replay or replacement subscription. Hold the corresponding operations
    // again so the second recovery proves both paths are live.
    relay.releasePendingSessionHistoryOutlineResponse()
    relay.releasePendingSessionSubscribeResponse()
    relay.holdNextSessionHistoryOutlineResponse()
    relay.holdNextSessionSubscribeResponse(expiredBeforeDisconnectAttachmentId)
    resolveSecondAuthenticationRefresh(bootstrapWithRelayToken("authentication-generation-2-token"))
    await waitForHostCondition(
      () => relay.hasPendingSessionHistoryOutlineResponse
        && relay.hasPendingSessionSubscribeResponse,
      "the second recovery did not reach held control replay and event resubscribe",
    )

    assert.deepEqual(
      relay.handshakeTokens.slice(-2),
      ["authentication-generation-2-token", "authentication-generation-2-token"],
      "both replacement lanes must use the newest authentication bootstrap",
    )
    assert.equal(
      relay.requestRecords.filter((record) => record.kind === "GetSessionHistoryOutline").length,
      3,
      "the pending control request must be sent initially and replayed by both generations",
    )
    assert.equal(
      relay.successfulSessionSubscriptions.filter((attempt) => (
        attempt.attachmentId === expiredBeforeDisconnectAttachmentId
      )).length,
      3,
      "the event subscription must be attempted initially and rebound by both generations",
    )

    relay.releasePendingSessionHistoryOutlineResponse()
    relay.releasePendingSessionSubscribeResponse()
    await secondRecovery
    await assert.rejects(
      firstRecovery,
      /stale browser authentication generation/,
      "the superseded recovery must not settle as the newest generation",
    )
    await assert.rejects(
      sameGenerationRecovery,
      /stale browser authentication generation/,
      "a same-generation caller must observe its superseded recovery",
    )
    const replayedResponse = await replayableRequest
    assert.ok(replayedResponse.SessionHistoryOutline)
    assert.equal(bootstrapRefreshes, 2)
    assert.equal(
      events.some((event) => event.event === "transport_resumed"),
      true,
      "the newest generation must publish the recovered event binding",
    )
    assert.equal(
      events.some((event) => event.event === "transport_reconnect_completed"),
      true,
      "the newest generation must settle the event reconnect boundary",
    )
  } finally {
    dispose()
    await client.close().catch(() => undefined)
    FakeWebSocket.network = null
    if (previousWebSocket === undefined) {
      delete (globalThis as unknown as { WebSocket?: unknown }).WebSocket
    } else {
      ;(globalThis as unknown as { WebSocket: typeof WebSocket }).WebSocket = previousWebSocket
    }
    if (previousWindow === undefined) {
      delete (globalThis as unknown as { window?: unknown }).window
    } else {
      ;(globalThis as unknown as { window: unknown }).window = previousWindow
    }
  }
})

test("authentication recovery retires every old-identity lane after denied refresh and rehandshakes control", async () => {
  const clock = new FakeClock()
  const relay = await FakeRelayNetwork.create()
  const previousWebSocket = globalThis.WebSocket
  const previousWindow = (globalThis as unknown as { window?: unknown }).window
  let allowBootstrapRefresh = false
  let bootstrapRefreshes = 0
  const client = new BrowserKernelClient(bootstrap(), {
    refreshBootstrap: async () => {
      bootstrapRefreshes += 1
      if (!allowBootstrapRefresh) {
        throw new Error("Cloud Access authorization denied")
      }
      return {
        ...bootstrap(),
        relayToken: `reauthenticated-relay-token-${bootstrapRefreshes}`,
      }
    },
  })

  ;(globalThis as unknown as { WebSocket: typeof WebSocket }).WebSocket = FakeWebSocket as unknown as typeof WebSocket
  ;(globalThis as unknown as { window: unknown }).window = {
    setTimeout: (callback: () => void, delayMs: number) => clock.setTimeout(callback, delayMs),
    clearTimeout: (timerId: number) => clock.clearTimeout(timerId),
    location: { hostname: "fake-relay.test" },
  }
  FakeWebSocket.network = relay

  const events: KernelEvent[] = []
  const dispose = client.onKernelEvent((event) => events.push(event))
  try {
    await client.connect()
    await client.send({ GetSessionState: { session_id: sessionId } })
    await client.subscribeToKernelEvents(sessionId, expiredBeforeDisconnectAttachmentId)
    await client.subscribeToRoomList()
    await flushMicrotasks(12)

    const initialControlConnects = relay.clientConnectCount("control")
    assert.equal(initialControlConnects, 1)
    assert.equal(relay.openSocketCount(), 3, "control, terminal, and inventory lanes must all be open")

    // Keep one idempotent request pending so auth recovery must preserve it for
    // replay on the new control handshake.
    relay.holdNextSessionHistoryOutlineResponse()
    const replayableRequest = client.send<Record<string, unknown>>({
      GetSessionHistoryOutline: { session_id: sessionId },
    })
    void replayableRequest.catch(() => undefined)
    await waitForHostCondition(
      () => relay.hasPendingSessionHistoryOutlineResponse,
      "the replayable control request was not held",
    )

    // A mutation cannot be safely replayed across an identity change. Its
    // pending response must be rejected while the idempotent request survives.
    relay.holdNextControlResponse("SubmitPrompt")
    const nonReplayableRequest = client.send({
      SubmitPrompt: {
        session_id: sessionId,
        attachment_id: expiredBeforeDisconnectAttachmentId,
        target_agent_id: agentId,
        prompt: "must not replay",
        attachments: [],
      },
    })
    const nonReplayableOutcome = nonReplayableRequest.then(
      () => null,
      (error: unknown) => error instanceof Error ? error : new Error(String(error)),
    )
    await waitForHostCondition(
      () => relay.hasPendingControlResponse,
      "the non-replayable control request was not held",
    )

    await assert.rejects(
      client.recoverAfterAuthentication(),
      /Cloud Access authorization denied/,
    )
    const nonReplayableError = await nonReplayableOutcome
    assert.ok(nonReplayableError instanceof Error)
    assert.match(nonReplayableError.message, /browser authentication recovered/)
    assert.equal(bootstrapRefreshes, 2, "denied recovery must exhaust its immediate refresh attempts")
    assert.equal(relay.openSocketCount(), 0, "denied refresh must retire every old-identity socket")
    assert.equal(relay.openSocketCount("control"), 0)
    assert.equal(relay.openSocketCount("event"), 0)
    assert.equal(relay.openSocketCount("inventory_event"), 0)
    assert.equal(
      relay.clientConnectCount("control"),
      initialControlConnects,
      "denied refresh must not reopen the old control identity",
    )
    await assert.rejects(
      client.send({ GetSessionState: { session_id: sessionId } }),
      /browser authentication recovery is pending/,
      "a control request must not bypass a denied authentication refresh",
    )
    assert.equal(
      relay.clientConnectCount("control"),
      initialControlConnects,
      "blocked control requests must not create an old-identity handshake",
    )
    await assert.rejects(
      relay.sendHeartbeatForAttachment(expiredBeforeDisconnectAttachmentId),
      /no active session subscription/,
      "the denied recovery must not leave the old-account terminal stream live",
    )
    assert.equal(
      events.filter((event) => event.event === "transport_closed").length,
      2,
      "each subscribed event lane must publish its closed boundary even when refresh is denied",
    )

    relay.releasePendingControlResponse()
    allowBootstrapRefresh = true
    await client.recoverAfterAuthentication()
    const replayedResponse = await replayableRequest
    assert.ok(replayedResponse.SessionHistoryOutline)
    assert.equal(
      relay.clientConnectCount("control"),
      initialControlConnects + 1,
      "the pending control request must replay through a fresh client_connect",
    )
    assert.equal(relay.openSocketCount("control"), 1)
    assert.equal(relay.openSocketCount("event"), 1)
    assert.equal(relay.openSocketCount("inventory_event"), 1)
    assert.equal(bootstrapRefreshes, 3)
    assert.equal(
      events.some((event) => event.event === "transport_resumed"),
      true,
      "normal same-identity subscription recovery must still publish resumed state",
    )
    relay.releasePendingSessionHistoryOutlineResponse()
  } finally {
    dispose()
    await client.close().catch(() => undefined)
    FakeWebSocket.network = null
    if (previousWebSocket === undefined) {
      delete (globalThis as unknown as { WebSocket?: unknown }).WebSocket
    } else {
      ;(globalThis as unknown as { WebSocket: typeof WebSocket }).WebSocket = previousWebSocket
    }
    if (previousWindow === undefined) {
      delete (globalThis as unknown as { window?: unknown }).window
    } else {
      ;(globalThis as unknown as { window: unknown }).window = previousWindow
    }
  }
})

test("authentication recovery fences a pending subscribe before restoring its replacement binding", async () => {
  const clock = new FakeClock()
  const relay = await FakeRelayNetwork.create()
  const previousWebSocket = globalThis.WebSocket
  const previousWindow = (globalThis as unknown as { window?: unknown }).window
  let bootstrapRefreshes = 0
  const client = new BrowserKernelClient(bootstrap(), {
    refreshBootstrap: async () => {
      bootstrapRefreshes += 1
      return {
        ...bootstrap(),
        relayToken: `reauthenticated-relay-token-${bootstrapRefreshes}`,
      }
    },
  })

  ;(globalThis as unknown as { WebSocket: typeof WebSocket }).WebSocket = FakeWebSocket as unknown as typeof WebSocket
  ;(globalThis as unknown as { window: unknown }).window = {
    setTimeout: (callback: () => void, delayMs: number) => clock.setTimeout(callback, delayMs),
    clearTimeout: (timerId: number) => clock.clearTimeout(timerId),
    location: { hostname: "fake-relay.test" },
  }
  FakeWebSocket.network = relay

  const dispose = client.onKernelEvent(() => undefined)
  try {
    relay.holdNextSessionSubscribeResponse(expiredBeforeDisconnectAttachmentId)
    const initialSubscribe = client.subscribeToKernelEvents(
      sessionId,
      expiredBeforeDisconnectAttachmentId,
    )
    const initialOutcome = initialSubscribe.then(
      () => null,
      (error: unknown) => error instanceof Error ? error : new Error(String(error)),
    )
    await waitForHostCondition(
      () => relay.hasPendingSessionSubscribeResponse,
      "the initial subscribe acknowledgement was not held",
    )

    await client.recoverAfterAuthentication()
    const initialError = await initialOutcome
    assert.ok(initialError instanceof Error)
    assert.match(initialError.message, /browser authentication recovered/)

    const directory = (client as unknown as {
      subscriptionController: {
        directory: {
          get(key: string): { readonly relayKeypair: unknown } | null
        }
      }
    }).subscriptionController.directory
    const key = `session:${sessionId}:${expiredBeforeDisconnectAttachmentId}`
    const recoveredSubscription = directory.get(key)
    assert.ok(recoveredSubscription)
    assert.ok(recoveredSubscription.relayKeypair)
    assert.equal(
      relay.successfulSessionSubscriptions.filter((attempt) => (
        attempt.attachmentId === expiredBeforeDisconnectAttachmentId
      )).length,
      2,
      "recovery must issue a replacement subscribe after the held initial attempt",
    )

    // A late response from the abandoned socket is harmless and cannot clear
    // the keypair installed by the recovery generation.
    relay.releasePendingSessionSubscribeResponse()
    await flushMicrotasks(12)
    assert.equal(directory.get(key), recoveredSubscription)
    assert.ok(directory.get(key)?.relayKeypair)
    assert.equal(bootstrapRefreshes, 1)
  } finally {
    dispose()
    await client.close().catch(() => undefined)
    FakeWebSocket.network = null
    if (previousWebSocket === undefined) {
      delete (globalThis as unknown as { WebSocket?: unknown }).WebSocket
    } else {
      ;(globalThis as unknown as { WebSocket: typeof WebSocket }).WebSocket = previousWebSocket
    }
    if (previousWindow === undefined) {
      delete (globalThis as unknown as { window?: unknown }).window
    } else {
      ;(globalThis as unknown as { window: unknown }).window = previousWindow
    }
  }
})

test("authentication recovery fences a pending inventory subscribe before restoring its replacement binding", async () => {
  const clock = new FakeClock()
  const relay = await FakeRelayNetwork.create()
  const previousWebSocket = globalThis.WebSocket
  const previousWindow = (globalThis as unknown as { window?: unknown }).window
  let bootstrapRefreshes = 0
  const client = new BrowserKernelClient(bootstrap(), {
    refreshBootstrap: async () => {
      bootstrapRefreshes += 1
      return {
        ...bootstrap(),
        relayToken: `reauthenticated-relay-token-${bootstrapRefreshes}`,
      }
    },
  })

  ;(globalThis as unknown as { WebSocket: typeof WebSocket }).WebSocket = FakeWebSocket as unknown as typeof WebSocket
  ;(globalThis as unknown as { window: unknown }).window = {
    setTimeout: (callback: () => void, delayMs: number) => clock.setTimeout(callback, delayMs),
    clearTimeout: (timerId: number) => clock.clearTimeout(timerId),
    location: { hostname: "fake-relay.test" },
  }
  FakeWebSocket.network = relay

  const dispose = client.onKernelEvent(() => undefined)
  try {
    relay.holdNextInventorySubscribeResponse()
    const initialSubscribe = client.subscribeToRoomList()
    const initialOutcome = initialSubscribe.then(
      () => null,
      (error: unknown) => error instanceof Error ? error : new Error(String(error)),
    )
    await waitForHostCondition(
      () => relay.hasPendingInventorySubscribeResponse,
      "the initial inventory subscribe acknowledgement was not held",
    )

    await client.recoverAfterAuthentication()
    const initialError = await initialOutcome
    assert.ok(initialError instanceof Error)
    assert.match(initialError.message, /browser authentication recovered/)

    const directory = (client as unknown as {
      subscriptionController: {
        directory: {
          get(key: string): { readonly relayKeypair: unknown } | null
        }
      }
    }).subscriptionController.directory
    const recoveredSubscription = directory.get("room_list")
    assert.ok(recoveredSubscription)
    assert.ok(recoveredSubscription.relayKeypair)
    assert.equal(
      relay.successfulInventorySubscriptions.length,
      2,
      "recovery must issue a replacement inventory subscribe after the held initial attempt",
    )

    // A late response from the abandoned inventory socket must not remove the
    // recovered directory entry.
    relay.releasePendingInventorySubscribeResponse()
    await flushMicrotasks(12)
    assert.equal(directory.get("room_list"), recoveredSubscription)
    assert.ok(directory.get("room_list")?.relayKeypair)
    assert.equal(bootstrapRefreshes, 1)
  } finally {
    dispose()
    await client.close().catch(() => undefined)
    FakeWebSocket.network = null
    if (previousWebSocket === undefined) {
      delete (globalThis as unknown as { WebSocket?: unknown }).WebSocket
    } else {
      ;(globalThis as unknown as { WebSocket: typeof WebSocket }).WebSocket = previousWebSocket
    }
    if (previousWindow === undefined) {
      delete (globalThis as unknown as { window?: unknown }).window
    } else {
      ;(globalThis as unknown as { window: unknown }).window = previousWindow
    }
  }
})

test("authentication recovery retries a transient bootstrap refresh and replays the missed event", async () => {
  const clock = new FakeClock()
  const relay = await FakeRelayNetwork.create()
  const previousWebSocket = globalThis.WebSocket
  const previousWindow = (globalThis as unknown as { window?: unknown }).window
  let bootstrapRefreshes = 0
  const clientA = new BrowserKernelClient(bootstrap(), {
    refreshBootstrap: async () => {
      bootstrapRefreshes += 1
      if (bootstrapRefreshes === 1) {
        throw new Error("temporary Cloud Access refresh failure")
      }
      return {
        ...bootstrap(),
        relayToken: `reauthenticated-relay-token-${bootstrapRefreshes}`,
      }
    },
  })
  const clientB = new BrowserKernelClient(bootstrap())

  ;(globalThis as unknown as { WebSocket: typeof WebSocket }).WebSocket = FakeWebSocket as unknown as typeof WebSocket
  ;(globalThis as unknown as { window: unknown }).window = {
    setTimeout: (callback: () => void, delayMs: number) => clock.setTimeout(callback, delayMs),
    clearTimeout: (timerId: number) => clock.clearTimeout(timerId),
    location: { hostname: "fake-relay.test" },
  }
  FakeWebSocket.network = relay

  const clientAEvents: KernelEvent[] = []
  const clientBEvents: KernelEvent[] = []
  const disposeA = clientA.onKernelEvent((event) => clientAEvents.push(event))
  const disposeB = clientB.onKernelEvent((event) => clientBEvents.push(event))

  try {
    await clientA.subscribeToKernelEvents(sessionId, expiredBeforeDisconnectAttachmentId)
    await clientB.subscribeToKernelEvents(sessionId, siblingAttachmentId)
    await flushMicrotasks(12)
    await waitForHostCondition(
      () => clientBEvents.some((event) => event.event === "heartbeat"),
      "the fresh pane did not settle its initial heartbeat",
    )

    await relay.publishSessionEventAndRetainFor(
      siblingAttachmentId,
      expiredBeforeDisconnectAttachmentId,
      { event: "assistant_message_completed", session_id: sessionId, agent_id: agentId },
    )
    await waitForHostCondition(
      () => clientBEvents.some((event) => event.event === "assistant_message_completed"),
      "the fresh pane did not receive the retained completion",
    )
    assert.equal(
      clientAEvents.some((event) => event.event === "assistant_message_completed"),
      false,
    )
    assert.equal(
      clientBEvents.some((event) => event.event === "assistant_message_completed"),
      true,
    )

    await clientA.recoverAfterAuthentication()
    await waitForHostCondition(
      () => clientAEvents.some((event) => event.event === "assistant_message_completed"),
      "the recovered client did not replay the retained event",
    )

    assert.equal(bootstrapRefreshes, 2, "recovery must retry the failed bootstrap refresh")
    assert.equal(
      clientAEvents.some((event) => event.event === "transport_reconnect_completed"),
      true,
    )
  } finally {
    disposeA()
    disposeB()
    await clientA.close().catch(() => undefined)
    await clientB.close().catch(() => undefined)
    FakeWebSocket.network = null
    if (previousWebSocket === undefined) {
      delete (globalThis as unknown as { WebSocket?: unknown }).WebSocket
    } else {
      ;(globalThis as unknown as { WebSocket: typeof WebSocket }).WebSocket = previousWebSocket
    }
    if (previousWindow === undefined) {
      delete (globalThis as unknown as { window?: unknown }).window
    } else {
      ;(globalThis as unknown as { window: unknown }).window = previousWindow
    }
  }
})

test("authentication recovery schedules a bounded retry after immediate bootstrap failures", async () => {
  const clock = new FakeClock()
  const relay = await FakeRelayNetwork.create()
  const previousWebSocket = globalThis.WebSocket
  const previousWindow = (globalThis as unknown as { window?: unknown }).window
  let bootstrapRefreshes = 0
  const clientA = new BrowserKernelClient(bootstrap(), {
    refreshBootstrap: async () => {
      bootstrapRefreshes += 1
      if (bootstrapRefreshes <= 4) {
        throw new Error(`temporary Cloud Access refresh failure ${bootstrapRefreshes}`)
      }
      return {
        ...bootstrap(),
        relayToken: `reauthenticated-relay-token-${bootstrapRefreshes}`,
      }
    },
  })
  const clientB = new BrowserKernelClient(bootstrap())

  ;(globalThis as unknown as { WebSocket: typeof WebSocket }).WebSocket = FakeWebSocket as unknown as typeof WebSocket
  ;(globalThis as unknown as { window: unknown }).window = {
    setTimeout: (callback: () => void, delayMs: number) => clock.setTimeout(callback, delayMs),
    clearTimeout: (timerId: number) => clock.clearTimeout(timerId),
    location: { hostname: "fake-relay.test" },
  }
  FakeWebSocket.network = relay

  const clientAEvents: KernelEvent[] = []
  const clientBEvents: KernelEvent[] = []
  const disposeA = clientA.onKernelEvent((event) => clientAEvents.push(event))
  const disposeB = clientB.onKernelEvent((event) => clientBEvents.push(event))

  try {
    await clientA.subscribeToKernelEvents(sessionId, expiredBeforeDisconnectAttachmentId)
    await clientB.subscribeToKernelEvents(sessionId, siblingAttachmentId)
    await flushMicrotasks(12)
    await waitForHostCondition(
      () => clientBEvents.some((event) => event.event === "heartbeat"),
      "the fresh pane did not settle its initial heartbeat",
    )
    await relay.publishSessionEventAndRetainFor(
      siblingAttachmentId,
      expiredBeforeDisconnectAttachmentId,
      { event: "assistant_message_completed", session_id: sessionId, agent_id: agentId },
    )
    await waitForHostCondition(
      () => clientBEvents.some((event) => event.event === "assistant_message_completed"),
      "the fresh pane did not receive the retained completion",
    )

    assert.equal(
      clientAEvents.some((event) => event.event === "assistant_message_completed"),
      false,
      "the stale pane must still miss the retained completion before recovery",
    )
    await assert.rejects(
      clientA.recoverAfterAuthentication(),
      /temporary Cloud Access refresh failure 2/,
    )
    assert.equal(bootstrapRefreshes, 2, "recovery must exhaust immediate refresh attempts first")
    assert.equal(
      clientAEvents.some((event) => event.event === "transport_closed"),
      true,
      "immediate refresh failure must retire the old-identity socket before scheduling recovery",
    )

    assert.equal(clock.runNext(), true, "a delayed recovery retry must be scheduled")
    await driveUntil(clock, () => (
      bootstrapRefreshes === 5
        && clientAEvents.some((event) => event.event === "assistant_message_completed")
        && clientAEvents.some((event) => event.event === "transport_reconnect_completed")
    ))

    assert.equal(bootstrapRefreshes, 5, "a later scheduled retry must recover after repeated failures")
    assert.equal(
      clientAEvents.some((event) => event.event === "assistant_message_completed"),
      true,
      "the scheduled recovery must replay the retained authoritative event",
    )
  } finally {
    disposeA()
    disposeB()
    await clientA.close().catch(() => undefined)
    await clientB.close().catch(() => undefined)
    FakeWebSocket.network = null
    if (previousWebSocket === undefined) {
      delete (globalThis as unknown as { WebSocket?: unknown }).WebSocket
    } else {
      ;(globalThis as unknown as { WebSocket: typeof WebSocket }).WebSocket = previousWebSocket
    }
    if (previousWindow === undefined) {
      delete (globalThis as unknown as { window?: unknown }).window
    } else {
      ;(globalThis as unknown as { window: unknown }).window = previousWindow
    }
  }
})

test("an adopted initial-peer client reconnects its control lane after authentication recovery", async () => {
  const clock = new FakeClock()
  const relay = await FakeRelayNetwork.create()
  const previousWebSocket = globalThis.WebSocket
  const previousWindow = (globalThis as unknown as { window?: unknown }).window
  let remembered: string | null = null
  const client = new BrowserKernelClient({ ...bootstrap(), target: { ...bootstrap().target, localDaemonProtocolVersion: 534 } }, {
    refreshBootstrap: async () => bootstrapWithRelayToken("post-authentication-relay-token"),
    initialPeer: { read: async () => null, remember: key => { remembered = key } },
  })
  ;(globalThis as unknown as { WebSocket: typeof WebSocket }).WebSocket = FakeWebSocket as unknown as typeof WebSocket
  ;(globalThis as unknown as { window: unknown }).window = {
    setTimeout: (callback: () => void, delayMs: number) => clock.setTimeout(callback, delayMs),
    clearTimeout: (timerId: number) => clock.clearTimeout(timerId),
    location: { hostname: "fake-relay.test" },
  }
  FakeWebSocket.network = relay
  try {
    // The one-time initial attach adopts the client's first control handshake.
    await client.send({ AttachSessionView: { session_id: sessionId, client_id: "initial-peer", capability_level: "FullTerminal" } })
    assert.ok(remembered, "the admitted key is remembered for the next visit")
    await client.recoverAfterAuthentication()
    // Every later control handshake must succeed: the one-time fence is retired.
    await client.send({ GetSessionState: { session_id: sessionId } })
    assert.deepEqual(relay.handshakeTokens, ["test-relay-token", "post-authentication-relay-token"])
  } finally {
    await client.close().catch(() => undefined)
    FakeWebSocket.network = null
    if (previousWebSocket === undefined) delete (globalThis as unknown as { WebSocket?: unknown }).WebSocket
    else (globalThis as unknown as { WebSocket: typeof WebSocket }).WebSocket = previousWebSocket
    if (previousWindow === undefined) delete (globalThis as unknown as { window?: unknown }).window
    else (globalThis as unknown as { window: unknown }).window = previousWindow
  }
})

function bootstrap(): BrowserKernelBootstrap {
  return {
    relayUrl: "wss://fake-relay.test/socket",
    relayToken: "test-relay-token",
    relayTokenExpiresAt: "2999-01-01T00:00:00.000Z",
    target: {
      kernelRef: "kernel-two-client",
      daemonId: "daemon-two-client",
      name: "two-client",
      status: "online",
      // This fake kernel decodes command envelopes, not legacy raw requests.
      localDaemonProtocolVersion: relayCommandEnvelopeMinimumProtocolVersion,
    },
  }
}

function bootstrapWithRelayToken(
  relayToken: string,
  relayTokenExpiresAt = "2999-01-01T00:00:00.000Z",
): BrowserKernelBootstrap {
  return {
    ...bootstrap(),
    relayToken,
    relayTokenExpiresAt,
  }
}

function expiredBootstrap(relayToken: string): BrowserKernelBootstrap {
  return bootstrapWithRelayToken(relayToken, "1970-01-01T00:00:00.000Z")
}

function canonicalHistoryOutline(): Record<string, unknown> {
  return {
    agents: [{
      agent_id: agentId,
      next_cursor: null,
      turns: [{
        turn_id: "turn-canonical-completed",
        prompt_id: "prompt-canonical-completed",
        prompt_origin: "chariox",
        started_at_ms: 1_000,
        completed_at_ms: 3_000,
        lifecycle: "completed",
        user_prompt: historyEntry(1, "user_prompt", "the completed task"),
        entries: [historyEntry(2, "provider_output", "canonical completion")],
        summary: historyEntry(3, "provider_output", "canonical completion"),
        blobs: [],
      }],
    }],
  }
}

function historyEntry(index: number, kind: string, text: string): Record<string, unknown> {
  return {
    entry_index: index,
    entry: {
      kind,
      text,
      agent_id: agentId,
      timestamp_ms: index * 1_000,
    },
  }
}

function sessionStateResponse(
  status: "idle" | "working" = "idle",
  revision = 9,
): Record<string, unknown> {
  const agentActivity = status === "working"
    ? {
      status,
      busy: true,
      active_prompt_count: 1,
      queued_prompt_count: 0,
      active_turn: {
        prompt_id: `prompt-restart-${revision}`,
        provider_run_id: `run-restart-${status}`,
        status: "running",
        started_at_ms: revision * 1_000,
      },
    }
    : {
      status,
      busy: false,
      active_prompt_count: 0,
      queued_prompt_count: 0,
    }
  const reply = recordedSessionStateReply()
  reply.SessionState.session = {
    ...(reply.SessionState.session as Record<string, unknown>),
    id: sessionId,
    alias: "two-client regression",
  }
  reply.SessionState.agent_activity = { [agentId]: agentActivity }
  reply.SessionState.agent_activity_revision = revision
  return reply
}

class FakeClock {
  nowMs = 1_000
  private nextId = 1
  private readonly tasks = new Map<number, { readonly dueAtMs: number; readonly callback: () => void }>()

  setTimeout(callback: () => void, delayMs: number): number {
    const id = this.nextId++
    this.tasks.set(id, { dueAtMs: this.nowMs + Math.max(0, delayMs), callback })
    return id
  }

  clearTimeout(timerId: number): void {
    this.tasks.delete(timerId)
  }

  runNext(maxDelayMs = 5_000): boolean {
    const next = [...this.tasks.entries()]
      .sort((left, right) => left[1].dueAtMs - right[1].dueAtMs || left[0] - right[0])
      .at(0)
    if (!next) {
      return false
    }
    if (next[1].dueAtMs - this.nowMs > maxDelayMs) {
      return false
    }
    this.tasks.delete(next[0])
    this.nowMs = Math.max(this.nowMs, next[1].dueAtMs)
    next[1].callback()
    return true
  }
}

async function driveUntil(clock: FakeClock, predicate: () => boolean): Promise<void> {
  for (let attempt = 0; attempt < 120; attempt += 1) {
    await flushMicrotasks()
    if (predicate()) {
      return
    }
    if (!clock.runNext()) {
      await flushMicrotasks(4)
      if (predicate()) {
        return
      }
    }
  }
  throw new Error("two-client recovery did not settle")
}

async function flushMicrotasks(count = 6): Promise<void> {
  for (let index = 0; index < count; index += 1) {
    await Promise.resolve()
  }
  // WebCrypto resolves through a real host task. Keep application timers on
  // the deterministic clock above, but yield the host loop before advancing
  // another reconnect/watchdog timer.
  await new Promise<void>((resolve) => globalThis.setTimeout(resolve, 0))
}

async function waitForHostCondition(predicate: () => boolean, message: string): Promise<void> {
  const deadlineMs = Date.now() + 2_000
  do {
    await flushMicrotasks()
    if (predicate()) {
      return
    }
  } while (Date.now() < deadlineMs)
  throw new Error(message)
}

type SubscriptionAttempt = {
  readonly attachmentId: string
  readonly scope: string
  readonly subscriptionId: string
}

type RequestRecord = {
  readonly kind: string
  readonly request: Record<string, unknown>
}

class FakeRelayNetwork {
  private readonly eventDeliveries = new Map<FakeWebSocket, Promise<void>>()
  readonly subscriptionAttempts: SubscriptionAttempt[] = []
  readonly sessionSubscribeResumeCursors: Array<{
    readonly attachmentId: string
    readonly resumeFromEventId: number | null
  }> = []
  readonly successfulSessionSubscriptions: SubscriptionAttempt[] = []
  readonly successfulInventorySubscriptions: SubscriptionAttempt[] = []
  readonly droppedSessionSubscribeResponses: SubscriptionAttempt[] = []
  readonly requestKinds: string[] = []
  readonly requestRecords: RequestRecord[] = []
  readonly receivedFrameKinds: string[] = []
  readonly handshakeTokens: string[] = []
  readonly disconnectedLanes: string[] = []
  readonly daemonKeypair: RelayKeypair
  private readonly sockets = new Set<FakeWebSocket>()
  private readonly activeSubscriptions = new Map<string, { readonly socket: FakeWebSocket; readonly publicKey: string; readonly scope: string; readonly attachmentId: string }>()
  private readonly retainedSessionEvents = new Map<string, Array<{
    readonly eventId: number
    readonly event: KernelEvent
  }>>()
  private readonly expiredAttachments = new Set<string>()
  private readonly droppedSessionSubscribeResponseAttachments = new Set<string>()
  // Attachments the kernel rejects a session subscribe for once the event lane
  // has dropped. A finite `remaining` count models an attachment the kernel
  // transiently reports as not-in-session for a bounded number of resubscribes
  // and then readmits; `Infinity` models a persistent rejection. The rejection
  // is keyed on the attachment id alone, never on the subscriber's client
  // identity, so recovery is not assumed to hinge on minting a fresh identity.
  private readonly rejectedSessionSubscribeAttachments = new Map<string, { remaining: number; readonly code: string }>()
  private readonly rejectedDetachAttachments = new Map<string, string>()
  private hasDisconnectedEventLane = false
  private holdNextSessionHistoryOutline = false
  private holdNextSessionSubscribeAttachmentId: string | null = null
  private holdNextInventorySubscribe = false
  private authoritativeAgentStatus: "idle" | "working" = "idle"
  private authoritativeActivityRevision = 9
  private pendingSessionHistoryOutlineResponse: {
    readonly socket: FakeWebSocket
    readonly requestId: string
    readonly publicKey: string
    readonly response: Record<string, unknown>
  } | null = null
  private pendingSessionSubscribeResponse: {
    readonly socket: FakeWebSocket
    readonly requestId: string
    readonly publicKey: string
  } | null = null
  private pendingInventorySubscribeResponse: {
    readonly socket: FakeWebSocket
    readonly requestId: string
    readonly publicKey: string
  } | null = null
  private holdNextControlRequestKind: string | null = null
  private clientConnectFailuresRemaining = 0
  private pendingControlResponse: {
    readonly socket: FakeWebSocket
    readonly requestId: string
    readonly publicKey: string
    readonly response: Record<string, unknown>
  } | null = null
  private readonly handshakeSockets = new Set<FakeWebSocket>()
  private nextEventId = 1
  private constructor(daemonKeypair: RelayKeypair) {
    this.daemonKeypair = daemonKeypair
  }

  static async create(): Promise<FakeRelayNetwork> {
    return new FakeRelayNetwork(await createRelayKeypair())
  }

  get createdSocketCount(): number {
    return this.sockets.size
  }

  openSocketCount(lane?: string): number {
    return [...this.sockets].filter((socket) => (
      socket.readyState === FakeWebSocket.OPEN
        && (!lane || socket.lane === lane)
    )).length
  }

  clientConnectCount(lane?: string): number {
    return [...this.handshakeSockets].filter((socket) => !lane || socket.lane === lane).length
  }

  register(socket: FakeWebSocket): void {
    this.sockets.add(socket)
  }

  expireAttachment(attachmentId: string): void {
    this.expiredAttachments.add(attachmentId)
  }

  dropNextSessionSubscribeResponse(attachmentId: string): void {
    this.droppedSessionSubscribeResponseAttachments.add(attachmentId)
  }

  holdNextSessionSubscribeResponse(attachmentId: string): void {
    if (this.holdNextSessionSubscribeAttachmentId || this.pendingSessionSubscribeResponse) {
      throw new Error("subscribe response is already held")
    }
    this.holdNextSessionSubscribeAttachmentId = attachmentId
  }

  get hasPendingSessionSubscribeResponse(): boolean {
    return this.pendingSessionSubscribeResponse !== null
  }

  releasePendingSessionSubscribeResponse(): void {
    const pending = this.pendingSessionSubscribeResponse
    if (!pending) {
      throw new Error("no subscribe response is pending")
    }
    this.pendingSessionSubscribeResponse = null
    void this.sendEncryptedResponse(
      pending.socket,
      pending.requestId,
      pending.publicKey,
      {},
    )
  }

  holdNextInventorySubscribeResponse(): void {
    if (this.holdNextInventorySubscribe || this.pendingInventorySubscribeResponse) {
      throw new Error("inventory subscribe response is already held")
    }
    this.holdNextInventorySubscribe = true
  }

  get hasPendingInventorySubscribeResponse(): boolean {
    return this.pendingInventorySubscribeResponse !== null
  }

  releasePendingInventorySubscribeResponse(): void {
    const pending = this.pendingInventorySubscribeResponse
    if (!pending) {
      throw new Error("no inventory subscribe response is pending")
    }
    this.pendingInventorySubscribeResponse = null
    void this.sendEncryptedResponse(
      pending.socket,
      pending.requestId,
      pending.publicKey,
      {},
    )
  }

  /** Reject every post-disconnect session subscribe for the attachment. */
  rejectSessionSubscribe(attachmentId: string, code: string): void {
    this.rejectedSessionSubscribeAttachments.set(attachmentId, { remaining: Number.POSITIVE_INFINITY, code })
  }

  /**
   * Reject the next `count` post-disconnect session subscribes for the
   * attachment, then readmit it. Models a bounded, transient kernel rejection
   * that resolves on its own — independent of which client identity subscribes.
   */
  rejectSessionSubscribeTimes(attachmentId: string, count: number, code: string): void {
    this.rejectedSessionSubscribeAttachments.set(attachmentId, { remaining: count, code })
  }

  rejectDetach(attachmentId: string, code: string): void {
    this.rejectedDetachAttachments.set(attachmentId, code)
  }

  markKernelRestarted(status: "idle" | "working"): void {
    this.authoritativeAgentStatus = status
    this.authoritativeActivityRevision += 1
  }

  async publishSessionEvent(attachmentId: string, event: KernelEvent): Promise<void> {
    const entry = [...this.activeSubscriptions.entries()]
      .reverse()
      .find(([, subscription]) => (
        subscription.scope === "session"
          && subscription.attachmentId === attachmentId
          && subscription.socket.readyState === FakeWebSocket.OPEN
      ))
    assert.ok(entry, `no active session subscription for ${attachmentId}`)
    const [subscriptionId, subscription] = entry
    await this.sendEncryptedEvent(subscriptionId, subscription, this.nextEventId++, event)
  }

  get lastEventId(): number {
    return this.nextEventId - 1
  }

  async publishInventoryEvent(event: KernelEvent): Promise<void> {
    const entry = [...this.activeSubscriptions.entries()].reverse()
      .find(([, subscription]) => subscription.scope === "room_list" && subscription.socket.readyState === FakeWebSocket.OPEN)
    assert.ok(entry, "no active Room list inventory subscription")
    await this.sendEncryptedEvent(entry[0], entry[1], this.nextEventId++, event)
  }

  async publishSessionEventAndRetainFor(
    deliveryAttachmentId: string,
    replayAttachmentId: string,
    event: KernelEvent,
  ): Promise<void> {
    const eventId = this.nextEventId++
    const retained = this.retainedSessionEvents.get(replayAttachmentId) ?? []
    retained.push({ eventId, event })
    this.retainedSessionEvents.set(replayAttachmentId, retained)
    await this.publishSessionEventWithId(deliveryAttachmentId, eventId, event)
  }

  async sendHeartbeatForAttachment(attachmentId: string): Promise<void> {
    const entry = [...this.activeSubscriptions.entries()]
      .reverse()
      .find(([, subscription]) => (
        subscription.scope === "session"
          && subscription.attachmentId === attachmentId
          && subscription.socket.readyState === FakeWebSocket.OPEN
      ))
    assert.ok(entry, `no active session subscription for ${attachmentId}`)
    await this.sendHeartbeat(entry[0])
  }

  get hasPendingSessionHistoryOutlineResponse(): boolean {
    return this.pendingSessionHistoryOutlineResponse !== null
  }

  holdNextSessionHistoryOutlineResponse(): void {
    if (this.holdNextSessionHistoryOutline || this.pendingSessionHistoryOutlineResponse) {
      throw new Error("history outline response is already held")
    }
    this.holdNextSessionHistoryOutline = true
  }

  releasePendingSessionHistoryOutlineResponse(): void {
    const pending = this.pendingSessionHistoryOutlineResponse
    if (!pending) {
      throw new Error("no history outline response is pending")
    }
    this.pendingSessionHistoryOutlineResponse = null
    void this.sendEncryptedResponse(
      pending.socket,
      pending.requestId,
      pending.publicKey,
      pending.response,
    )
  }

  holdNextControlResponse(kind: string): void {
    if (this.holdNextControlRequestKind || this.pendingControlResponse) {
      throw new Error("control response is already held")
    }
    this.holdNextControlRequestKind = kind
  }

  failNextClientConnectHandshake(count = 1): void {
    this.clientConnectFailuresRemaining += count
  }

  get hasPendingControlResponse(): boolean {
    return this.pendingControlResponse !== null
  }

  releasePendingControlResponse(): void {
    const pending = this.pendingControlResponse
    if (!pending) {
      throw new Error("no control response is pending")
    }
    this.pendingControlResponse = null
    void this.sendEncryptedResponse(
      pending.socket,
      pending.requestId,
      pending.publicKey,
      pending.response,
    )
  }

  disconnect(lane: string): void {
    this.disconnectedLanes.push(lane)
    if (lane === "event") {
      this.hasDisconnectedEventLane = true
    }
    for (const socket of this.sockets) {
      if (socket.lane === lane && socket.readyState === FakeWebSocket.OPEN) {
        socket.forceClose(1006, "relay disconnect", false)
      }
    }
  }

  receive(socket: FakeWebSocket, frame: Record<string, unknown>): void {
    this.receivedFrameKinds.push(String(frame.kind))
    if (frame.kind === "client_connect") {
      this.handshakeSockets.add(socket)
      this.handshakeTokens.push(String(frame.auth_token))
      if (this.clientConnectFailuresRemaining > 0) {
        this.clientConnectFailuresRemaining -= 1
        socket.forceClose(1006, "pre-authentication connect failed", false)
        return
      }
      socket.emitMessage({
        kind: "client_connected",
        target: frame.target,
        daemon_public_key: this.daemonKeypair.publicKeyBase64,
      })
      return
    }
    if (frame.kind === "client_subscribe") {
      socket.lane = frame.subscription_scope === "room_list" ? "inventory_event" : "event"
      void this.handleSubscribe(socket, frame)
      return
    }
    if (frame.kind === "client_unsubscribe") {
      socket.lane = socket.lane ?? "event"
      void this.handleUnsubscribe(socket, frame)
      return
    }
    if (frame.kind === "client_request") {
      socket.lane = "control"
      void this.handleRequest(socket, frame)
    }
  }

  private async handleSubscribe(socket: FakeWebSocket, frame: Record<string, unknown>): Promise<void> {
    const subscriptionId = String(frame.subscription_id)
    const attachmentId = String(frame.attachment_id)
    const scope = frame.subscription_scope === "room_list" ? "room_list" : "session"
    const attempt = { attachmentId, scope, subscriptionId }
    this.subscriptionAttempts.push(attempt)
    if (scope === "session") {
      this.sessionSubscribeResumeCursors.push({
        attachmentId,
        resumeFromEventId: typeof frame.resume_from_event_id === "number"
          ? frame.resume_from_event_id
          : null,
      })
    }
    if (scope === "session" && this.droppedSessionSubscribeResponseAttachments.delete(attachmentId)) {
      this.droppedSessionSubscribeResponses.push(attempt)
      // Model a relay/network boundary loss: the request response never
      // reaches the browser, and the event socket closes before the client
      // can establish a live binding for this attempt.
      queueMicrotask(() => {
        if (socket.readyState === FakeWebSocket.OPEN) {
          socket.forceClose(1006, "relay dropped subscribe response", false)
        }
      })
      return
    }
    if (scope === "session" && this.expiredAttachments.has(attachmentId)) {
      socket.emitMessage({
        kind: "client_response",
        request_id: String(frame.request_id),
        encrypted_response: null,
        error: {
          code: "attachment_not_found",
          message: `attachment ${attachmentId} was not found`,
          retryable: false,
        },
      })
      return
    }
    const rejection = this.rejectedSessionSubscribeAttachments.get(attachmentId)
    if (scope === "session" && rejection && rejection.remaining > 0 && this.hasDisconnectedEventLane) {
      // The initial subscribe (before the outage) is honoured; only the resume
      // and any replacement subscribe issued after the event lane dropped are
      // rejected. A bounded rejection decrements toward readmission; a
      // persistent one (Infinity) never readmits. The decision never inspects
      // the subscriber's client identity.
      rejection.remaining -= 1
      socket.emitMessage({
        kind: "client_response",
        request_id: String(frame.request_id),
        encrypted_response: null,
        error: {
          code: rejection.code,
          message: `attachment ${attachmentId} is not in session`,
          retryable: false,
        },
      })
      return
    }
    const publicKey = String(frame.client_public_key)
    this.activeSubscriptions.set(subscriptionId, {
      socket,
      publicKey,
      scope,
      attachmentId,
    })
    if (scope === "session") {
      this.successfulSessionSubscriptions.push(attempt)
    } else if (scope === "room_list") {
      this.successfulInventorySubscriptions.push(attempt)
    }
    if (scope === "session" && this.holdNextSessionSubscribeAttachmentId === attachmentId) {
      this.holdNextSessionSubscribeAttachmentId = null
      this.pendingSessionSubscribeResponse = {
        socket,
        requestId: String(frame.request_id),
        publicKey,
      }
      return
    }
    if (scope === "room_list" && this.holdNextInventorySubscribe) {
      this.holdNextInventorySubscribe = false
      this.pendingInventorySubscribeResponse = {
        socket,
        requestId: String(frame.request_id),
        publicKey,
      }
      return
    }
    await this.sendEncryptedResponse(socket, String(frame.request_id), publicKey, {})
    await this.replayRetainedSessionEvents(
      subscriptionId,
      this.activeSubscriptions.get(subscriptionId),
      typeof frame.resume_from_event_id === "number" ? frame.resume_from_event_id : null,
    )
    await this.sendHeartbeat(subscriptionId)
  }

  private async handleUnsubscribe(socket: FakeWebSocket, frame: Record<string, unknown>): Promise<void> {
    const subscriptionId = String(frame.subscription_id)
    this.activeSubscriptions.delete(subscriptionId)
    await this.sendEncryptedResponse(
      socket,
      String(frame.request_id),
      String(frame.client_public_key),
      {},
    )
  }

  private async handleRequest(socket: FakeWebSocket, frame: Record<string, unknown>): Promise<void> {
    const encryptedRequest = frame.encrypted_request as EncryptedRelayPayload
    const decoded = JSON.parse(await decryptRelayPayload(this.daemonKeypair.privateKey, encryptedRequest)) as {
      readonly command_id?: string
      readonly request?: Record<string, unknown>
      readonly local_browser_connect?: unknown
      readonly local_browser_renew?: { readonly sequence: number }
    }
    if (decoded.local_browser_connect || decoded.local_browser_renew) {
      await this.sendEncryptedResponse(socket, String(frame.request_id), encryptedRequest.sender_public_key, decoded.local_browser_renew
        ? { LocalBrowserLeaseRenewed: { expires_at_ms: Date.now() + 30_000, next_sequence: decoded.local_browser_renew.sequence + 1 } }
        : { LocalBrowserConnectIssued: { answer: "v=0 answer", grant: `grant-${crypto.randomUUID()}`, kernel_id: "daemon-two-client", endpoint_epoch: "epoch-1", expires_at_ms: Date.now() + 30_000 } })
      return
    }
    const request = decoded.request ?? {}
    const kind = Object.keys(request)[0] ?? "unknown"
    this.requestKinds.push(kind)
    this.requestRecords.push({ kind, request })
    let response: Record<string, unknown> = {}
    if (kind === "AttachToSession") {
      // The kernel always mints the same in-session replacement attachment,
      // regardless of the subscriber's client identity. Whether recovery
      // survives is therefore a property of the client's resubscribe loop, not
      // of the identity it presents.
      response = {
        SessionAttached: {
          attachment: {
            id: recoveredAttachmentId,
            session_id: sessionId,
          },
        },
      }
    } else if (kind === "DetachFromSession") {
      const detachAttachmentId = String((request.DetachFromSession as Record<string, unknown> | undefined)?.attachment_id ?? "")
      const rejectDetachCode = this.rejectedDetachAttachments.get(detachAttachmentId)
      if (rejectDetachCode) {
        socket.emitMessage({
          kind: "client_response",
          request_id: String(frame.request_id),
          encrypted_response: null,
          error: {
            code: rejectDetachCode,
            message: `attachment ${detachAttachmentId} was not found`,
            retryable: false,
          },
        })
        return
      }
    } else if (kind === "GetSessionState") {
      response = sessionStateResponse(this.authoritativeAgentStatus, this.authoritativeActivityRevision)
    } else if (kind === "GetSessionHistoryOutline") {
      response = { SessionHistoryOutline: canonicalHistoryOutline() }
      if (this.holdNextSessionHistoryOutline) {
        this.holdNextSessionHistoryOutline = false
        this.pendingSessionHistoryOutlineResponse = {
          socket,
          requestId: String(frame.request_id),
          publicKey: encryptedRequest.sender_public_key,
          response,
        }
        return
      }
    }
    if (this.holdNextControlRequestKind === kind) {
      this.holdNextControlRequestKind = null
      this.pendingControlResponse = {
        socket,
        requestId: String(frame.request_id),
        publicKey: encryptedRequest.sender_public_key,
        response,
      }
      return
    }
    await this.sendEncryptedResponse(socket, String(frame.request_id), encryptedRequest.sender_public_key, response)
  }

  private async sendEncryptedResponse(
    socket: FakeWebSocket,
    requestId: string,
    publicKey: string,
    response: Record<string, unknown>,
  ): Promise<void> {
    // Kernel-signed like production, so local grant replies pass the key pin.
    const encrypted = await encryptRelayPayloadWithKeypair(publicKey, this.daemonKeypair, JSON.stringify(response))
    socket.emitMessage({
      kind: "client_response",
      request_id: requestId,
      encrypted_response: encrypted,
      error: null,
    })
  }

  private async publishSessionEventWithId(
    attachmentId: string,
    eventId: number,
    event: KernelEvent,
  ): Promise<void> {
    const entry = [...this.activeSubscriptions.entries()]
      .reverse()
      .find(([, subscription]) => (
        subscription.scope === "session"
          && subscription.attachmentId === attachmentId
          && subscription.socket.readyState === FakeWebSocket.OPEN
      ))
    assert.ok(entry, `no active session subscription for ${attachmentId}`)
    await this.sendEncryptedEvent(entry[0], entry[1], eventId, event)
  }

  private async replayRetainedSessionEvents(
    subscriptionId: string,
    subscription: { readonly socket: FakeWebSocket; readonly publicKey: string; readonly scope: string; readonly attachmentId: string } | undefined,
    resumeFromEventId: number | null,
  ): Promise<void> {
    if (!subscription || subscription.scope !== "session") {
      return
    }
    for (const retained of this.retainedSessionEvents.get(subscription.attachmentId) ?? []) {
      if (retained.eventId <= (resumeFromEventId ?? 0)) {
        continue
      }
      await this.sendEncryptedEvent(subscriptionId, subscription, retained.eventId, retained.event)
    }
  }

  private async sendEncryptedEvent(
    subscriptionId: string,
    subscription: { readonly socket: FakeWebSocket; readonly publicKey: string },
    eventId: number,
    event: KernelEvent,
  ): Promise<void> {
    // Crypto completion must not reorder the fixture's monotonically assigned
    // event IDs (production replay protection drops older IDs), and a later
    // heartbeat must not overtake an already admitted completion event.
    const previous = this.eventDeliveries.get(subscription.socket) ?? Promise.resolve()
    const delivery = previous.catch(() => {}).then(async () => {
      const encrypted = await encryptRelayPayloadWithKeypair(subscription.publicKey, this.daemonKeypair, JSON.stringify(event))
      subscription.socket.emitMessage({
        kind: "client_event",
        subscription_id: subscriptionId,
        event_id: eventId,
        encrypted_event: encrypted,
      })
    })
    this.eventDeliveries.set(subscription.socket, delivery)
    try {
      await delivery
    } finally {
      if (this.eventDeliveries.get(subscription.socket) === delivery) this.eventDeliveries.delete(subscription.socket)
    }
  }

  private async sendHeartbeat(subscriptionId: string): Promise<void> {
    const subscription = this.activeSubscriptions.get(subscriptionId)
    if (!subscription) {
      return
    }
    const event: KernelEvent = {
      event: "heartbeat",
      session_id: subscription.scope === "room_list"
        ? "__room_list__"
        : sessionId,
    }
    await this.sendEncryptedEvent(subscriptionId, subscription, this.nextEventId++, event)
  }
}

class FakeWebSocket {
  static readonly CONNECTING = 0
  static readonly OPEN = 1
  static readonly CLOSED = 3
  static network: FakeRelayNetwork | null = null

  readonly url: string
  readonly sent: string[] = []
  readyState = FakeWebSocket.CONNECTING
  lane: string | null = null
  private readonly handlers = new Map<string, Set<(event: unknown) => void>>()

  constructor(url: string) {
    this.url = url
    FakeWebSocket.network?.register(this)
    queueMicrotask(() => this.emit("open", {}))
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
    const frame = JSON.parse(payload) as Record<string, unknown>
    FakeWebSocket.network?.receive(this, frame)
  }

  close(): void {
    if (this.readyState === FakeWebSocket.CLOSED) {
      return
    }
    this.forceClose(1000, "", true)
  }

  forceClose(code: number, reason: string, wasClean: boolean): void {
    if (this.readyState === FakeWebSocket.CLOSED) {
      return
    }
    this.readyState = FakeWebSocket.CLOSED
    this.emit("close", { code, reason, wasClean })
  }

  emitMessage(frame: Record<string, unknown>): void {
    queueMicrotask(() => {
      if (this.readyState !== FakeWebSocket.CLOSED) {
        this.emit("message", { data: JSON.stringify(frame) })
      }
    })
  }

  private emit(type: string, event: unknown): void {
    if (type === "open") {
      this.readyState = FakeWebSocket.OPEN
    }
    for (const handler of [...(this.handlers.get(type) ?? [])]) {
      handler(event)
    }
  }
}

/** The kernel's end of a direct channel, recorded by the fake network like any other socket. */
