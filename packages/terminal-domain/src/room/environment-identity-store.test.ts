// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"

import type { RoomEnvironmentSnapshot } from "@chariox/kernel-transport/room-environment-requests"
import { RoomEnvironmentIdentityStore } from "./environment-identity-store.js"

const environment: RoomEnvironmentSnapshot = {
  session_id: "session-1", environment_id: "environment-1", runtime_generation: 4,
  lifecycle: "ready", health: [],
  viewport: { css_width: 1280, css_height: 800, device_scale_factor: 1,
    desktop_pixel_width: 1280, desktop_pixel_height: 800, revision: 1, last_actor_id: null },
  actors: [], pointers: [], tabs: [], focused_tab_id: null, actions: [], input_ownership: [],
  pending_input_takeovers: [], event_cursor: 1,
}
const binding = (sliceId: string | null) => ({ RoomEnvironmentSlice: { binding: sliceId
  ? { session_id: environment.session_id, slice_id: sliceId } : null } })
const inventory = (sliceId = "slice-1") => ({ RoomEnvironmentResourceInventory: { inventory: {
  session_id: environment.session_id, environment_id: environment.environment_id,
  slice_id: sliceId, browser_ids: ["browser-1"], profile_ids: ["profile-1"],
} } })
function client(responses: readonly Promise<unknown>[]) {
  let index = 0
  return { async send<T>(): Promise<T> { return await responses[index++] as T } }
}
function deferred() {
  let resolve!: (value: unknown) => void
  const promise = new Promise<unknown>((done) => { resolve = done })
  return { promise, resolve }
}
async function verifiedStore() {
  const store = new RoomEnvironmentIdentityStore()
  await store.refresh(client([Promise.resolve(binding("slice-1")), Promise.resolve(inventory())]), environment, 330)
  assert.equal(store.stateFor(environment, true)?.sliceId, "slice-1")
  return store
}

test("forced refresh retains matching verified identity while both kernel reads are pending", async () => {
  const store = await verifiedStore()
  const before = store.stateFor(environment, true)
  const nextBinding = deferred()
  const nextInventory = deferred()
  const refreshing = store.refresh(client([nextBinding.promise, nextInventory.promise]), environment, 330, { force: true })
  assert.equal(store.stateFor(environment, true), before)
  nextBinding.resolve(binding("slice-1"))
  await Promise.resolve()
  assert.equal(store.stateFor(environment, true), before)
  nextInventory.resolve(inventory())
  await refreshing
  assert.deepEqual(store.stateFor(environment, true), before)
})

test("failed or absent refreshed binding clears the last verified identity", async () => {
  for (const response of [binding(null), { RoomEnvironmentSlice: { binding: { session_id: "foreign", slice_id: "slice-1" } } }]) {
    const store = await verifiedStore()
    await store.refresh(client([Promise.resolve(response)]), environment, 330, { force: true })
    assert.equal(store.stateFor(environment, true), null)
  }
  const store = await verifiedStore()
  await store.refresh({ async send<T>(): Promise<T> { throw new Error("offline") } }, environment, 330, { force: true })
  assert.equal(store.stateFor(environment, true), null)
})

test("changed slice invalidates old identity before the new inventory resolves", async () => {
  const store = await verifiedStore()
  const nextInventory = deferred()
  const refreshing = store.refresh(client([Promise.resolve(binding("slice-2")), nextInventory.promise]), environment, 330, { force: true })
  await Promise.resolve()
  await Promise.resolve()
  assert.equal(store.stateFor(environment, true), null)
  nextInventory.resolve(inventory("slice-2"))
  await refreshing
  assert.equal(store.stateFor(environment, true)?.sliceId, "slice-2")
})

test("old refresh cannot restore identity after protocol downgrade or supersede a newer refresh", async () => {
  const store = await verifiedStore()
  const oldBinding = deferred()
  const refreshing = store.refresh(client([oldBinding.promise, Promise.resolve(inventory())]), environment, 330, { force: true })
  await store.refresh(client([]), environment, 329, { force: true })
  oldBinding.resolve(binding("slice-1"))
  await refreshing
  assert.equal(store.stateFor(environment, true), null)
  const stale = deferred()
  const staleRefresh = store.refresh(client([stale.promise, Promise.resolve(inventory())]), environment, 330, { force: true })
  await store.refresh(client([Promise.resolve(binding("slice-2")), Promise.resolve(inventory("slice-2"))]), environment, 330, { force: true })
  stale.resolve(binding("slice-1"))
  await staleRefresh
  assert.equal(store.stateFor(environment, true)?.sliceId, "slice-2")
})

test("retained identity never authenticates a different environment, generation or disconnected client", async () => {
  const store = await verifiedStore()
  assert.equal(store.stateFor({ ...environment, runtime_generation: 5 }, true), null)
  assert.equal(store.stateFor({ ...environment, environment_id: "environment-2" }, true), null)
  assert.equal(store.stateFor(environment, false), null)
})
