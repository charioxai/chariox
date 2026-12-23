// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
import assert from "node:assert/strict"
import test from "node:test"

import {
  BrowserKernelBootstrapState,
  relayDisplayOriginsFromBootstrap,
  type BrowserKernelBootstrap,
} from "./browser-kernel-bootstrap-state.js"
import { IntervalGate } from "./browser-kernel-target-pacing.js"

test("ordinary relay renewal rejects an identity or target change", async () => {
  for (const change of [
    { target: { ...bootstrap().target, daemonId: "foreign-kernel" } },
    { profile: { accountId: "account", realmId: "realm", userId: "another-user" } },
    { relayUrl: "wss://another-relay.example" },
  ]) {
    const state = new BrowserKernelBootstrapState(bootstrap(), {
      refreshBootstrap: async () => ({ ...bootstrap(), ...change }),
    })
    await assert.rejects(state.refreshForRelayRenewal(), /changed browser identity or target/)
  }
})

test("browser kernel bootstrap state refreshes relay token target and URL together", async () => {
  const logs: Array<{ event: string; fields: Record<string, unknown> }> = []
  let nowMs = 1_000
  const state = new BrowserKernelBootstrapState(bootstrap({
    relayUrl: "ws://old.example/socket?token=secret",
    relayToken: "old-token",
    relayTokenExpiresAt: "1970-01-01T00:00:00.000Z",
    daemonId: "old-daemon",
    localDaemonProtocolVersion: 147,
  }), {
    refreshBootstrap: async () => {
      nowMs = 1_075
      return bootstrap({
        relayUrl: "wss://relay.example/socket?token=new-secret",
        relayToken: "new-token",
        relayTokenExpiresAt: "2999-01-01T00:00:00.000Z",
        daemonId: "fresh-daemon",
        localDaemonProtocolVersion: 148,
      })
    },
    logTransport: (_level, event, fields) => {
      logs.push({ event, fields })
    },
    nowMs: () => nowMs,
  })

  await state.refreshIfNeeded()

  assert.equal(state.relayUrl, "wss://relay.example/socket?token=new-secret")
  assert.equal(state.relayToken, "new-token")
  assert.equal(state.localDaemonProtocolVersion, 148)
  assert.deepEqual(state.requireRelayTarget(), {
    daemon_id: "fresh-daemon",
  })
  assert.equal(state.redactedRelayUrl(), "wss://relay.example/socket")
  assert.deepEqual(logs, [{
    event: "relay_bootstrap_refreshed",
    fields: {
      tokenExpiresAt: "2999-01-01T00:00:00.000Z",
      refreshMs: 75,
      endpointCount: 1,
      target: {
        daemon_id: "fresh-daemon",
      },
    },
  }])
})

test("browser kernel bootstrap state skips refresh before token skew", async () => {
  let refreshCount = 0
  const state = new BrowserKernelBootstrapState(bootstrap({
    relayTokenExpiresAt: "2999-01-01T00:00:00.000Z",
  }), {
    refreshBootstrap: async () => {
      refreshCount += 1
      return bootstrap({ relayToken: "unused" })
    },
  })

  await state.refreshIfNeeded(Date.parse("2026-01-01T00:00:00.000Z"))

  assert.equal(refreshCount, 0)
  assert.equal(state.relayToken, "token")
})

test("browser kernel bootstrap state uses injected clock for refresh decisions", async () => {
  let refreshCount = 0
  const state = new BrowserKernelBootstrapState(bootstrap({
    relayTokenExpiresAt: "1970-01-01T00:02:00.000Z",
  }), {
    refreshBootstrap: async () => {
      refreshCount += 1
      return bootstrap({ relayToken: "unused" })
    },
    nowMs: () => 1,
  })

  await state.refreshIfNeeded()

  assert.equal(refreshCount, 0)
  assert.equal(state.relayToken, "token")
})

test("browser kernel bootstrap state keeps valid token when refresh fails inside skew", async () => {
  const logs: Array<{ level: string; event: string; fields: Record<string, unknown> }> = []
  const state = new BrowserKernelBootstrapState(bootstrap({
    relayToken: "still-valid-token",
    relayTokenExpiresAt: "1970-01-01T00:02:00.000Z",
    daemonId: "daemon-1",
  }), {
    refreshBootstrap: async () => {
      throw new Error("cloud unavailable")
    },
    logTransport: (level, event, fields) => {
      logs.push({ level, event, fields })
    },
    nowMs: () => 90_000,
  })

  await state.refreshIfNeeded()

  assert.equal(state.relayToken, "still-valid-token")
  assert.equal(logs[0]?.level, "warn")
  assert.equal(logs[0]?.event, "relay_bootstrap_refresh_deferred")
  assert.equal(logs[0]?.fields.message, "cloud unavailable")
  assert.equal(logs[0]?.fields.tokenExpiresAtMs, 120_000)
})

test("browser kernel bootstrap state fails refresh after token expiry", async () => {
  const state = new BrowserKernelBootstrapState(bootstrap({
    relayTokenExpiresAt: "1970-01-01T00:02:00.000Z",
  }), {
    refreshBootstrap: async () => {
      throw new Error("cloud unavailable")
    },
    nowMs: () => 121_000,
  })

  await assert.rejects(() => state.refreshIfNeeded(), /cloud unavailable/)
})

test("browser kernel bootstrap state coalesces concurrent forced refreshes", async () => {
  let refreshCount = 0
  let resolveRefresh!: (value: BrowserKernelBootstrap) => void
  const state = new BrowserKernelBootstrapState(bootstrap(), {
    refreshBootstrap: () => {
      refreshCount += 1
      return new Promise<BrowserKernelBootstrap>((resolve) => {
        resolveRefresh = resolve
      })
    },
  })

  const first = state.refreshNow()
  const second = state.refreshNow()
  await Promise.resolve()

  assert.equal(refreshCount, 1)
  resolveRefresh(bootstrap({
    relayUrl: "wss://fresh.example/socket",
    relayToken: "fresh-token",
  }))
  await Promise.all([first, second])

  assert.equal(state.relayUrl, "wss://fresh.example/socket")
  assert.equal(state.relayToken, "fresh-token")
})

test("browser kernel bootstrap state treats relay endpoint sets as authoritative", async () => {
  const state = new BrowserKernelBootstrapState(bootstrap({
    relayUrl: "wss://legacy.example/socket",
    relayEndpoints: [
      {
        relayUrl: "wss://standby.example/socket",
        targetRef: "daemon-standby",
        priority: 1,
        selected: false,
        status: "ONLINE",
      },
      {
        relayUrl: "wss://selected.example/socket?token=secret",
        targetRef: "daemon-selected",
        priority: 0,
        selected: true,
        status: "ONLINE",
      },
    ],
  }))

  assert.equal(state.relayUrl, "wss://selected.example/socket?token=secret")
  assert.deepEqual(state.relayUrls, [
    "wss://selected.example/socket?token=secret",
    "wss://standby.example/socket",
  ])
  assert.equal(state.redactedRelayUrl(), "wss://selected.example/socket")
})

test("browser kernel bootstrap state filters non-admitting relay endpoints", async () => {
  const state = new BrowserKernelBootstrapState(bootstrap({
    relayUrl: "wss://legacy.example/socket",
    relayEndpoints: [
      {
        relayUrl: "wss://draining.example/socket",
        targetRef: "daemon-draining",
        priority: 0,
        selected: true,
        status: "DRAINING",
      },
      {
        relayUrl: "wss://healthy.example/socket",
        targetRef: "daemon-healthy",
        priority: 1,
        selected: false,
        status: "ONLINE",
      },
      {
        relayUrl: "wss://stale.example/socket",
        targetRef: "daemon-stale",
        priority: 2,
        selected: false,
        status: "STALE",
      },
      {
        relayUrl: "wss://offline.example/socket",
        targetRef: "daemon-offline",
        priority: 3,
        selected: false,
        status: "OFFLINE",
      },
      {
        relayUrl: "wss://revoked.example/socket",
        targetRef: "daemon-revoked",
        priority: 4,
        selected: false,
        status: "REVOKED",
      },
    ],
  }))

  assert.equal(state.relayUrl, "wss://healthy.example/socket")
  assert.deepEqual(state.relayUrls, [
    "wss://healthy.example/socket",
  ])
})

test("browser kernel bootstrap state maps host-loopback relays for slice browsers", () => {
  const state = new BrowserKernelBootstrapState(bootstrap({
    relayUrl: "ws://127.0.0.1:47000",
    relayEndpoints: [{
      relayUrl: "ws://localhost:47000/socket",
      targetRef: "daemon-local",
      priority: 0,
      selected: true,
      status: "ONLINE",
    }],
  }), {
    browserHostname: () => "host.docker.internal",
  })

  assert.equal(state.relayUrl, "ws://host.docker.internal:47000/socket")
  assert.deepEqual(state.relayUrls, ["ws://host.docker.internal:47000/socket"])
})

const unusableRelayEndpoints: BrowserKernelBootstrap["relayEndpoints"] = [
  {
    relayUrl: "wss://stale.example/socket",
    targetRef: "daemon-stale",
    priority: 0,
    selected: true,
    status: "STALE",
  },
  {
    relayUrl: "wss://revoked.example/socket",
    targetRef: "daemon-revoked",
    priority: 1,
    selected: false,
    status: "REVOKED",
  },
]

test("browser kernel bootstrap state has no relay when the explicit endpoint set admits none", () => {
  assert.throws(() => new BrowserKernelBootstrapState(bootstrap({
    relayUrl: "wss://legacy.example/socket",
    relayEndpoints: unusableRelayEndpoints,
  })), { message: "No relay is accepting connections for this kernel right now." })
})

test("browser kernel bootstrap refresh without an admitted endpoint keeps the previous relay grant", async () => {
  const state = new BrowserKernelBootstrapState(bootstrap({
    relayUrl: "wss://current.example/socket",
    relayToken: "current-token",
    daemonId: "current-daemon",
  }), {
    refreshBootstrap: async () => bootstrap({
      relayUrl: "wss://legacy.example/socket",
      relayEndpoints: unusableRelayEndpoints,
      relayToken: "new-token",
      relayTokenExpiresAt: "2999-01-01T00:00:00.000Z",
      daemonId: "new-daemon",
    }),
  })

  await assert.rejects(state.refreshNow(), /No relay is accepting connections/)

  assert.equal(state.relayUrl, "wss://current.example/socket")
  assert.deepEqual(state.relayUrls, ["wss://current.example/socket"])
  assert.equal(state.relayToken, "current-token")
  assert.deepEqual(state.requireRelayTarget(), { daemon_id: "current-daemon" })
})

test("browser kernel bootstrap diagnostics never echo a malformed relay URL", () => {
  const state = new BrowserKernelBootstrapState(bootstrap({ relayUrl: "invalid relay?token=capability" }))
  assert.equal(state.redactedRelayUrl(), "[invalid relay URL]")
})

test("browser kernel bootstrap display origins use only effective current endpoints", () => {
  assert.deepEqual(relayDisplayOriginsFromBootstrap(bootstrap({
    relayUrl: "wss://legacy.example/socket",
    relayEndpoints: [
      {
        relayUrl: "wss://draining.example/socket",
        targetRef: "daemon-draining",
        priority: 0,
        selected: true,
        status: "DRAINING",
      },
      {
        relayUrl: "wss://active.example/socket",
        targetRef: "daemon-active",
        priority: 1,
        selected: false,
        status: "ONLINE",
      },
      {
        relayUrl: "wss://stale.example/socket",
        targetRef: "daemon-stale",
        priority: 2,
        selected: false,
        status: "STALE",
      },
      {
        relayUrl: "wss://offline.example/socket",
        targetRef: "daemon-offline",
        priority: 3,
        selected: false,
        status: "OFFLINE",
      },
      {
        relayUrl: "wss://revoked.example/socket",
        targetRef: "daemon-revoked",
        priority: 4,
        selected: false,
        status: "REVOKED",
      },
    ],
  })), ["https://active.example"])
  assert.deepEqual(relayDisplayOriginsFromBootstrap(bootstrap({
    relayUrl: "wss://legacy.example/socket",
  })), ["https://legacy.example"])
  assert.deepEqual(relayDisplayOriginsFromBootstrap(bootstrap({
    relayUrl: "wss://legacy.example/socket",
    relayEndpoints: [{
      relayUrl: "wss://revoked.example/socket",
      targetRef: "daemon-revoked",
      priority: 0,
      selected: true,
      status: "REVOKED",
    }],
  })), [])
})

function bootstrap(input: Partial<{
  relayUrl: string
  relayEndpoints: BrowserKernelBootstrap["relayEndpoints"]
  relayToken: string
  relayTokenExpiresAt: string
  daemonId: string
  localDaemonProtocolVersion: number
}> = {}): BrowserKernelBootstrap {
  return {
    relayUrl: input.relayUrl ?? "wss://relay.example/socket",
    relayEndpoints: input.relayEndpoints,
    relayToken: input.relayToken ?? "token",
    relayTokenExpiresAt: input.relayTokenExpiresAt ?? "2000-01-01T00:00:00.000Z",
    target: {
      kernelRef: "kernel",
      daemonId: input.daemonId,
      localDaemonProtocolVersion: input.localDaemonProtocolVersion,
      status: "online",
    },
  }
}

test("observed protocol survives grants but stays bound to the kernel and owner", async () => {
  let next = bootstrap({ localDaemonProtocolVersion: 937 })
  const state = new BrowserKernelBootstrapState(next, { refreshBootstrap: async () => next })
  state.rememberConnectedProtocol(950)
  await state.refreshNow()
  assert.equal(state.localDaemonProtocolVersion, 950, "a stale Cloud heartbeat cannot replace the answering kernel")
  next = { ...next, target: { ...next.target, localDaemonProtocolVersion: undefined } }
  await state.refreshNow()
  assert.equal(state.localDaemonProtocolVersion, 950, "self-hosted grant renewal keeps the learned protocol")
  next = { ...next, target: { ...next.target, daemonId: "another-kernel" } }
  await state.refreshNow()
  assert.equal(state.localDaemonProtocolVersion, undefined, "a new target must advertise its own protocol")
  state.rememberConnectedProtocol(950)
  next = { ...next, profile: { accountId: "other-account", realmId: "realm", userId: "user" } }
  await state.refreshNow()
  assert.equal(state.localDaemonProtocolVersion, undefined, "another owner cannot inherit a protocol observation")
})

test("a kernel that stays down costs one forced bootstrap per interval, however many lanes and attempts fail", async () => {
  let nowMs = 1_000
  let grants = 0
  const state = new BrowserKernelBootstrapState(bootstrap(), { refreshBootstrap: async () => { grants++; return bootstrap() }, nowMs: () => nowMs })
  // The owner's dead kernel made the page post 127 grants in 28 seconds: every failed attempt of every lane asked for a fresh set.
  for (let attempt = 0; attempt < 60; attempt++) { await state.refreshAfterFailure(); nowMs += 450 }
  assert.ok(grants <= 3, `${grants} grants in 27 seconds`)
  nowMs += 60_000
  const before = grants
  await state.refreshAfterFailure()
  assert.equal(grants, before + 1, "the next failure after a quiet interval asks again")
})

test("the clients of a page share the forced bootstrap after socket failures: one per interval for the whole page", async () => {
  let nowMs = 1_000
  let grants = 0
  const failureRefreshes = new IntervalGate(10_000)
  // The page runs about six clients to one kernel, and each one's lanes fail on their own.
  const states = Array.from({ length: 6 }, () => new BrowserKernelBootstrapState(bootstrap(), { refreshBootstrap: async () => { grants++; return bootstrap() }, nowMs: () => nowMs, failureRefreshes }))
  for (let attempt = 0; attempt < 60; attempt++) { for (const state of states) await state.refreshAfterFailure(); nowMs += 450 }
  assert.ok(grants <= 3, `${grants} grants in 27 seconds from six clients`)
  nowMs += 60_000
  const before = grants
  for (const state of states) await state.refreshAfterFailure()
  assert.equal(grants, before + 1, "the next failure after a quiet interval asks again, once for the page")
})
