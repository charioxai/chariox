// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { createDataStore, desktopAppsResource, storeCatalogResource, windowResources, type KernelId, type StoredRecord } from "@chariox/terminal-domain"

import { loadWindows } from "./programs/program-windows-chunk.js"
import { memoryResourcePersistence, mount } from "./shell-test-support.js"

// A cold page (no window resource's decoder loaded yet, docs/CLIENT_DATA_PLANE.md 4.6) opens the Store and the Notification center: each
// draws what the last page remembered, and what its machine sent while the decoders loaded, before the machine answers again.
const connected = { state: "ready", protocol: 1040 } as const
const k1 = "k1" as KernelId
const settle = () => act(async () => { await new Promise(resolve => setTimeout(resolve, 35)) })
const publisher = { id: "com.chariox", name: "Chariox", keyId: "prod-1", verified: true }
const app = (appId: string, displayName: string) => ({
  appId, displayName, summary: displayName, category: "Productivity", version: "1.0.0", publisher, runtimeEngine: "node", iconDataUrl: null,
  status: "not_installed" as const, installationId: null, installedVersion: null, generation: null,
})
const catalog = (apps: readonly ReturnType<typeof app>[]) => ({ storeUrl: "https://store.example", generatedAtMs: 1, expiresAtMs: 2, publisher, apps })
const subscriptions = {
  subscriptions: [{
    subscriptionId: "sub-review", roomId: "room-1", target: { kind: "agent", agentId: "agent-1" }, subscriberName: "reviewer",
    source: { sourceId: "src-review", name: "GitHub: review requested", kind: "app_event", kernelId: "k1" }, filter: [], prompt: null, once: false,
    paused: false, fired: 4, lastFiredAtMs: 1, responsibleFor: null, health: "ok",
  }],
  responsibilities: [],
}
const stored = (resource: string, data: unknown): StoredRecord => ({ principal: "person-1", kernel: k1, resource, params: "", data, revision: "r1", fetchedAt: 1, confirmedAt: 1, schema: 1 })

test("a cold page opens the Store and the Notification center with the remembered data and the snapshot sent while their decoders loaded", async t => {
  for (const resource of windowResources) assert.equal(resource.windowDecoder.loaded(), false, `${resource.name}: a cold page`)
  const persistence = memoryResourcePersistence()
  await persistence.write([stored("kernel.store.catalog", catalog([app("com.chariox.todo", "Todo")])), stored("person_subscriptions", subscriptions)].map(record => ({ kind: "put", record })))
  const data = createDataStore({ principal: "person-1", persistence, remembered: await persistence.readAll("person-1") })
  // The windows chunk starts loading with its decoders (as the shell does once idle), and the Store's catalog arrives before they are in.
  const opening = loadWindows()
  data.put(storeCatalogResource, k1, undefined, catalog([app("com.chariox.todo", "Todo"), app("com.chariox.notes", "Notes")]))
  assert.equal(storeCatalogResource.windowDecoder.loaded(), false, "the catalog came while the decoder loaded")
  const shell = await mount(t, { data, persistence })
  // The machine confirms reachability. Hold the window refresh to observe the remembered listing.
  const send = shell.kernel.send.bind(shell.kernel)
  let confirmed = false
  shell.kernel.send = async <T,>(request: Parameters<typeof send>[0]): Promise<T> => {
    if ("Store" in request && !confirmed) {
      confirmed = true
      return { Store: { result: { kind: "listed", store_url: "https://store.example", apps: [] } } } as T
    }
    if ("Store" in request || "ListNotificationSubscriptions" in request) return new Promise<T>(() => {})
    return send<T>(request)
  }
  await act(async () => {
    shell.kernel.setStatus(connected)
    data.put(desktopAppsResource, k1, undefined, [])
  })
  await act(async () => { await opening })
  await shell.click("[data-desktop-builtin='store']")
  assert.ok(shell.doc.querySelector("[data-store-card='com.chariox.todo']"), "the remembered app is in the Store's first frame")
  assert.ok(shell.doc.querySelector("[data-store-card='com.chariox.notes']"), "the app the machine sent during the load is too")

  await shell.click("[data-dock-item='notifications']")
  await shell.click("[data-notification-center] [data-center-tab='subscriptions']")
  const row = shell.doc.querySelector("[data-notification-center] tr[data-select='sub-review']")
  assert.ok(row?.textContent?.includes("reviewer"), "the remembered subscription is listed before its machine answers")
  await settle()
  assert.ok(shell.doc.querySelector("[data-notification-center] tr[data-select='sub-review']"), "and stays")
})
