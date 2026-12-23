// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { createDataStore, persistBatchMs } from "../data/store.js"
import { filesFolderSyncsResource } from "../data/files-resources.js"
import { flushPromises, manualTime, memoryPersistence } from "../data/test-support.js"
import { createStore } from "../store.js"
import type { KernelId } from "../platform/kernel-link.js"
import type { FolderSync } from "./api.js"
import { FakeKernel } from "./fake-kernel.testing.js"
import { KernelFilesModel } from "./kernel-files.js"
import { FilesRegistry } from "./registry.js"

const k1 = "kernel-1" as KernelId

test("folderSyncs create, list, pause, resume, remove and trash refresh target peers by machine name", async () => {
  const kernel = new FakeKernel()
  kernel.put("/home/alice/Notes/Roadmap (conflict, MacBook Pro, 2026-12-15 04-39-44).md", "conflict")
  const data = createDataStore({ principal: null, persistence: null })
  const files = new KernelFilesModel(k1, kernel.send, { watch: () => () => {}, visible: () => false, data })
  try {
    await files.refreshFolderSyncs()
    assert.deepEqual(files.folderSyncs.get(), [])

    const created = await files.createFolderSync({
      name: "Notes",
      path: "/home/alice/Notes",
      machines: [{ machine: "MacBook Pro", path: "/Users/alice/Notes" }],
    })
    assert.equal(created.state, "synced")
    assert.equal(created.machineCount, 2)
    assert.equal(created.peers[0]?.machine, "MacBook Pro")
    assert.equal(files.folderSyncs.get().length, 1)
    assert.equal(data.view(filesFolderSyncsResource, k1, undefined).state, "data")

    // Trashing a file inside a synced folder refreshes folder syncs automatically
    const listsBefore = kernel.requests.filter(req => "ListFolderSyncs" in req).length
    await files.trash(["/home/alice/Notes/Roadmap (conflict, MacBook Pro, 2026-12-15 04-39-44).md"])
    await new Promise(resolve => setTimeout(resolve, 10))
    const listsAfter = kernel.requests.filter(req => "ListFolderSyncs" in req).length
    assert.ok(listsAfter > listsBefore, "trashing inside a synced folder should refresh folder sync status")

    const paused = await files.setFolderSyncPaused(created.syncId, true)
    assert.equal(paused.state, "paused")
    assert.equal(paused.paused, true)

    const resumed = await files.setFolderSyncPaused(created.syncId, false)
    assert.equal(resumed.state, "synced")
    assert.equal(resumed.paused, false)

    const removed = await files.removeFolderSync(created.syncId)
    assert.equal(removed, created.syncId)
    assert.deepEqual(files.folderSyncs.get(), [])
  } finally {
    files.close()
  }
})

test("filesFolderSyncsResource sanitizes both wire feed payloads and persisted records and survives reload", async () => {
  const wirePayload = {
    syncs: [{
      sync_id: "fsync-1",
      name: "Notes",
      path: "/home/alice/Notes",
      state: "conflict",
      paused: false,
      machine_count: 2,
      peers: [{ machine: "MacBook Pro", path: "/Users/alice/Notes", state: "conflict", last_synced_ms: 1_797_300_000_000, error: null }],
      conflicts: ["Roadmap (conflict, MacBook Pro, 2026-12-15 04-39-44).md"],
      pending_files: 0,
      last_synced_ms: 1_797_300_000_000,
    }],
  }
  const fromWire = filesFolderSyncsResource.sanitize(wirePayload)
  assert.ok(fromWire && fromWire.length === 1)
  assert.equal(fromWire[0]!.syncId, "fsync-1")
  assert.equal(fromWire[0]!.state, "conflict")
  assert.deepEqual(filesFolderSyncsResource.sanitize(fromWire), fromWire, "remembered record round-trips unchanged")

  const time = manualTime()
  const disk = memoryPersistence()
  const before = createDataStore({ principal: "user-1", persistence: disk.persistence, ...time })
  before.put(filesFolderSyncsResource, k1, undefined, fromWire)
  time.advance(persistBatchMs)
  await flushPromises()

  const after = createDataStore({
    principal: "user-1",
    persistence: disk.persistence,
    remembered: await disk.persistence.readAll("user-1"),
  })
  const remembered = after.view(filesFolderSyncsResource, k1, undefined)
  assert.equal(remembered.state, "data")
  assert.deepEqual(remembered.data, fromWire)
})

test("FilesRegistry subscribes to folder_syncs kernel feed and receives transitions after settled states without polling", async () => {
  const kernel = new FakeKernel()
  const data = createDataStore({ principal: null, persistence: null })
  const deliveries: Array<(syncs: readonly FolderSync[]) => void> = []
  let unsubscribed = false
  const registry = new FilesRegistry({
    kernels: createStore({ order: [], byId: {} }),
    requestKernel: (_id, req) => kernel.send(req),
    watchKernelResource: ((_kernelId, resource, _params, _wireParams, deliver) => {
      if (resource === filesFolderSyncsResource) {
        deliveries.push((syncs: readonly FolderSync[]) => {
          data.put(filesFolderSyncsResource, k1, undefined, syncs)
          ;(deliver as (value: readonly FolderSync[]) => void)(syncs)
        })
      }
      return () => { unsubscribed = true }
    }) as NonNullable<ConstructorParameters<typeof FilesRegistry>[0]["watchKernelResource"]>,
  }, { data, watch: () => () => {} })

  const files = registry.forKernel(k1)
  assert.equal(deliveries.length, 1, "FilesRegistry must subscribe to filesFolderSyncsResource on the kernel feed")
  const push = deliveries[0]!

  const baseSync: FolderSync = {
    syncId: "fsync-live",
    name: "Notes",
    path: "/home/alice/Notes",
    state: "synced",
    paused: false,
    machineCount: 2,
    peers: [{ machine: "MacBook Pro", path: "/Users/alice/Notes", state: "synced", lastSyncedMs: 1_797_300_000_000, error: null }],
    conflicts: [],
    pendingFiles: 0,
    lastSyncedMs: 1_797_300_000_000,
  }
  push([baseSync])
  assert.equal(files.folderSyncs.get()[0]?.state, "synced")

  // Transition out of settled "synced" state -> "offline" -> "conflict" -> "synced" with zero polling
  const requestsBefore = kernel.requests.length
  push([{ ...baseSync, state: "offline", peers: [{ ...baseSync.peers[0]!, state: "offline" }] }])
  assert.equal(files.folderSyncs.get()[0]?.state, "offline")

  push([{ ...baseSync, state: "conflict", conflicts: ["Roadmap (conflict, MacBook Pro, 2026-12-15 04-39-44).md"] }])
  assert.equal(files.folderSyncs.get()[0]?.state, "conflict")
  assert.equal(files.folderSyncs.get()[0]?.conflicts.length, 1)

  push([baseSync])
  assert.equal(files.folderSyncs.get()[0]?.state, "synced")
  assert.equal(files.folderSyncs.get()[0]?.conflicts.length, 0)
  assert.equal(kernel.requests.length, requestsBefore, "live feed transitions must not poll")

  registry.close()
  assert.equal(unsubscribed, true)
})
