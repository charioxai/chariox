// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"

import { kernelResourcesSentinel, type KernelEventRecord, type KernelLink, type KernelLinkStatus, type KernelResourceWatch } from "../platform/kernel-link.js"
import type { KernelId } from "../platform/kernel-link.js"
import { shareKernelLinks } from "../platform/shared-kernel-links.js"
import { startKernelResourceFeed } from "./kernel-feed.js"
import { vaultStatusResource } from "./vault-and-accounts-resources.js"

function fakeLink() {
  const events = new Set<(event: KernelEventRecord) => void>()
  const statuses = new Set<(status: KernelLinkStatus) => void>()
  let status: KernelLinkStatus = { state: "ready", protocol: 1006 }
  const sent: (readonly KernelResourceWatch[])[] = []
  const link = {
    watchResources: async (watches: readonly KernelResourceWatch[]) => { sent.push(watches); return [] },
    onEvent: (handler: (event: KernelEventRecord) => void) => { events.add(handler); return () => { events.delete(handler) } },
    onStatus: (listener: (status: KernelLinkStatus) => void) => { statuses.add(listener); return () => { statuses.delete(listener) } },
    status: () => status,
  } as unknown as KernelLink
  return {
    link, sent,
    emit: (event: object) => { for (const handler of [...events]) handler(event as KernelEventRecord) },
    setStatus: (next: KernelLinkStatus) => { status = next; for (const listener of [...statuses]) listener(next) },
  }
}
const settle = () => new Promise(resolve => setTimeout(resolve, 0))

test("dp-S3 a watch names the remembered revision, and the kernel's answer reaches the view", async () => {
  const { link, sent, emit } = fakeLink()
  const feed = startKernelResourceFeed()
  feed.attach(link)
  const shown: [unknown, string][] = []
  const confirmed: string[] = []
  feed.watch("vault_entries", {}, { snapshot: (data, revision) => shown.push([data, revision]), unchanged: revision => confirmed.push(revision) }, "r1")
  await settle()
  assert.deepEqual(sent.at(-1), [{ resource: "vault_entries", params: {}, known_revision: "r1" }])
  emit({ event: "kernel_resource_changed", resource: "vault_entries", params: {}, revision: "r1", body: { unchanged: {} } })
  assert.deepEqual(confirmed, ["r1"])
  assert.deepEqual(shown, [], "an unchanged answer redraws nothing")
  emit({ event: "kernel_resource_changed", resource: "vault_entries", params: {}, revision: "r2", body: { snapshot: { data: { credentials: [] } } } })
  assert.deepEqual(shown, [[{ credentials: [] }, "r2"]])
})

test("a view that joins a watch the kernel already answered `unchanged` hears that answer at once, not nothing (review P1 @ 81b4d1f51a, be7aa4492a, 7dc9ef7590)", async () => {
  const { link, emit } = fakeLink()
  const feed = startKernelResourceFeed()
  feed.attach(link)
  feed.watch("room_apps", { session_id: "r1" }, { snapshot: () => {} }, "r1")
  await settle()
  emit({ event: "kernel_resource_changed", resource: "room_apps", params: { session_id: "r1" }, revision: "r1", body: { unchanged: {} } })
  const confirmed: string[] = []
  feed.watch("room_apps", { session_id: "r1" }, { snapshot: () => assert.fail("no snapshot to replay"), unchanged: revision => confirmed.push(revision) }, "r1")
  assert.deepEqual(confirmed, ["r1"], "the joining view hears the kernel's answer inside its watch call")
  const early: string[] = []
  feed.watch("room_apps", { session_id: "r2" }, { snapshot: () => {} }, "r7")
  feed.watch("room_apps", { session_id: "r2" }, { snapshot: () => {}, unchanged: revision => early.push(revision) }, "r7")
  assert.deepEqual(early, [], "a remembered revision the kernel has not answered yet is no answer")
})

test("dp-S3 the watch set is sent again after the feed's subscription is renewed, with the newest revision", async () => {
  const { link, sent, emit, setStatus } = fakeLink()
  const feed = startKernelResourceFeed()
  setStatus({ state: "connecting" })
  feed.attach(link)
  feed.watch("vault_status", {}, { snapshot: () => {} })
  await settle()
  assert.equal(sent.length, 0, "nothing is sent before the link is ready")
  setStatus({ state: "ready", protocol: 1006 })
  await settle()
  assert.equal(sent.length, 1)
  emit({ event: "kernel_resource_changed", resource: "vault_status", params: {}, revision: "r9", body: { snapshot: { data: {} } } })
  emit({ event: "transport_resumed", session_id: kernelResourcesSentinel, resumed_from_event_id: null })
  await settle()
  assert.deepEqual(sent.at(-1), [{ resource: "vault_status", params: {}, known_revision: "r9" }])
})

test("dp-S3 the last view of a resource ends its watch, and a Room's watch is told apart by its params", async () => {
  const { link, sent } = fakeLink()
  const feed = startKernelResourceFeed()
  feed.attach(link)
  const stopA = feed.watch("app_installations", { session_id: "a" }, { snapshot: () => {} })
  const stopB = feed.watch("app_installations", { session_id: "b" }, { snapshot: () => {} })
  await settle()
  assert.equal(sent.at(-1)?.length, 2)
  stopA()
  await settle()
  assert.deepEqual(sent.at(-1)?.map(watch => watch.params), [{ session_id: "b" }])
  stopB()
  await settle()
  assert.deepEqual(sent.at(-1), [])
})

test("dp-S3 a remembered Vault lease that ended while the page was closed reads as locked", () => {
  const options = { durations: [{ kind: "once" as const }], default: { kind: "once" as const } }
  const ended = vaultStatusResource.sanitize({ locked: false, options, expiresAt: Date.now() - 1_000, singleUse: false, awaitingPassphrase: false })
  assert.equal(ended?.locked, true)
  assert.equal(ended?.expiresAt, null)
  const open = vaultStatusResource.sanitize({ status: { unlocked: true, expires_at_ms: Date.now() + 60_000, path: "/v" }, unlock: options })
  assert.equal(open?.locked, false)
  assert.ok(!JSON.stringify(open).includes("/v"), "the Vault path is not remembered")
  assert.deepEqual(vaultStatusResource.sanitize(open), open, "a remembered record reads back unchanged")
})

test("804-v in-memory offload worker vault status (empty path from OSS #1872) projects lockable=false through the resource feed while encrypted vaults keep lockable=true", () => {
  const options = { durations: [{ kind: "once" as const }], default: { kind: "once" as const } }
  const offload = vaultStatusResource.sanitize({ status: { unlocked: true, awaiting_passphrase: false, path: "" }, unlock: options })
  assert.equal(offload?.locked, false)
  assert.equal(offload?.awaitingPassphrase, false)
  assert.equal(offload?.lockable, false)
  assert.deepEqual(vaultStatusResource.sanitize(offload), offload, "remembered offload status keeps lockable=false")

  const encrypted = vaultStatusResource.sanitize({ status: { unlocked: true, awaiting_passphrase: false, path: "/home/chariox/.chariox/vault.json" }, unlock: options })
  assert.equal(encrypted?.locked, false)
  assert.notEqual(encrypted?.lockable, false)
})

test("dp-S3 a second watcher without data on a shared unchanged feed resets revision to fetch a full snapshot, then serves later watchers from cache", async () => {
  const { link, sent, emit } = fakeLink()
  const feed = startKernelResourceFeed()
  feed.attach(link)

  const firstSnapshots: [unknown, string][] = []
  const firstUnchanged: string[] = []
  feed.watch(
    "app_installations",
    {},
    {
      snapshot: (data, revision) => firstSnapshots.push([data, revision]),
      unchanged: revision => firstUnchanged.push(revision),
    },
    "rev-1",
  )
  await settle()
  assert.deepEqual(sent.at(-1), [{ resource: "app_installations", params: {}, known_revision: "rev-1" }])

  // Kernel confirms the first watcher's persisted copy, leaving entry.data = null.
  emit({ event: "kernel_resource_changed", resource: "app_installations", params: {}, revision: "rev-1", body: { unchanged: {} } })
  assert.deepEqual(firstUnchanged, ["rev-1"])
  assert.deepEqual(firstSnapshots, [])

  // A memory-only watcher joins the same feed key with knownRevision = null: feed must reset revision and resend.
  const secondSnapshots: [unknown, string][] = []
  feed.watch("app_installations", {}, { snapshot: (data, revision) => secondSnapshots.push([data, revision]) }, null)
  await settle()
  assert.equal(sent.length, 2, "joining without cached snapshot data must resend the watch")
  assert.deepEqual(sent.at(-1), [{ resource: "app_installations", params: {}, known_revision: null }])

  // Another watcher joining while the full snapshot is already pending does not trigger a duplicate resend.
  const waitingSnapshots: [unknown, string][] = []
  feed.watch("app_installations", {}, { snapshot: (data, revision) => waitingSnapshots.push([data, revision]) }, null)
  await settle()
  assert.equal(sent.length, 2, "no duplicate resend while a full snapshot is already pending")

  // Kernel delivers the snapshot: all watchers receive it.
  const payload = { installations: [{ installation_id: "inst-1" }] }
  emit({ event: "kernel_resource_changed", resource: "app_installations", params: {}, revision: "rev-1", body: { snapshot: { data: payload } } })
  assert.deepEqual(firstSnapshots, [[payload, "rev-1"]])
  assert.deepEqual(secondSnapshots, [[payload, "rev-1"]])
  assert.deepEqual(waitingSnapshots, [[payload, "rev-1"]])

  // A later watcher receives the cached snapshot immediately without resending.
  const cachedSnapshots: [unknown, string][] = []
  feed.watch("app_installations", {}, { snapshot: (data, revision) => cachedSnapshots.push([data, revision]) }, null)
  await settle()
  assert.deepEqual(cachedSnapshots, [[payload, "rev-1"]])
  assert.equal(sent.length, 2, "cached snapshot serves later watchers without another watchResources call")
})

test("dp-S3 an in-flight unchanged reply from an earlier knownRevision watch cannot cancel a full-snapshot resend", async () => {
  const events = new Set<(event: KernelEventRecord) => void>()
  const statuses = new Set<(status: KernelLinkStatus) => void>()
  const sent: (readonly KernelResourceWatch[])[] = []
  let releaseFirstWatch!: () => void
  let watchCalls = 0
  const link = {
    watchResources: async (watches: readonly KernelResourceWatch[]) => {
      sent.push(watches)
      watchCalls++
      if (watchCalls === 1) {
        await new Promise<void>(resolve => { releaseFirstWatch = resolve })
      }
      return []
    },
    onEvent: (handler: (event: KernelEventRecord) => void) => { events.add(handler); return () => { events.delete(handler) } },
    onStatus: (listener: (status: KernelLinkStatus) => void) => { statuses.add(listener); return () => { statuses.delete(listener) } },
    status: () => ({ state: "ready" as const, protocol: 1006 }),
  } as unknown as KernelLink
  const emit = (event: object) => { for (const handler of [...events]) handler(event as KernelEventRecord) }

  const feed = startKernelResourceFeed()
  feed.attach(link)

  feed.watch("app_installations", {}, { snapshot: () => {} }, "rev-1")
  await settle()
  assert.equal(sent.length, 1)
  assert.deepEqual(sent[0], [{ resource: "app_installations", params: {}, known_revision: "rev-1" }])

  // Second watcher joins with knownRevision = null while watch #1 is still in flight.
  const secondSnapshots: [unknown, string][] = []
  feed.watch("app_installations", {}, { snapshot: (data, revision) => secondSnapshots.push([data, revision]) }, null)

  // Watch #1's unchanged event arrives BEFORE watch #2 runs send().
  emit({ event: "kernel_resource_changed", resource: "app_installations", params: {}, revision: "rev-1", body: { unchanged: {} } })
  releaseFirstWatch()
  await settle()
  await settle()

  assert.equal(sent.length, 2, "queued full-snapshot watch must still execute after watch #1 settles")
  assert.deepEqual(sent[1], [{ resource: "app_installations", params: {}, known_revision: null }], "stale unchanged event must not restore known_revision before full-snapshot resend")

  const payload = { installations: [{ installation_id: "inst-race" }] }
  emit({ event: "kernel_resource_changed", resource: "app_installations", params: {}, revision: "rev-1", body: { snapshot: { data: payload } } })
  assert.deepEqual(secondSnapshots, [[payload, "rev-1"]])
})

test("startKernelResourceFeed notifies matching watcher.refused when watchResources refuses a watch", async () => {
  const link = {
    watchResources: async (watches: readonly KernelResourceWatch[]) =>
      watches
        .filter(watch => watch.resource === "call_audio")
        .map(watch => ({
          resource: watch.resource,
          params: watch.params,
          code: "call_audio_watch_refused",
          message: "That remote call audio stream is not active.",
        })),
    onEvent: () => () => {},
    onStatus: () => () => {},
    status: () => ({ state: "ready" as const, protocol: 1041 }),
  } as unknown as KernelLink

  const feed = startKernelResourceFeed({ report: () => {} })
  feed.attach(link)

  const refusals: Array<{ readonly code: string; readonly message: string }> = []
  feed.watch(
    "call_audio",
    { call_id: "call-ended", stream_id: "stream-ended" },
    {
      snapshot: () => {},
      refused: refusal => { refusals.push(refusal) },
    },
  )
  await settle()

  assert.deepEqual(refusals, [
    { code: "call_audio_watch_refused", message: "That remote call audio stream is not active." },
  ])
})

/** As the page holds it: the unlock is announced by the shared link, not by the feed. */
const sharedLink = (link: KernelLink) => shareKernelLinks(() => link)("phone" as KernelId)

const lockSnapshotEvent = (locked: boolean, revision: string, enforced = true) => ({
  event: "kernel_resource_changed",
  resource: "device_area",
  params: { area: "lock" },
  revision,
  body: {
    snapshot: {
      data: {
        result: {
          op: "lock",
          lock: {
            pin_configured: true,
            locked,
            chariox_locked: locked,
            shell_locked: false,
            screen_blanked: false,
            failed_attempts: 0,
            enforced_for_client: enforced,
          },
        },
      },
    },
  },
})

test("row 1881: restarting while locked refuses app_installations and other locked watches, then unlocking re-asks for all of them", async () => {
  const events = new Set<(event: KernelEventRecord) => void>()
  const statuses = new Set<(status: KernelLinkStatus) => void>()
  const sent: (readonly KernelResourceWatch[])[] = []
  let locked = true
  const installedApps = {
    installations: [
      { installation_id: "inst-github", app_id: "com.chariox.github", display_name: "GitHub", active_release: { display_name: "GitHub" } },
      { installation_id: "inst-mail", app_id: "com.chariox.mail", display_name: "Mail", active_release: { display_name: "Mail" } },
      { installation_id: "inst-calendar", app_id: "com.chariox.calendar", display_name: "Calendar", active_release: { display_name: "Calendar" } },
      { installation_id: "inst-docs", app_id: "com.chariox.documents", display_name: "Documents", active_release: { display_name: "Documents" } },
      { installation_id: "inst-todo", app_id: "com.chariox.todo", display_name: "Todo", active_release: { display_name: "Todo" } },
      { installation_id: "inst-camera", app_id: "com.chariox.camera", display_name: "Camera", active_release: { display_name: "Camera" } },
      { installation_id: "inst-sheets", app_id: "com.chariox.sheets", display_name: "Sheets", active_release: { display_name: "Sheets" } },
    ],
  }
  const emit = (event: object) => { for (const handler of [...events]) handler(event as KernelEventRecord) }
  const link = {
    watchResources: async (watches: readonly KernelResourceWatch[]) => {
      sent.push(watches)
      if (locked) {
        const refused = watches
          .filter(w => !(w.resource === "device_area" && (w.params as { area?: string }).area === "lock"))
          .map(w => ({ resource: w.resource, params: w.params, code: "device_locked", message: "This device is locked. Enter your PIN to unlock." }))
        queueMicrotask(() => emit(lockSnapshotEvent(true, "lock-1")))
        return refused
      }
      queueMicrotask(() => {
        for (const w of watches) {
          if (w.resource === "app_installations") emit({ event: "kernel_resource_changed", resource: "app_installations", params: {}, revision: "apps-1", body: { snapshot: { data: installedApps } } })
          if (w.resource === "vault_entries") emit({ event: "kernel_resource_changed", resource: "vault_entries", params: {}, revision: "vault-1", body: { snapshot: { data: { credentials: [] } } } })
          if (w.resource === "device_area" && (w.params as { area?: string }).area === "contacts") emit({ event: "kernel_resource_changed", resource: "device_area", params: { area: "contacts" }, revision: "contacts-1", body: { snapshot: { data: { mark: 1 } } } })
        }
      })
      return []
    },
    onEvent: (handler: (event: KernelEventRecord) => void) => { events.add(handler); return () => { events.delete(handler) } },
    onStatus: (listener: (status: KernelLinkStatus) => void) => { statuses.add(listener); return () => { statuses.delete(listener) } },
    status: () => ({ state: "ready" as const, protocol: 1051 }),
  } as unknown as KernelLink

  const feed = startKernelResourceFeed({ report: () => {} })
  feed.attach(sharedLink(link))

  const seenApps: unknown[] = []
  const seenVault: unknown[] = []
  const seenContacts: unknown[] = []
  const refusals: string[] = []
  feed.watch("device_area", { area: "lock" }, { snapshot: () => {} })
  feed.watch("app_installations", {}, { snapshot: data => seenApps.push(data), refused: r => refusals.push(r.code) })
  feed.watch("vault_entries", {}, { snapshot: data => seenVault.push(data) })
  feed.watch("device_area", { area: "contacts" }, { snapshot: data => seenContacts.push(data) })
  await settle()

  // Simulate kernel restart while still locked.
  emit({ event: "transport_resumed", session_id: kernelResourcesSentinel, resumed_from_event_id: null })
  await settle()
  const sendsWhileLocked = sent.length
  assert.deepEqual(seenApps, [], "apps must not be delivered while locked")
  assert.ok(refusals.includes("device_locked"))

  // Unlocking pushes device_area { area: "lock" } with locked: false; the feed must re-ask automatically.
  locked = false
  emit(lockSnapshotEvent(false, "lock-2"))
  await settle()
  await settle()

  assert.equal(sent.length, sendsWhileLocked + 1, "unlock must re-send WatchKernelResources once")
  assert.deepEqual(seenApps, [installedApps], "all installed apps arrive immediately after unlock")
  assert.deepEqual(seenVault, [{ credentials: [] }], "vault_entries arrives immediately after unlock")
  assert.deepEqual(seenContacts, [{ mark: 1 }], "contacts mark arrives immediately after unlock")
})

test("row 1881: locking while connected evicts server watches, and unlocking re-sends the watch set", async () => {
  const { link, sent, emit } = fakeLink()
  const feed = startKernelResourceFeed({ report: () => {} })
  feed.attach(sharedLink(link))
  feed.watch("device_area", { area: "lock" }, { snapshot: () => {} })
  feed.watch("app_installations", {}, { snapshot: () => {} })
  await settle()
  emit(lockSnapshotEvent(false, "lock-1"))
  emit({ event: "kernel_resource_changed", resource: "app_installations", params: {}, revision: "apps-1", body: { snapshot: { data: { installations: [] } } } })
  const beforeLock = sent.length

  // Phone locks (kernel calls evict_locked_resources silently), then unlocks.
  emit(lockSnapshotEvent(true, "lock-2"))
  await settle()
  assert.equal(sent.length, beforeLock, "locking must not resend")

  emit(lockSnapshotEvent(false, "lock-3"))
  await settle()
  assert.equal(sent.length, beforeLock + 1, "unlocking after an enforced lock must re-register evicted watches")
  assert.deepEqual(sent.at(-1), [
    { resource: "device_area", params: { area: "lock" }, known_revision: "lock-3" },
    { resource: "app_installations", params: {}, known_revision: "apps-1" },
  ])
})

test("row 1881: an unlock arriving while a locked watchResources call is in flight still triggers one resend without looping", async () => {
  const events = new Set<(event: KernelEventRecord) => void>()
  const statuses = new Set<(status: KernelLinkStatus) => void>()
  const sent: (readonly KernelResourceWatch[])[] = []
  let releaseFirst!: () => void
  let call = 0
  const link = {
    watchResources: async (watches: readonly KernelResourceWatch[]) => {
      sent.push(watches)
      call++
      if (call === 1) {
        await new Promise<void>(resolve => { releaseFirst = resolve })
        return [{ resource: "app_installations", params: {}, code: "device_locked", message: "Locked" }]
      }
      return []
    },
    onEvent: (handler: (event: KernelEventRecord) => void) => { events.add(handler); return () => { events.delete(handler) } },
    onStatus: (listener: (status: KernelLinkStatus) => void) => { statuses.add(listener); return () => { statuses.delete(listener) } },
    status: () => ({ state: "ready" as const, protocol: 1051 }),
  } as unknown as KernelLink
  const emit = (event: object) => { for (const handler of [...events]) handler(event as KernelEventRecord) }

  const feed = startKernelResourceFeed({ report: () => {} })
  feed.attach(sharedLink(link))
  feed.watch("device_area", { area: "lock" }, { snapshot: () => {} })
  feed.watch("app_installations", {}, { snapshot: () => {} })
  await settle()
  assert.equal(sent.length, 1)

  // Unlock arrives BEFORE watchResources #1 resolves with device_locked.
  emit(lockSnapshotEvent(false, "lock-2"))
  releaseFirst()
  await settle()
  await settle()

  assert.equal(sent.length, 2, "must re-send once after the in-flight locked watch settles")
})

test("row 1881: non-lock refusals and remote-viewer lock changes (enforced_for_client=false) do not cause spurious resends", async () => {
  const events = new Set<(event: KernelEventRecord) => void>()
  const statuses = new Set<(status: KernelLinkStatus) => void>()
  const sent: (readonly KernelResourceWatch[])[] = []
  const link = {
    watchResources: async (watches: readonly KernelResourceWatch[]) => {
      sent.push(watches)
      return watches
        .filter(w => w.resource === "call_audio")
        .map(w => ({ resource: w.resource, params: w.params, code: "call_audio_watch_refused", message: "ended" }))
    },
    onEvent: (handler: (event: KernelEventRecord) => void) => { events.add(handler); return () => { events.delete(handler) } },
    onStatus: (listener: (status: KernelLinkStatus) => void) => { statuses.add(listener); return () => { statuses.delete(listener) } },
    status: () => ({ state: "ready" as const, protocol: 1051 }),
  } as unknown as KernelLink
  const emit = (event: object) => { for (const handler of [...events]) handler(event as KernelEventRecord) }

  const feed = startKernelResourceFeed({ report: () => {} })
  feed.attach(sharedLink(link))
  feed.watch("device_area", { area: "lock" }, { snapshot: () => {} })
  feed.watch("call_audio", { call_id: "c1" }, { snapshot: () => {} })
  await settle()
  assert.equal(sent.length, 1)

  // Remote viewer sees the phone lock and unlock (enforced_for_client: false): no resend.
  emit(lockSnapshotEvent(true, "lock-1", false))
  emit(lockSnapshotEvent(false, "lock-2", false))
  await settle()
  assert.equal(sent.length, 1, "remote viewer with only non-lock refusals must not resend on remote unlock")
})
