// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"

import { PERSON_DOC_RESOURCE, type PersonDocEntry } from "@chariox/kernel-client/person-doc"

import { createDataStore } from "../data/store.js"
import { flushPromises, manualTime } from "../data/test-support.js"
import type { KernelId } from "../platform/kernel-link.js"
import { memoryPersonAssetStore } from "../platform/person-asset-store.js"
import { memoryPersonDocPersistence, type PersonDocPersistence } from "../platform/person-doc-persistence.js"
import { editPauseMs, type PersonDocKernels } from "./person-doc-carrier.js"
import { startPersonDocClient } from "./person-doc-client.js"
import { FakePersonDocKernel, fakePersonDocKernels } from "./fake-person-doc-kernel.testing.js"
import { markPersonDocDeviceOnly, newPersonDocCopy, writePersonDoc } from "./person-doc-copy.js"
import { personDocResource } from "./person-doc-resource.js"

const id = (value: string) => value as KernelId
const valueOf = (entry: PersonDocEntry) => entry.op === "set" ? entry.value : null
let replicas = 0
const noUrls = { create: () => "blob:none", revoke: () => {} }
const nextReplica = () => (++replicas).toString(16).padStart(16, "0")

function device(time: ReturnType<typeof manualTime>, kernels: PersonDocKernels, persistence: PersonDocPersistence = memoryPersonDocPersistence(), principal = "person-1") {
  const data = createDataStore({ principal, persistence: null })
  const painted: (string | undefined)[] = []
  const reports: string[] = []
  const client = startPersonDocClient({ data, resource: personDocResource, persistence, assets: memoryPersonAssetStore(), objectUrls: noUrls, kernels, replica: nextReplica, now: time.now, schedule: time.schedule, report: message => reports.push(message), onResolved: document => painted.push(document.appearance.active) })
  const active = () => { const view = data.view(personDocResource, null, undefined); return view.state === "data" ? view.data.appearance.active : undefined }
  return { client, data, painted, reports, active, persistence }
}

/** Lets the 300 ms edit pause pass and every sync it starts finish. */
async function settle(time: ReturnType<typeof manualTime>) {
  await flushPromises()
  time.advance(editPauseMs)
  await flushPromises()
}

test("B2 a theme set on one client reaches a second client through the kernel, and both kernels end with the same entries", async () => {
  const time = manualTime()
  const b3 = new FakePersonDocKernel(id("b3")), guest = new FakePersonDocKernel(id("guest"))
  const first = device(time, fakePersonDocKernels([b3, guest]).port)
  const second = device(time, fakePersonDocKernels([b3]).port)
  await flushPromises()
  await first.client.set([{ path: "appearance.active", value: "nord" }])
  assert.equal(first.active(), "nord", "the record Settings reads changes at once")
  assert.equal(first.painted.at(-1), "nord", "the shell is told at once")
  assert.equal(b3.held.length, 0, "the kernels hear of it only after the edit pause")
  await settle(time)
  assert.deepEqual(b3.held.map(item => item.entry.path), ["appearance.active"])
  assert.equal(second.active(), "nord", "b3's resource moved and the second client synced it")
  assert.equal(second.painted.at(-1), "nord")
  assert.equal(await b3.hash(), await guest.hash(), "both kernels hold the same document")
})

test("B2 each kernel has its own cursor: a sync sends only what that kernel has not had, and never what came from it", async () => {
  const time = manualTime()
  const b3 = new FakePersonDocKernel(id("b3")), guest = new FakePersonDocKernel(id("guest"))
  const client = device(time, fakePersonDocKernels([b3, guest]).port)
  await flushPromises()
  assert.deepEqual(b3.requests, [{ after: 0, entries: [] }] as unknown, "on connect: nothing to send, everything to read")
  await client.client.set([{ path: "appearance.active", value: "nord" }])
  await settle(time)
  await client.client.set([{ path: "appearance.overrides.nord.accent", value: "#00ff00" }])
  await settle(time)
  assert.deepEqual(b3.requests.slice(1).map(request => [request.after, request.entries.map(entry => entry.path)]), [[0, ["appearance.active"]], [1, ["appearance.overrides.nord.accent"]]] as unknown)
  // An agent on b3 changes the accent: it comes to this client and goes on to guest, never back to b3.
  const agentEntry = { path: "appearance.overrides.nord.accent", op: "set", value: "#ff0000", stamp: { ms: time.now() + 5, n: 0, r: "abcdefabcdefabcd" }, by: "helper" } as const
  b3.write([agentEntry])
  await flushPromises()
  assert.equal(client.client.resolved()?.appearance.overrides.nord?.accent, "#ff0000")
  await settle(time)
  assert.ok(!b3.requests.flatMap(request => request.entries).some(entry => entry.by === "helper"), "what came from b3 is not sent back to it")
  assert.ok(guest.requests.some(request => request.entries.some(entry => entry.by === "helper")), "it is carried on to guest")
  assert.equal(await b3.hash(), await guest.hash())
})

test("B2 a kernel that answers not_owner is sent none of the person's entries and is not synced again on this page; the person's own kernel still is", async () => {
  const time = manualTime()
  // An earlier page left entries in this browser's copy that no kernel has had yet.
  const persistence = memoryPersonDocPersistence()
  const earlier = device(time, fakePersonDocKernels([]).port, persistence)
  await flushPromises()
  await earlier.client.set([{ path: "appearance.active", value: "dracula" }, { path: "layout.desktop.panelFilters", value: { machines: ["machine-a"], projects: ["project-a"], rooms: ["room-b"] } }])
  earlier.client.close()
  const shared = new FakePersonDocKernel(id("shared")), own = new FakePersonDocKernel(id("own"))
  shared.owner = false
  const client = device(time, fakePersonDocKernels([shared, own]).port, persistence)
  await flushPromises()
  await client.client.set([{ path: "appearance.active", value: "nord" }])
  await settle(time)
  time.advance(60_000)
  await flushPromises()
  assert.deepEqual(shared.requests, [{ after: 0, entries: [] }] as unknown, "the shared kernel was asked once, with none of the person's entries")
  assert.equal(shared.held.length, 0)
  assert.deepEqual(own.held.map(item => item.entry.path).sort(), ["appearance.active", "appearance.active", "layout.desktop.panelFilters"])
  assert.deepEqual(own.requests[0], { after: 0, entries: [] }, "first contact with a kernel sends no entries")
  assert.equal(client.client.resolved()?.appearance.active, "nord")
  assert.ok(client.reports.some(report => report.includes("not the person's")), "the reason is logged, not shown")
})

test("B3 a kernel below protocol 1024 (the person's files), or one that reports none, is not synced", async () => {
  const time = manualTime()
  for (const protocol of [1023, null]) {
    const old = new FakePersonDocKernel(id("old"))
    const client = device(time, fakePersonDocKernels([old], protocol).port)
    await flushPromises()
    await client.client.set([{ path: "appearance.active", value: "nord" }])
    await settle(time)
    assert.equal(old.requests.length, 0, `protocol ${protocol}`)
    client.client.close()
  }
})

test("B2 a failed sync keeps the copy, is logged and is tried again; a kernel that lost its copy gets it again", async () => {
  const time = manualTime()
  const b3 = new FakePersonDocKernel(id("b3"))
  const kernels = fakePersonDocKernels([b3])
  const client = device(time, kernels.port)
  await flushPromises()
  b3.failNext = true
  await client.client.set([{ path: "appearance.active", value: "gruvbox" }])
  await settle(time)
  assert.equal(b3.held.length, 0)
  assert.equal(client.active(), "gruvbox", "the copy keeps the edit")
  assert.ok(client.reports.some(report => report.includes("was not synced")))
  time.advance(1_000)
  await flushPromises()
  assert.deepEqual(b3.held.map(item => valueOf(item.entry)), ["gruvbox"], "the retry brought it")
  b3.reset()
  kernels.set(id("b3"), "down")
  kernels.set(id("b3"), 1024)
  await flushPromises()
  assert.deepEqual(b3.held.map(item => valueOf(item.entry)), ["gruvbox"], "a reset kernel got this copy's entries again")
})

test("B2 two tabs share one copy: writes in the same millisecond get different stamps, and each tab shows the other's", async () => {
  const time = manualTime()
  const persistence = memoryPersonDocPersistence()
  const kernels = fakePersonDocKernels([]).port
  const left = device(time, kernels, persistence), right = device(time, kernels, persistence)
  await flushPromises()
  await Promise.all([left.client.set([{ path: "appearance.active", value: "nord" }]), right.client.set([{ path: "appearance.active", value: "dracula" }])])
  const copy = await persistence.read("person-1")
  const stamps = copy!.entries.map(item => `${item.entry.stamp.ms}.${item.entry.stamp.n}.${item.entry.stamp.r}`)
  assert.equal(new Set(stamps).size, 2)
  assert.equal(new Set(copy!.entries.map(item => item.entry.stamp.r)).size, 1, "one replica per copy")
})

test("B2 the data layer's person_doc resource is the kernel's person_doc feed", () => {
  assert.equal(personDocResource.feed, PERSON_DOC_RESOURCE)
})

test("B2 the copy belongs to the signed-in person: another person's copy is never shown", async () => {
  const time = manualTime()
  const persistence = memoryPersonDocPersistence()
  const kernels = fakePersonDocKernels([]).port
  const first = device(time, kernels, persistence, "person-1")
  await flushPromises()
  await first.client.set([{ path: "appearance.active", value: "nord" }])
  const other = device(time, kernels, persistence, "person-2")
  await flushPromises()
  assert.equal(other.client.resolved()?.appearance.active, undefined)
  assert.equal(other.active(), undefined)
  await first.data.settlePrincipal("person-2")
  await flushPromises()
  assert.equal(first.client.resolved()?.appearance.active, undefined, "a switch shows the new person's copy")
})

test("B2-8 an agent's preview on a kernel is handed on with that kernel, ends as null, and is never written to the copy", async () => {
  const time = manualTime()
  const b3 = new FakePersonDocKernel(id("b3"))
  const kernels = fakePersonDocKernels([b3])
  const previews: [string, unknown][] = []
  const data = createDataStore({ principal: "person-1", persistence: null })
  const persistence = memoryPersonDocPersistence()
  const client = startPersonDocClient({ data, resource: personDocResource, persistence, assets: memoryPersonAssetStore(), objectUrls: noUrls, kernels: kernels.port, replica: nextReplica, now: time.now, schedule: time.schedule, report: () => {}, onPreview: (kernel, preview) => previews.push([kernel, preview]) })
  await flushPromises()
  assert.deepEqual(previews, [["b3", null]], "the resource on connect: nothing shown")
  const preview = { tokens: { accent: "#ff0000" }, seconds: 20, ends_at_ms: 1_000_000, by: "painter" }
  b3.show(preview)
  await settle(time)
  assert.deepEqual(previews.at(-1), ["b3", preview])
  assert.equal(b3.requests.length, 1, "a preview is not a change of the document: no sync")
  b3.show(null)
  assert.deepEqual(previews.at(-1), ["b3", null])
  b3.show(preview)
  kernels.set(id("b3"), "down")
  assert.deepEqual(previews.at(-1), ["b3", null], "a kernel that goes takes its preview with it")
  assert.deepEqual((await persistence.read("person-1"))?.sequence ?? 0, 0, "nothing was written")
  client.close()
})

test("B3 the record Settings reads names the layout fields this client keeps to itself; a stored record from before them is not taken", async () => {
  const time = manualTime()
  const client = device(time, fakePersonDocKernels([]).port)
  await flushPromises()
  const marked = () => { const view = client.data.view(personDocResource, null, undefined); return view.state === "data" ? view.data.deviceOnly : undefined }
  assert.deepEqual(marked(), [])
  await client.client.deviceOnly("layout.desktop.panelWidth", true)
  assert.deepEqual(marked(), ["layout.desktop.panelWidth"])
  await client.client.resetLook(() => [])
  assert.deepEqual(marked(), [], "Reset look clears the layer")
  const stored = { themes: {}, appearance: { overrides: {} }, layout: { desktop: { dock: { apps: {} } }, phone: { dock: { apps: {} } } } }
  assert.equal(personDocResource.sanitize(stored), undefined)
  assert.deepEqual(personDocResource.sanitize({ ...stored, deviceOnly: ["layout.phone.panelPinned"] })?.deviceOnly, ["layout.phone.panelPinned"])
})

test("B3 a person's own theme keeps its token values in the record: `tokens` is the document's own key, not a secret-shaped field", async () => {
  const time = manualTime()
  const client = device(time, fakePersonDocKernels([]).port)
  await flushPromises()
  await client.client.set([{ path: "themes.harbour.name", value: "Harbour" }, { path: "themes.harbour.base", value: "light" }, { path: "themes.harbour.tokens.global.accent", value: "#2f7d78" }, { path: "themes.harbour.tokens.services.panes.keyword", value: "#1f3a3f" }])
  const view = client.data.view(personDocResource, null, undefined)
  assert.deepEqual(view.state === "data" ? view.data.themes.harbour : undefined, { name: "Harbour", base: "light", assets: { fonts: {}, cursors: {}, tiles: {} }, tokens: { global: { accent: "#2f7d78" }, services: { panes: { keyword: "#1f3a3f" } } } })
  const stored = { themes: { harbour: { name: "Harbour", tokens: { global: { accent: "#2f7d78" }, services: {} } } }, appearance: { overrides: {} }, layout: { desktop: { dock: { apps: {} } }, phone: { dock: { apps: {} } } }, deviceOnly: [] }
  assert.deepEqual(personDocResource.sanitize(stored)?.themes.harbour?.tokens.global, { accent: "#2f7d78" }, "and so does a remembered record")
  const withScalar = { themes: { api_key: "SECRET-SCALAR", count: 7, harbour: { name: "Harbour", tokens: { global: { accent: "#2f7d78" }, services: {} } } }, appearance: { overrides: {} }, layout: { desktop: { dock: { apps: {} } }, phone: { dock: { apps: {} } } }, deviceOnly: [] }
  const cleaned = personDocResource.sanitize(withScalar)
  assert.ok(cleaned && !("api_key" in cleaned.themes) && !("count" in cleaned.themes), "non-record entries on themes are dropped")
  assert.deepEqual(cleaned.themes.harbour?.tokens.global, { accent: "#2f7d78" }, "valid theme records remain")
})

test("row 2368: SyncPersonDoc stops retrying on device_locked and resumes when unlock is announced (including unlock overtaking an in-flight refusal)", async () => {
  const time = manualTime()
  const kernelId = id("phone")
  let calls = 0
  let locked = true
  let pendingRefuse: (() => void) | null = null
  const unlockListeners = new Set<() => void>()
  const reports: string[] = []
  const kernels = {
    ready: () => new Map([[kernelId, 1100]]),
    onChange: () => () => {},
    watch: () => () => {},
    onUnlock: (_k: ReturnType<typeof id>, listener: () => void) => {
      unlockListeners.add(listener)
      return () => { unlockListeners.delete(listener) }
    },
    send: async () => {
      calls += 1
      if (locked) {
        const err = new Error("screen locked") as Error & { code?: string }
        err.code = "device_locked"
        throw err
      }
      if (pendingRefuse) {
        await new Promise<void>(resolve => { const release = pendingRefuse!; pendingRefuse = () => { release(); resolve() } })
        const err = new Error("stale screen locked") as Error & { code?: string }
        err.code = "device_locked"
        throw err
      }
      return { PersonDocSynced: { sequence: 1, entries: [], missing: [] } }
    },
  }
  const data = createDataStore({ principal: "person-1", persistence: null })
  const client = startPersonDocClient({
    data,
    resource: personDocResource,
    persistence: memoryPersonDocPersistence(),
    assets: memoryPersonAssetStore(),
    objectUrls: noUrls,
    kernels,
    replica: nextReplica,
    now: time.now,
    schedule: time.schedule,
    report: msg => reports.push(msg),
  })
  await flushPromises()
  assert.equal(calls, 1, "initial SyncPersonDoc tried once on connect")
  // Advance 65 seconds while locked: must NOT retry on device_locked!
  time.advance(65_000)
  await flushPromises()
  assert.equal(calls, 1, "no SyncPersonDoc retries fire while device_locked")
  assert.equal(reports.length, 0, "device_locked refusal is quiet while locked")

  // Local edit while locked must not fire a request either
  await client.set([{ path: "appearance.active", value: "nord" }])
  time.advance(5_000)
  await flushPromises()
  assert.equal(calls, 1, "local edit defers SyncPersonDoc while locked")

  // Unlock resumes sync immediately (and then sends the edited entry)
  locked = false
  for (const listener of unlockListeners) listener()
  await flushPromises()
  time.advance(1_000)
  await flushPromises()
  assert.ok(calls >= 2, "unlock resumes SyncPersonDoc")

  // Unlock overtaking an in-flight stale device_locked refusal still triggers a fresh sync
  const beforeRace = calls
  let releaseStale = () => {}
  pendingRefuse = () => { releaseStale() }
  await client.set([{ path: "appearance.active", value: "dracula" }])
  time.advance(500)
  await flushPromises()
  assert.equal(calls, beforeRace + 1, "in-flight request started")
  for (const listener of unlockListeners) listener()
  const finish = pendingRefuse
  pendingRefuse = null
  finish()
  await flushPromises()
  assert.equal(calls, beforeRace + 2, "unlock arriving while device_locked refusal is in flight immediately retries once settled")
  client.close()
})

for (const order of ["kernel-first", "store-first"] as const) {
  test(`row 3061 (${order}): second opening never flashes non-deviceOnly dock order or stale kernel look and never overwrites unsent local edits`, async () => {
    const time = manualTime()
    const kernelId = id("local")
    const kernel = new FakePersonDocKernel(kernelId)
    // Kernel holds older look ("catppuccin-mocha"), remote panel width ("compact"), and remote dock position (terminal="y").
    const remoteSeed = writePersonDoc(newPersonDocCopy("person-1", "aaaaaaaaaaaaaaaa"), [
      { path: "appearance.active", value: "catppuccin-mocha" },
      { path: "layout.desktop.panelWidth", value: "compact" },
      { path: "layout.desktop.dock.apps.terminal.position", value: "y" },
    ], 100)
    kernel.handle({ SyncPersonDoc: { after: 0, entries: remoteSeed.entries.map(item => item.entry) } })

    // This browser's stored copy has deviceOnly overrides for dock order (terminal="b") and panelWidth ("expanded"),
    // plus an unsent newer local look edit ("nord", t=200 > 100).
    const basePersistence = memoryPersonDocPersistence()
    let localCopy = writePersonDoc(newPersonDocCopy("person-1", "bbbbbbbbbbbbbbbb"), [
      { path: "appearance.active", value: "nord" },
      { path: "layout.desktop.panelWidth", value: "expanded" },
      { path: "layout.desktop.dock.apps.terminal.position", value: "b" },
    ], 200)
    localCopy = markPersonDocDeviceOnly(localCopy, "layout.desktop.panelWidth", true)
    localCopy = markPersonDocDeviceOnly(localCopy, "layout.desktop.dock", true)
    await basePersistence.update("person-1", () => localCopy)

    let releaseRead!: () => void
    const readGate = new Promise<void>(resolve => { releaseRead = resolve })
    let releaseKernel!: () => void
    const kernelGate = new Promise<void>(resolve => { releaseKernel = resolve })

    const gatedPersistence: PersonDocPersistence = {
      ...basePersistence,
      read: async owner => {
        if (order === "kernel-first") await readGate
        return basePersistence.read(owner)
      },
    }
    const baseKernels = fakePersonDocKernels([kernel]).port
    const gatedKernels: PersonDocKernels = {
      ...baseKernels,
      send: async (k, request) => {
        if (order === "store-first") await kernelGate
        return baseKernels.send(k, request)
      },
    }

    const data = createDataStore({ principal: "person-1", persistence: null })
    const seenLooks: (string | undefined)[] = []
    const seenPanelWidths: unknown[] = []
    const seenTerminalPos: (string | undefined)[] = []
    const client = startPersonDocClient({
      data,
      resource: personDocResource,
      persistence: gatedPersistence,
      assets: memoryPersonAssetStore(),
      objectUrls: noUrls,
      kernels: gatedKernels,
      replica: nextReplica,
      now: time.now,
      schedule: time.schedule,
      onResolved: doc => {
        seenLooks.push(doc.appearance.active)
        seenPanelWidths.push(doc.layout.desktop.panelWidth)
        seenTerminalPos.push(doc.layout.desktop.dock.apps.terminal?.position)
      },
    })

    await flushPromises()
    if (order === "kernel-first") {
      // While IndexedDB read is pending, kernel's stale look and remote dock order must NOT paint.
      assert.deepEqual(seenLooks, [], "must not paint stale kernel look before stored copy is read")
      assert.deepEqual(seenPanelWidths, [], "must not paint non-deviceOnly panelWidth before stored copy is read")
      assert.deepEqual(seenTerminalPos, [], "must not paint non-deviceOnly dock position before stored copy is read")
      releaseRead()
    } else {
      assert.deepEqual(seenLooks, ["nord"])
      assert.deepEqual(seenPanelWidths, ["expanded"])
      assert.deepEqual(seenTerminalPos, ["b"])
      releaseKernel()
    }

    await client.initialSync
    await settle(time)

    assert.ok(seenLooks.length >= 1, "resolved at least once")
    assert.ok(seenLooks.every(v => v === "nord"), `never flashed stale kernel look; saw ${JSON.stringify(seenLooks)}`)
    assert.ok(seenPanelWidths.every(v => v === "expanded"), `never flashed remote panelWidth; saw ${JSON.stringify(seenPanelWidths)}`)
    assert.ok(seenTerminalPos.every(v => v === "b"), `never flashed remote dock order; saw ${JSON.stringify(seenTerminalPos)}`)
    assert.ok(kernel.held.some(({ entry }) => entry.path === "appearance.active" && valueOf(entry) === "nord"), "unsent local look edit reached the kernel without being overwritten")
    client.close()
  })
}
