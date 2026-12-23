// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"

import { kernelResourcesSentinel, type KernelEventRecord, type KernelLink, type KernelLinkStatus, type KernelResourceWatch } from "../platform/kernel-link.js"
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
