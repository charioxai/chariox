// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
import assert from "node:assert/strict"
import test from "node:test"
import {
  isDirectPathSeverelySlower,
  isDirectPathSlower,
  medianMs,
  PathSpeedPolicy,
  shouldAdoptDirectPath,
} from "./browser-kernel-path-speed.js"
import {
  hasExpiredTurnCredentials,
  resolveRelayIceServers,
  resolveRelayIceServersForEndpoint,
} from "./browser-kernel-data-channel.js"
import { BrowserKernelLocalDirect } from "./browser-kernel-local-direct.js"
import { BrowserKernelSocketLifecycle } from "./browser-kernel-socket-lifecycle.js"
import { createRelayKeypair, encryptRelayPayloadWithKeypair } from "./relay-crypto.js"

test("medianMs ignores non-finite values and computes odd/even medians", () => {
  assert.equal(medianMs([]), null)
  assert.equal(medianMs([Number.NaN, -1]), null)
  assert.equal(medianMs([30, 10, 20]), 20)
  assert.equal(medianMs([40, 10, 20, 30]), 25)
})

test("shouldAdoptDirectPath promotes when direct is faster or within tolerance, rejects when slower", () => {
  assert.equal(shouldAdoptDirectPath(4, 60), true)
  assert.equal(shouldAdoptDirectPath(64, 60), true)
  assert.equal(shouldAdoptDirectPath(75, 60), false)
  assert.equal(shouldAdoptDirectPath(180, 60), false)
})

test("PathSpeedPolicy hysteresis requires two consecutive slow checks unless severely degraded", () => {
  const policy = new PathSpeedPolicy()
  assert.equal(isDirectPathSlower(85, 60), false)
  assert.equal(isDirectPathSlower(110, 60), true)
  assert.equal(isDirectPathSeverelySlower(110, 60), false)
  assert.equal(isDirectPathSeverelySlower(200, 60), true)

  assert.equal(policy.evaluateActiveDirect(110, 60), "confirm")
  assert.equal(policy.evaluateActiveDirect(115, 60), "demote")
  policy.reset()
  assert.equal(policy.evaluateActiveDirect(110, 60), "confirm")
  assert.equal(policy.evaluateActiveDirect(20, 60), "keep")
  assert.equal(policy.evaluateActiveDirect(110, 60), "confirm")
  assert.equal(policy.evaluateActiveDirect(200, 60), "demote")
})

test("Row 252/300: startOnRelayFirst opens relay immediately and schedules background direct upgrade", async () => {
  let localCalls = 0
  let relayCalls = 0
  let localReadyCalls = 0
  const relaySocket = new EventTarget() as unknown as WebSocket & { readyState: number; close(): void }
  relaySocket.readyState = WebSocket.OPEN
  relaySocket.close = () => { relaySocket.readyState = WebSocket.CLOSED }

  const lifecycle = new BrowserKernelSocketLifecycle({
    refreshBootstrap: async () => {},
    relayUrl: () => "wss://relay.example.test",
    relayToken: () => "tok",
    requireRelayTarget: () => ({ daemon_id: "kernel-1" }),
    safeRelayTarget: () => ({ daemon_id: "kernel-1" }),
    logTransport: () => {},
    onMessage: () => {},
    onClosed: () => {},
    startOnRelayFirst: () => true,
    directAllowed: () => true,
    onLocalReady: () => { localReadyCalls += 1 },
    openLocalSocket: async () => {
      localCalls += 1
      await new Promise((resolve) => setTimeout(resolve, 2_000))
      return null
    },
    openSocket: async (input) => {
      relayCalls += 1
      input.onConnected(relaySocket, "kernel-pk")
      return relaySocket
    },
  })

  const opened = await lifecycle.ensure("control")
  assert.equal(opened, relaySocket)
  assert.equal(relayCalls, 1)
  assert.equal(localCalls, 0, "cold open must not block on direct setup")
  assert.equal(localReadyCalls, 1, "background direct upgrade must be triggered immediately")
  assert.equal(lifecycle.carrier("control"), "relay")
})

test("empty-host TURN credentials resolve against the actual issuing relay endpoint", () => {
  const raw = [
    { urls: ["stun::3478"] },
    { urls: ["turn::3478?transport=udp"], username: "u-secondary", credential: "c-secondary", expires_at_ms: Date.now() + 120_000 },
  ]
  const resolved = resolveRelayIceServersForEndpoint("wss://relay-b.example.test:443", raw)
  const ice = resolveRelayIceServers(["wss://relay-a.example.test", "wss://relay-b.example.test"], resolved)
  const turn = ice.find((entry) => entry.username === "u-secondary")
  assert.ok(turn, "TURN entry should be preserved")
  assert.equal(turn.urls, "turn:relay-b.example.test:3478?transport=udp",
    "secondary relay TURN credentials must keep relay-b's host even when relay-a is primary")
})

test("expired TURN credentials are filtered and refreshed via in-place relay renewal before new direct attempts", async () => {
  let now = 1_000_000
  const expiredEntry = {
    urls: ["turn::3478?transport=udp"],
    username: "u-old",
    credential: "c-old",
    expires_at_ms: now + 5_000, // within 15s safety margin -> treated as expired
  }
  assert.equal(hasExpiredTurnCredentials([expiredEntry], now), true)
  const filtered = resolveRelayIceServers(["wss://relay-a.example.test"], [expiredEntry], now)
  assert.equal(filtered.some((s) => s.username === "u-old"), false, "expired TURN credentials must be filtered out")

  // Lifecycle test: initial connect caches expiring credentials on relay-b;
  // when staging direct after expiry, lifecycle triggers in-place renewal and uses fresh credentials.
  const sentFrames: string[] = []
  const relaySocket = Object.assign(new EventTarget(), {
    readyState: WebSocket.OPEN as number,
    close() { this.readyState = WebSocket.CLOSED },
    send(data: string) {
      sentFrames.push(data)
      queueMicrotask(() => {
        lifecycle.handleRenewalAcknowledgement({
          kind: "client_connected",
          target: { daemon_id: "kernel-1" },
          daemon_public_key: "kernel-pk",
          ice_servers: [
            { urls: ["turn::3478?transport=udp"], username: "u-fresh", credential: "c-fresh", expires_at_ms: now + 300_000 },
          ],
        }, "control")
      })
    },
  }) as unknown as WebSocket
  let observedIce: readonly { username?: string; urls: readonly string[] }[] | undefined
  const lifecycle = new BrowserKernelSocketLifecycle({
    refreshBootstrap: async () => {},
    relayUrl: () => "wss://relay-a.example.test",
    relayUrls: () => ["wss://relay-b.example.test"],
    relayToken: () => "tok-fresh",
    requireRelayTarget: () => ({ daemon_id: "kernel-1" }),
    safeRelayTarget: () => ({ daemon_id: "kernel-1" }),
    logTransport: () => {},
    onMessage: () => {},
    onClosed: () => {},
    nowMs: () => now,
    startOnRelayFirst: () => true,
    directAllowed: () => true,
    openSocket: async (input) => {
      input.onConnected(relaySocket, "kernel-pk", [expiredEntry])
      return relaySocket
    },
    openLocalSocket: async (input) => {
      observedIce = input.iceServers
      return null
    },
  })

  await lifecycle.ensure("control")
  assert.equal(lifecycle.cachedRelayIceServers()[0]?.urls[0], "turn:relay-b.example.test:3478?transport=udp")
  await lifecycle.stageLocal(["control"])
  assert.equal(sentFrames.length, 1, "expired TURN cache must trigger in-place client_connect renewal")
  assert.equal(observedIce?.[0]?.username, "u-fresh", "new direct offer must receive refreshed TURN credentials")
  assert.equal(observedIce?.[0]?.urls[0], "turn:relay-b.example.test:3478?transport=udp", "renewed TURN credentials must resolve against issuing relay-b")
})

test("probeRelayRtt ignores refused responses and does not pollute relayRttSample", async () => {
  const browser = await createRelayKeypair()
  const kernel = await createRelayKeypair()
  const localDirect = new BrowserKernelLocalDirect({
    bindingKeypair: async () => browser,
    origin: () => "https://cloud.example.test",
    storage: null,
    openRelaySocket: async (input) => {
      input.onConnected({} as WebSocket, kernel.publicKeyBase64)
      return {
        send(frame: string) {
          const parsed = JSON.parse(frame) as { request_id: string }
          void (async () => {
            const encrypted = await encryptRelayPayloadWithKeypair(
              browser.publicKeyBase64,
              kernel,
              JSON.stringify({ Error: { code: "busy", message: "refused" } }),
            )
            input.onMessage(JSON.stringify({
              kind: "client_response",
              request_id: parsed.request_id,
              encrypted_response: encrypted,
              error: null,
            }))
          })()
        },
        close() {},
      } as unknown as WebSocket
    },
  })
  const sample = await localDirect.probeRelayRtt({
    lane: "control",
    relayUrls: ["wss://relay.example.test"],
    relayToken: "tok",
    target: { daemon_id: "kernel-1" },
    targetForLogs: { daemon_id: "kernel-1" },
    logTransport: () => {},
  })
  assert.equal(sample, null, "refused/Error probe reply must not produce a relay RTT sample")
  assert.equal(localDirect.relayRttSample("kernel-1"), null)
})

test("stageRelay admits replacement relay lanes while keeping working direct lanes alive, and leaves direct intact on relay failure", async () => {
  const makeSock = () => {
    const s = new EventTarget() as unknown as WebSocket & { readyState: number; close(): void }
    s.readyState = WebSocket.OPEN
    s.close = () => { s.readyState = WebSocket.CLOSED; s.dispatchEvent(new Event("close")) }
    return s
  }
  const directSocket = makeSock()
  const replacementRelay = makeSock()
  let failRelay = true
  let allowDirect = true

  const lifecycle = new BrowserKernelSocketLifecycle({
    refreshBootstrap: async () => {},
    relayUrl: () => "wss://relay.example.test",
    relayToken: () => "tok",
    requireRelayTarget: () => ({ daemon_id: "kernel-1" }),
    safeRelayTarget: () => ({ daemon_id: "kernel-1" }),
    logTransport: () => {},
    onMessage: () => {},
    onClosed: () => {},
    directAllowed: () => allowDirect,
    openLocalSocket: async (input) => {
      input.onConnected(directSocket, "kernel-pk")
      return directSocket
    },
    openSocket: async (input) => {
      if (failRelay) throw new Error("relay admission refused")
      input.onConnected(replacementRelay, "kernel-pk")
      return replacementRelay
    },
  })

  // Start serving on direct
  assert.equal(await lifecycle.ensure("control"), directSocket)
  assert.equal(lifecycle.carrier("control"), "local")

  // 1. Failed relay admission during voluntary demotion MUST leave direct open and serving
  assert.equal(await lifecycle.stageRelay(["control"]), false)
  assert.equal(lifecycle.carrier("control"), "local")
  assert.equal(directSocket.readyState, WebSocket.OPEN)

  // 2. Successful stageRelay admits replacement relay BEFORE closing direct, then ensure() adopts it
  failRelay = false
  assert.equal(await lifecycle.stageRelay(["control"]), true)
  assert.equal(lifecycle.stagedRelaySocket("control"), replacementRelay)
  assert.equal(lifecycle.carrier("control"), "local", "direct must remain active until switch commits")
  assert.equal(directSocket.readyState, WebSocket.OPEN)

  allowDirect = false
  const retired = lifecycle.commitStagedRelay(["control"])
  assert.ok(retired !== null, "atomic commit must succeed when staged relay is open and valid")
  assert.equal(lifecycle.carrier("control"), "relay")
  assert.equal(lifecycle.activeSocket("control"), replacementRelay, "replacement must be live BEFORE old direct closes")
  assert.equal(directSocket.readyState, WebSocket.OPEN, "old direct socket must not be closed before replacement is live")
  await lifecycle.closeDetachedSockets(retired)
  assert.equal(directSocket.readyState, WebSocket.CLOSED)
})

test("atomic demotion aborts cleanly leaving serving direct lanes untouched if a staged relay closes before commit", async () => {
  const makeSock = () => {
    const s = new EventTarget() as unknown as WebSocket & { readyState: number; close(): void }
    s.readyState = WebSocket.OPEN
    s.close = () => { s.readyState = WebSocket.CLOSED; s.dispatchEvent(new Event("close")) }
    return s
  }
  const directControl = makeSock()
  const stagedRelay = makeSock()
  let relayCloseCb: ((sock: WebSocket, msg: string, diagnostic?: unknown) => void) | null = null

  const lifecycle = new BrowserKernelSocketLifecycle({
    refreshBootstrap: async () => {},
    relayUrl: () => "wss://relay.example.test",
    relayToken: () => "tok",
    relayTokenExpiresAtMs: () => Date.now() + 60_000,
    requireRelayTarget: () => ({ daemon_id: "kernel-1" }),
    safeRelayTarget: () => ({ daemon_id: "kernel-1" }),
    logTransport: () => {},
    onMessage: () => {},
    onClosed: () => {},
    directAllowed: () => true,
    openLocalSocket: async (input) => {
      input.onConnected(directControl, "kernel-pk")
      return directControl
    },
    openSocket: async (input) => {
      relayCloseCb = (sock, msg) => input.onClosed(sock, msg, {})
      input.onConnected(stagedRelay, "kernel-pk")
      return stagedRelay
    },
  })

  assert.equal(await lifecycle.ensure("control"), directControl)
  assert.equal(lifecycle.carrier("control"), "local")
  assert.equal(await lifecycle.stageRelay(["control"]), true)
  assert.equal(lifecycle.stagedRelaySocket("control"), stagedRelay)

  // Staged relay dies between staging and adoption!
  stagedRelay.close()
  if (relayCloseCb) (relayCloseCb as (sock: WebSocket, msg: string) => void)(stagedRelay, "relay died before commit")

  const committed = lifecycle.commitStagedRelay(["control"])
  assert.equal(committed, null, "commit must fail when staged relay closed before adoption")
  assert.equal(lifecycle.carrier("control"), "local", "serving direct lane must stay active")
  assert.equal(lifecycle.activeSocket("control"), directControl)
  assert.equal(directControl.readyState, WebSocket.OPEN, "serving direct socket must never be closed")
})

test("reacquires fresh TURN credentials via single-shot relay handshake when opening a second lane with no serving relay", async () => {
  const makeSock = () => {
    const s = new EventTarget() as unknown as WebSocket & { readyState: number; close(): void }
    s.readyState = WebSocket.OPEN
    s.close = () => { s.readyState = WebSocket.CLOSED; s.dispatchEvent(new Event("close")) }
    return s
  }
  let nowMs = 1_700_000_000_000
  const directControl = makeSock()
  const directEvent = makeSock()
  const seenIceLists: Array<readonly { urls: readonly string[]; username?: string; expires_at_ms?: number }[]> = []
  let probeConnects = 0
  let bootstrapRefreshes = 0

  const lifecycle = new BrowserKernelSocketLifecycle({
    refreshBootstrap: async () => { bootstrapRefreshes += 1 },
    relayUrl: () => "wss://relay.example.test",
    relayToken: () => "fresh-tok",
    relayTokenExpiresAtMs: () => nowMs + 120_000,
    nowMs: () => nowMs,
    requireRelayTarget: () => ({ daemon_id: "kernel-1" }),
    safeRelayTarget: () => ({ daemon_id: "kernel-1" }),
    logTransport: () => {},
    onMessage: () => {},
    onClosed: () => {},
    directAllowed: () => true,
    openLocalSocket: async (input) => {
      seenIceLists.push(input.iceServers ?? [])
      const sock = input.lane === "control" ? directControl : directEvent
      input.onConnected(sock, "kernel-pk")
      return sock
    },
    openSocket: async (input) => {
      probeConnects += 1
      const probeSock = makeSock()
      input.onConnected(probeSock, "kernel-pk", [{
        urls: ["turn::3478?transport=udp"],
        username: `u-fresh-${probeConnects}`,
        credential: `c-fresh-${probeConnects}`,
        expires_at_ms: nowMs + 300_000,
      }])
      return probeSock
    },
  })

  // Seed an expiring TURN grant and open control directly (no serving relay lane!)
  ;(lifecycle as unknown as { relayIceServers: unknown[] }).relayIceServers = [{
    urls: ["turn:relay.example.test:3478?transport=udp"],
    username: "u-expiring",
    credential: "c-expiring",
    expires_at_ms: nowMs + 5_000,
  }]
  assert.equal(await lifecycle.ensure("control"), directControl)
  assert.equal(lifecycle.carrier("control"), "local")
  assert.equal(probeConnects, 1, "expiring TURN grant must be reacquired via relay probe even with no serving relay")
  assert.equal(seenIceLists[0]?.[0]?.username, "u-fresh-1")

  // Advance time past the first TURN grant expiry and open a second lane (`event`) while still on direct only
  nowMs += 290_000
  assert.equal(await lifecycle.ensure("event"), directEvent)
  assert.equal(probeConnects, 2, "second lane must reacquire fresh TURN credentials before creating offer")
  assert.ok(bootstrapRefreshes >= 2)
  assert.equal(seenIceLists[1]?.[0]?.username, "u-fresh-2")
  assert.equal(directControl.readyState, WebSocket.OPEN, "serving direct control lane must not be disturbed")
})

test("stageRelay refreshes an expired normal relay bootstrap token before staging demotion", async () => {
  const makeSock = () => {
    const s = new EventTarget() as unknown as WebSocket & { readyState: number; close(): void }
    s.readyState = WebSocket.OPEN
    s.close = () => { s.readyState = WebSocket.CLOSED; s.dispatchEvent(new Event("close")) }
    return s
  }
  let nowMs = 1_700_000_000_000
  let token = "expired-tok"
  let tokenExpiresAtMs = nowMs - 5_000
  const directControl = makeSock()
  const replacementRelay = makeSock()
  const usedTokens: string[] = []

  const lifecycle = new BrowserKernelSocketLifecycle({
    refreshBootstrap: async () => {
      if (tokenExpiresAtMs <= nowMs) {
        token = "renewed-bootstrap-tok"
        tokenExpiresAtMs = nowMs + 120_000
      }
    },
    relayUrl: () => "wss://relay.example.test",
    relayToken: () => token,
    relayTokenExpiresAtMs: () => tokenExpiresAtMs,
    nowMs: () => nowMs,
    requireRelayTarget: () => ({ daemon_id: "kernel-1" }),
    safeRelayTarget: () => ({ daemon_id: "kernel-1" }),
    logTransport: () => {},
    onMessage: () => {},
    onClosed: () => {},
    directAllowed: () => true,
    openLocalSocket: async (input) => {
      input.onConnected(directControl, "kernel-pk")
      return directControl
    },
    openSocket: async (input) => {
      usedTokens.push(input.relayToken)
      if (input.relayToken !== "renewed-bootstrap-tok") throw new Error("expired token refused")
      input.onConnected(replacementRelay, "kernel-pk")
      return replacementRelay
    },
  })

  // Direct lane is open while bootstrap token later expires
  assert.equal(await lifecycle.ensure("control"), directControl)
  assert.equal(lifecycle.carrier("control"), "local")
  token = "expired-tok"
  tokenExpiresAtMs = nowMs - 1_000

  assert.equal(await lifecycle.stageRelay(["control"]), true, "stageRelay must refresh expired bootstrap token before opening relay")
  assert.deepEqual(usedTokens, ["renewed-bootstrap-tok"])
  const retired = lifecycle.commitStagedRelay(["control"])
  assert.ok(retired !== null)
  assert.equal(lifecycle.carrier("control"), "relay")
  await lifecycle.closeDetachedSockets(retired)
})

test("failed direct speed probe keeps relay serving and expired relay sample is not reused after failed probe", async () => {
  const { BrowserKernelClient } = await import("./browser-kernel-client.js")
  const browser = await createRelayKeypair()
  const kernel = await createRelayKeypair()
  const makeSock = () => {
    const s = new EventTarget() as unknown as WebSocket & { readyState: number; close(): void; send(data: string): void }
    s.readyState = WebSocket.OPEN
    s.close = () => { s.readyState = WebSocket.CLOSED; s.dispatchEvent(new Event("close")) }
    s.send = () => {}
    return s
  }
  const relayControl = makeSock()
  const silentStagedDirect = makeSock() // never responds to GetDaemonHealth -> probe fails/refuses!
  silentStagedDirect.send = (frame: string) => {
    const parsed = JSON.parse(frame) as { request_id: string }
    queueMicrotask(() => {
      silentStagedDirect.dispatchEvent(new MessageEvent("message", {
        data: JSON.stringify({
          kind: "client_response",
          request_id: parsed.request_id,
          error: { code: "busy", message: "refused", retryable: true },
          encrypted_response: null,
        }),
      }))
    })
  }
  const direct = new BrowserKernelLocalDirect({
    bindingKeypair: async () => browser,
    storage: null,
    openRelaySocket: async () => { throw new Error("relay probe unavailable") },
  })
  const client = new BrowserKernelClient({
    relayUrl: "wss://relay.example.test",
    relayToken: "tok",
    relayTokenExpiresAt: "2999-01-01T00:00:00.000Z",
    target: { daemonId: "kernel-1", kernelRef: "kernel-1", name: "k", status: "online", localDaemonProtocolVersion: 1080 },
    localConnectionAvailable: true,
  }, { localDirect: direct, relayKeypair: async () => browser })

  const internals = client as unknown as {
    socketLifecycle: {
      carrier(lane: string): string | null
      stageLocal(lanes: readonly string[]): Promise<boolean>
      stagedSocket(lane: string): WebSocket | null
      stagedDaemonPublicKey(lane: string): string | null
      dropStaged(): void
      activeSocket(lane: string): WebSocket | null
      daemonPublicKey(lane: string): string | null
      activeRelayUrls(): readonly string[]
      close(): Promise<void>
    }
    proveAndReturnToLocalCarrier(): Promise<void>
    runDirectPathSpeedCheck(force: boolean): Promise<void>
    demoteLocalToRelay: (...args: unknown[]) => Promise<void>
  }
  let droppedStaged = 0
  let currentCarrier: "relay" | "local" = "relay"
  internals.socketLifecycle.carrier = (lane) => lane === "control" ? currentCarrier : null
  internals.socketLifecycle.stageLocal = async () => true
  internals.socketLifecycle.stagedSocket = (lane) => lane === "control" ? silentStagedDirect : null
  internals.socketLifecycle.stagedDaemonPublicKey = () => kernel.publicKeyBase64
  internals.socketLifecycle.dropStaged = () => { droppedStaged += 1 }
  internals.socketLifecycle.activeSocket = (lane) => lane === "control" ? relayControl : null
  internals.socketLifecycle.daemonPublicKey = () => kernel.publicKeyBase64
  internals.socketLifecycle.close = async () => {}

  // 1. Unsuccessful direct probe MUST keep relay serving and drop staged direct
  await internals.proveAndReturnToLocalCarrier()
  assert.equal(currentCarrier, "relay", "failed direct probe must not promote off working relay")
  assert.ok(droppedStaged >= 1)

  // 2. A relay RTT sample that is fresh BEFORE a forced probe and expires DURING
  // the failing probe must NOT be reused even when direct RTT crosses the
  // severe one-check demotion threshold; policy must receive null relay RTT.
  currentCarrier = "local"
  let demoteCalled = 0
  const observedRelayRtts: Array<number | null> = []
  const policyInternals = (client as unknown as {
    pathSpeed: { evaluateActiveDirect(d: number, r: number | null): string }
  }).pathSpeed
  const origEval = policyInternals.evaluateActiveDirect.bind(policyInternals)
  policyInternals.evaluateActiveDirect = (d: number, r: number | null) => {
    observedRelayRtts.push(r)
    return origEval(d, r)
  }
  internals.demoteLocalToRelay = async () => { demoteCalled += 1 }
  // Use a deterministic fake clock so the cached 5ms relay sample is guaranteed
  // fresh when probeRelayRtt starts (40_000ms <= 45_000ms), then advance the
  // clock past 45_000ms (50_000ms > 45_000ms) inside the failing probe!
  const originalDateNow = Date.now
  let fakeNowMs = originalDateNow()
  Date.now = () => fakeNowMs
  try {
    direct.recordRelayRtt("kernel-1", 5)
    const kstate = (direct as unknown as { kernels: Map<string, { relayRttAtMs: number }> }).kernels.get("kernel-1")!
    kstate.relayRttAtMs = fakeNowMs - 40_000
    let wasFreshWhenProbeStarted = false
    const origProbe = direct.probeRelayRtt.bind(direct)
    direct.probeRelayRtt = async (...args) => {
      wasFreshWhenProbeStarted = (Date.now() - kstate.relayRttAtMs) <= 45_000
      fakeNowMs += 10_000
      return origProbe(...args)
    }
    const controlFrameListeners = (client as unknown as { controlFrameListeners: Set<(data: unknown) => void> }).controlFrameListeners
    // Make active direct reply slowly (65ms -> > 5ms * 2 + 50ms severe one-check threshold!)
    relayControl.send = (frame: string) => {
      const parsed = JSON.parse(frame) as { request_id: string }
      setTimeout(async () => {
        const encrypted = await encryptRelayPayloadWithKeypair(
          browser.publicKeyBase64,
          kernel,
          JSON.stringify({ DaemonHealth: { ok: true } }),
        )
        const wire = JSON.stringify({
          kind: "client_response",
          request_id: parsed.request_id,
          encrypted_response: encrypted,
          error: null,
        })
        for (const listener of controlFrameListeners) listener(wire)
      }, 65)
    }
    await internals.runDirectPathSpeedCheck(true)
    assert.equal(wasFreshWhenProbeStarted, true, "cached relay sample must still be fresh when probeRelayRtt starts")
    assert.deepEqual(observedRelayRtts, [null], "policy must receive null when cached relay sample expires during a failed probe")
    assert.equal(demoteCalled, 0, "sample expiring during a failed probe must not trigger demotion")
  } finally {
    Date.now = originalDateNow
    await client.close()
  }
})

test("commitStagedRelay fences in-flight event direct admission and lets caller join relay", async () => {
  const makeSock = () => {
    const s = new EventTarget() as unknown as WebSocket & { readyState: number; close(): void }
    s.readyState = WebSocket.OPEN
    s.close = () => { s.readyState = WebSocket.CLOSED; s.dispatchEvent(new Event("close")) }
    return s
  }
  const directControl = makeSock()
  const lateDirectEvent = makeSock()
  const stagedRelayControl = makeSock()
  const relayEvent = makeSock()
  let directAllowed = true
  let resolveLateDirectEvent!: (socket: WebSocket | null) => void
  let lateEventConnectedCb!: (sock: WebSocket, pk: string) => void

  const lifecycle = new BrowserKernelSocketLifecycle({
    refreshBootstrap: async () => {},
    relayUrl: () => "wss://relay.example.test",
    relayToken: () => "tok",
    relayTokenExpiresAtMs: () => Date.now() + 60_000,
    requireRelayTarget: () => ({ daemon_id: "kernel-1" }),
    safeRelayTarget: () => ({ daemon_id: "kernel-1" }),
    logTransport: () => {},
    onMessage: () => {},
    onClosed: () => {},
    directAllowed: () => directAllowed,
    openLocalSocket: async (input) => {
      if (!directAllowed) return null
      if (input.lane === "control") {
        input.onConnected(directControl, "kernel-pk")
        return directControl
      }
      lateEventConnectedCb = input.onConnected
      return await new Promise<WebSocket | null>((resolve) => {
        resolveLateDirectEvent = resolve
      })
    },
    openSocket: async (input) => {
      const sock = input.lane === "control" ? stagedRelayControl : relayEvent
      input.onConnected(sock, "kernel-pk")
      return sock
    },
  })

  // Control starts on direct; event starts a direct admission that stays pending.
  assert.equal(await lifecycle.ensure("control"), directControl)
  assert.equal(lifecycle.carrier("control"), "local")
  const pendingEvent = lifecycle.ensure("event")
  for (let i = 0; i < 20 && !resolveLateDirectEvent; i += 1) await Promise.resolve()
  assert.ok(resolveLateDirectEvent, "event direct admission must be in flight")

  // Stage & commit relay handoff on control while event direct admission is still pending.
  assert.equal(await lifecycle.stageRelay(["control"]), true)
  directAllowed = false
  const retired = lifecycle.commitStagedRelay(["control"])
  assert.ok(retired !== null)
  assert.equal(lifecycle.carrier("control"), "relay")

  // Now the stale direct event callback arrives late.
  lateEventConnectedCb(lateDirectEvent, "kernel-pk")
  resolveLateDirectEvent(lateDirectEvent)

  // Caller transparently joins the new relay carrier; late direct event socket is closed and never installed.
  const eventSocket = await pendingEvent
  assert.equal(lateDirectEvent.readyState, WebSocket.CLOSED, "late direct event socket must be closed immediately")
  assert.equal(eventSocket, relayEvent, "affected caller must rejoin on the new relay carrier")
  assert.equal(lifecycle.carrier("event"), "relay")
  assert.equal(lifecycle.carrier("control"), "relay")
  await lifecycle.closeDetachedSockets(retired)
})

test("both probeRelayRtt and measureActiveRelayRttMs succeed on negotiated CXR2 binary replies", async () => {
  const { RelayFrameReceiver } = await import("./browser-relay-frame-transport.js")
  const { BrowserKernelClient } = await import("./browser-kernel-client.js")
  const browser = await createRelayKeypair()
  const kernel = await createRelayKeypair()

  const buildCxr2Reply = async (requestId: string): Promise<ArrayBuffer> => {
    const encrypted = await encryptRelayPayloadWithKeypair(
      browser.publicKeyBase64,
      kernel,
      JSON.stringify({ DaemonHealth: { ok: true } }),
    )
    const header = Buffer.from(JSON.stringify({
      kind: "client_response",
      request_id: requestId,
      sender_public_key: encrypted.sender_public_key,
      nonce: encrypted.nonce,
    }))
    const payload = Buffer.from(encrypted.ciphertext, "base64")
    const wire = Buffer.concat([Buffer.from("CXR2"), Buffer.alloc(4), header, payload])
    wire.writeUInt32BE(header.length, 4)
    return wire.buffer.slice(wire.byteOffset, wire.byteOffset + wire.byteLength)
  }

  // 1. Short-lived probeRelayRtt receiving CXR2 decoded opaque objects from openSocket
  const receiver1 = new RelayFrameReceiver()
  const direct = new BrowserKernelLocalDirect({
    bindingKeypair: async () => browser,
    storage: null,
    openRelaySocket: async (input) => {
      const sock = new EventTarget() as unknown as WebSocket & { readyState: number; send(frame: string): void; close(): void }
      sock.readyState = WebSocket.OPEN
      sock.close = () => { sock.readyState = WebSocket.CLOSED }
      sock.send = (frame: string) => {
        const parsed = JSON.parse(frame) as { request_id: string }
        void buildCxr2Reply(parsed.request_id).then((wire) => {
          const decoded = receiver1.receive(wire, () => {})
          assert.ok(decoded !== null && typeof decoded === "object", "CXR2 reply must decode to opaque object")
          input.onMessage(decoded)
        })
      }
      input.onConnected(sock, kernel.publicKeyBase64)
      return sock
    },
  })
  const probedRtt = await direct.probeRelayRtt({
    lane: "control",
    relayUrls: ["wss://relay.example.test"],
    relayToken: "tok",
    target: { daemon_id: "kernel-1" },
    targetForLogs: { daemon_id: "kernel-1" },
    logTransport: () => {},
  })
  assert.ok(probedRtt !== null && probedRtt >= 0, `probeRelayRtt must succeed on CXR2 binary replies (got ${probedRtt})`)

  // 2. Active serving relay socket receiving CXR2 decoded opaque objects via controlFrameListeners
  const receiver2 = new RelayFrameReceiver()
  const client = new BrowserKernelClient({
    relayUrl: "wss://relay.example.test",
    relayToken: "tok",
    relayTokenExpiresAt: "2999-01-01T00:00:00.000Z",
    target: { daemonId: "kernel-1", kernelRef: "kernel-1", name: "k", status: "online", localDaemonProtocolVersion: 1080 },
    localConnectionAvailable: true,
  }, { localDirect: direct, relayKeypair: async () => browser })
  const activeSock = new EventTarget() as unknown as WebSocket & { readyState: number; send(frame: string): void; close(): void }
  activeSock.readyState = WebSocket.OPEN
  activeSock.close = () => { activeSock.readyState = WebSocket.CLOSED }
  const clientInternals = client as unknown as {
    controlFrameListeners: Set<(data: unknown) => void>
    socketLifecycle: {
      carrier(lane: string): string | null
      activeSocket(lane: string): WebSocket | null
      daemonPublicKey(lane: string): string | null
      close(): Promise<void>
    }
    measureActiveRelayRttMs(kernelRef: string): Promise<number | null>
  }
  clientInternals.socketLifecycle.carrier = (lane) => lane === "control" ? "relay" : null
  clientInternals.socketLifecycle.activeSocket = (lane) => lane === "control" ? activeSock : null
  clientInternals.socketLifecycle.daemonPublicKey = () => kernel.publicKeyBase64
  clientInternals.socketLifecycle.close = async () => {}
  activeSock.send = (frame: string) => {
    const parsed = JSON.parse(frame) as { request_id: string }
    void buildCxr2Reply(parsed.request_id).then((wire) => {
      const decoded = receiver2.receive(wire, () => {})
      assert.ok(decoded !== null && typeof decoded === "object")
      for (const listener of clientInternals.controlFrameListeners) listener(decoded)
    })
  }
  const activeRtt = await clientInternals.measureActiveRelayRttMs("kernel-1")
  assert.ok(activeRtt !== null && activeRtt >= 0, `measureActiveRelayRttMs must succeed on CXR2 binary replies (got ${activeRtt})`)
  await client.close()
})

test("explicit lane close after carrier handoff cancels pending handoff retry when late relay admission resolves", async () => {
  const makeSock = () => {
    const s = new EventTarget() as unknown as WebSocket & { readyState: number; close(): void }
    s.readyState = WebSocket.OPEN
    s.close = () => { s.readyState = WebSocket.CLOSED; s.dispatchEvent(new Event("close")) }
    return s
  }
  const relayControl = makeSock()
  const stagedDirectControl = makeSock()
  const lateRelayInventory = makeSock()
  let resolveLateInventory!: (sock: WebSocket) => void
  let lateInventoryConnected!: (sock: WebSocket, pk: string) => void
  let inventoryOpenAttempts = 0

  const lifecycle = new BrowserKernelSocketLifecycle({
    refreshBootstrap: async () => {},
    relayUrl: () => "wss://relay.example.test",
    relayToken: () => "tok",
    relayTokenExpiresAtMs: () => Date.now() + 60_000,
    requireRelayTarget: () => ({ daemon_id: "kernel-1" }),
    safeRelayTarget: () => ({ daemon_id: "kernel-1" }),
    logTransport: () => {},
    onMessage: () => {},
    onClosed: () => {},
    directAllowed: () => true,
    startOnRelayFirst: () => true,
    openLocalSocket: async (input) => {
      if (input.lane === "inventory_event") inventoryOpenAttempts += 1
      input.onConnected(stagedDirectControl, "kernel-pk")
      return stagedDirectControl
    },
    openSocket: async (input) => {
      if (input.lane === "control") {
        input.onConnected(relayControl, "kernel-pk")
        return relayControl
      }
      inventoryOpenAttempts += 1
      lateInventoryConnected = input.onConnected
      return await new Promise<WebSocket>((resolve) => {
        resolveLateInventory = resolve
      })
    },
  })

  // Control starts on relay; inventory_event begins a relay admission that stays pending.
  assert.equal(await lifecycle.ensure("control"), relayControl)
  const pendingInventory = lifecycle.ensure("inventory_event")
  for (let i = 0; i < 20 && !resolveLateInventory; i += 1) await Promise.resolve()
  assert.equal(inventoryOpenAttempts, 1)

  // Promote control to direct (fencing the in-flight inventory_event relay admission).
  assert.equal(await lifecycle.stageLocal(["control"]), true)
  const retired = lifecycle.commitStagedLocal(["control"])
  assert.ok(retired !== null)

  // Before the old relay answers, caller explicitly closes/suspends inventory_event!
  await lifecycle.close("inventory_event")

  // Now the late relay admission finishes.
  lateInventoryConnected(lateRelayInventory, "kernel-pk")
  resolveLateInventory(lateRelayInventory)

  await assert.rejects(pendingInventory, /stale browser websocket connection attempt/)
  assert.equal(lateRelayInventory.readyState, WebSocket.CLOSED, "late relay socket must be closed immediately")
  assert.equal(inventoryOpenAttempts, 1, "explicit close must cancel handoff retry so no new socket is opened")
  assert.equal(lifecycle.isOpen("inventory_event"), false)
  await lifecycle.closeDetachedSockets(retired)
})

test("expired TURN settings cannot open a relay before direct screen signalling", async () => {
  let relayAttempts = 0
  const screen = Object.assign(new EventTarget(), { readyState: WebSocket.OPEN }) as unknown as WebSocket
  const lifecycle = new BrowserKernelSocketLifecycle({
    refreshBootstrap: async () => {},
    relayUrl: () => "wss://relay.example.test",
    relayToken: () => "fresh-tok",
    localDaemonProtocolVersion: () => 1045,
    requireRelayTarget: () => ({ daemon_id: "kernel-1" }),
    safeRelayTarget: () => ({ daemon_id: "kernel-1" }),
    logTransport: () => {},
    onMessage: () => {},
    onClosed: () => {},
    directAllowed: () => true,
    openLocalSocket: async (input) => {
      assert.deepEqual(input.iceServers, [])
      input.onConnected(screen, "kernel-pk")
      return screen
    },
    openSocket: async () => { relayAttempts++; throw new Error("relay unreachable") },
  })
  Object.assign(lifecycle, { relayIceServers: [{ urls: ["turn:relay.example.test:3478"], expires_at_ms: 1 }] })
  assert.equal(await lifecycle.ensure("control"), screen)
  assert.equal(relayAttempts, 0)
})
