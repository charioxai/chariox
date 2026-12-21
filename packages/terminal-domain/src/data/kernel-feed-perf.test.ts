// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"

import { type KernelEventRecord, type KernelLink, type KernelLinkStatus, type KernelResourceWatch } from "../platform/kernel-link.js"
import { feedKey, startKernelResourceFeed } from "./kernel-feed.js"

test("feedKey fast-paths empty and single-key params without Object.keys and stays canonical for multi-key params", () => {
  const originalKeys = Object.keys
  let keysCalls = 0
  Object.keys = ((target: object) => {
    keysCalls += 1
    return originalKeys(target)
  }) as typeof Object.keys
  try {
    assert.equal(feedKey("vault_entries", {}), '["vault_entries",[]]')
    assert.equal(feedKey("app_installations", { session_id: "r1" }), '["app_installations",[["session_id","r1"]]]')
    assert.equal(keysCalls, 0, "empty and single-key params should avoid Object.keys array allocation")
  } finally {
    Object.keys = originalKeys
  }
  assert.equal(feedKey("room_files", { b: 2, a: 1 }), feedKey("room_files", { a: 1, b: 2 }))
  assert.equal(feedKey("room_files", { b: 2, a: 1 }), '["room_files",[["a",1],["b",2]]]')
})

test("kernel feed single-watcher fast path preserves push-time snapshot when watcher adds another watcher", async () => {
  const events = new Set<(event: KernelEventRecord) => void>()
  const link = {
    watchResources: async (_watches: readonly KernelResourceWatch[]) => [],
    onEvent: (handler: (event: KernelEventRecord) => void) => { events.add(handler); return () => { events.delete(handler) } },
    onStatus: () => () => {},
    status: (): KernelLinkStatus => ({ state: "ready", protocol: 1006 }),
  } as unknown as KernelLink
  const feed = startKernelResourceFeed()
  feed.attach(link)

  const seenFirst: string[] = []
  const seenSecond: string[] = []
  let added = false
  feed.watch("vault_entries", {}, {
    snapshot: (_data, revision) => {
      seenFirst.push(revision)
      if (!added) {
        added = true
        // Adding a second watcher inside snapshot immediately replays cached entry.data once (revision r1),
        // and must NOT receive a duplicate delivery from the currently-running single-watcher loop.
        feed.watch("vault_entries", {}, { snapshot: (_d, rev) => seenSecond.push(rev) })
      }
    },
  })
  for (const handler of events) {
    handler({ event: "kernel_resource_changed", resource: "vault_entries", params: {}, revision: "r1", body: { snapshot: { data: { ok: true } } } } as unknown as KernelEventRecord)
  }
  assert.deepEqual(seenFirst, ["r1"])
  assert.deepEqual(seenSecond, ["r1"])
})
