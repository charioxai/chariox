// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Warm-cache Slice 4: Settings > External agent access renders remembered grants on Frame 1,
// isolates sign-out / screen lock / machine switch, handles already-revoked grants quietly,
// freezes reorder while pointer is down, and marks offline remembered grants stale.
import "./test-dom.js"
;(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"
import {
  createDataStore,
  decodeWindowResources,
  deviceLockResource,
  kernelAccessGrantsResource,
  type DeviceLockState,
  type ExternalAgentAccessGrantRecord,
  type KernelAccessGrantsService,
  type KernelId,
  type OutlineKernel,
} from "@chariox/terminal-domain"
import { DataProvider } from "./data/data-context.js"
import { SettingsAgentAccess } from "./settings-agent-access.js"

await decodeWindowResources()

const k1 = "k-access-1" as KernelId
const k2 = "k-access-2" as KernelId
const flush = () => act(async () => { await new Promise(done => setTimeout(done, 20)) })

const kernelOf = (id: KernelId, name: string, connected = true): OutlineKernel => ({
  id,
  name,
  connectivity: connected ? { state: "connected", protocol: 1138 } : { state: "offline" },
  projects: [],
  rooms: [],
} as unknown as OutlineKernel)

const grantOf = (grantId: string, holderExecutable: string, holderPid: number): ExternalAgentAccessGrantRecord => ({
  grantId,
  holderExecutable,
  holderHarness: null,
  holderPid,
  term: "until_holder_exits",
  expiresAtMs: null,
  covered: [],
})

const lockOf = (locked: boolean): DeviceLockState => ({
  pin_configured: true,
  locked,
  chariox_locked: locked,
  shell_locked: false,
  screen_blanked: false,
  auto_lock_secs: 300,
  failed_attempts: 0,
  retry_after_ms: 0,
  enforced_for_client: true,
})

test("warm-cache slice 4: SettingsAgentAccess paints warm grants on frame 1, holds reorder on pointerdown, drops already-gone grant quietly, shows stale offline, and isolates lock/sign-out/machine switch", async t => {
  const store = createDataStore({ principal: "user-a", persistence: null })
  const g1 = grantOf("g-1", "/usr/bin/codex", 101)
  const g2 = grantOf("g-2", "/usr/bin/claude", 202)
  let stallList = false
  let failList = false
  let revokeAlreadyGone = false
  let currentGrants: readonly ExternalAgentAccessGrantRecord[] = [g1, g2]

  const service: KernelAccessGrantsService = {
    async list(id) {
      if (id === k2) return new Promise(() => {})
      if (failList) throw new Error("machine offline")
      if (stallList) return new Promise(() => {})
      return currentGrants
    },
    async revoke(_id, grantId) {
      if (revokeAlreadyGone) throw new Error("Grant not found — already revoked")
      currentGrants = grantId === null ? [] : currentGrants.filter(g => g.grantId !== grantId)
    },
  }

  const el = document.createElement("div")
  document.body.append(el)
  const root = createRoot(el)
  t.after(async () => { store.close(); await act(async () => root.unmount()); el.remove() })

  const grantIds = () => [...el.querySelectorAll("[data-agent-access-grant]")].map(n => n.getAttribute("data-agent-access-grant"))

  // 1. Cold open populates DataStore; unmount, stall reads, reopen -> Frame 1 renders both grants with NO loading sentence!
  await act(async () => root.render(
    <DataProvider store={store}>
      <SettingsAgentAccess kernels={[kernelOf(k1, "studio")]} access={service} pollMs={0} />
    </DataProvider>,
  ))
  await flush()
  assert.deepEqual(grantIds(), ["g-1", "g-2"])

  await act(async () => root.render(<DataProvider store={store}><div /></DataProvider>))
  stallList = true
  await act(async () => root.render(
    <DataProvider store={store}>
      <SettingsAgentAccess kernels={[kernelOf(k1, "studio")]} access={service} pollMs={0} />
    </DataProvider>,
  ))
  assert.equal(el.querySelector("[data-agent-access-loading]"), null, "warm reopen never flashes loading placeholder")
  assert.deepEqual(grantIds(), ["g-1", "g-2"], "warm reopen paints grants on Frame 1")

  // 2. Condition 3: pointerdown freezes rows during quiet DataStore refresh; pointerup applies cleanly!
  const g3 = grantOf("g-3", "/usr/bin/gemini", 303)
  const section = el.querySelector<HTMLElement>("[data-agent-access]")!
  await act(async () => { section.dispatchEvent(new window.Event("pointerdown", { bubbles: true })) })
  await act(async () => { store.put(kernelAccessGrantsResource, k1, undefined, [g1, g2, g3]) })
  assert.deepEqual(grantIds(), ["g-1", "g-2"], "rows stay frozen while finger is down")
  await act(async () => { section.dispatchEvent(new window.Event("pointerup", { bubbles: true })) })
  assert.deepEqual(grantIds(), ["g-1", "g-2", "g-3"], "queued update applies cleanly after pointer lifts")

  // 3. Condition 2: revoking a grant already revoked elsewhere removes it quietly with NO error banner!
  revokeAlreadyGone = true
  await act(async () => {
    el.querySelector<HTMLButtonElement>("[data-agent-access-grant='g-2'] [data-agent-access-revoke]")!.click()
  })
  await flush()
  assert.deepEqual(grantIds(), ["g-1", "g-3"], "already-gone grant evicted cleanly")
  assert.doesNotMatch(el.textContent ?? "", /Could not revoke/, "no error in the person's face for an already-gone grant")
  revokeAlreadyGone = false

  // 4. Condition 4: offline keeps known grants readable with explicit stale indicator!
  failList = true
  await act(async () => root.render(
    <DataProvider store={store}>
      <SettingsAgentAccess kernels={[kernelOf(k1, "studio", false)]} access={service} pollMs={0} />
    </DataProvider>,
  ))
  await flush()
  assert.deepEqual(grantIds(), ["g-1", "g-3"], "offline keeps known grants readable")
  assert.ok(el.querySelector("[data-agent-access-stale='true']"), "offline shows explicit stale note instead of pretending to be fresh")
  failList = false

  // 5. Condition 1a: switching machines never flashes k1's grants for k2!
  await act(async () => root.render(
    <DataProvider store={store}>
      <SettingsAgentAccess kernels={[kernelOf(k2, "workstation")]} access={service} pollMs={0} />
    </DataProvider>,
  ))
  assert.deepEqual(grantIds(), [], "switching machines never flashes previous machine's grants")

  // 6. Condition 1b: screen lock hides cached grants synchronously; unlock restores cleanly!
  await act(async () => root.render(
    <DataProvider store={store}>
      <SettingsAgentAccess kernels={[kernelOf(k1, "studio")]} access={service} pollMs={0} />
    </DataProvider>,
  ))
  assert.deepEqual(grantIds(), ["g-1", "g-3"])
  await act(async () => { store.put(deviceLockResource, k1, undefined, lockOf(true)) })
  assert.deepEqual(grantIds(), [], "screen lock hides cached grants synchronously")
  await act(async () => { store.put(deviceLockResource, k1, undefined, lockOf(false)) })
  assert.deepEqual(grantIds(), ["g-1", "g-3"])

  // 7. Direct principal switch (user-a -> user-b) clears A's grants and reloads B's grants without getting stuck retired!
  stallList = false
  await act(async () => { await store.settlePrincipal("user-b") })
  await flush()
  assert.deepEqual(grantIds(), ["g-1", "g-2"], "direct principal switch resumes grant reads for replacement principal")

  // 8. Condition 1c: sign-out/purge clears cached grants synchronously!
  await act(async () => { await store.purge() })
  assert.deepEqual(grantIds(), [], "sign-out/purge clears cached grants synchronously")
})

test("row 3236: SettingsAgentAccess caches an in-flight read that resolves after unmount so reopening starts warm, while fencing sign-out", async t => {
  const store = createDataStore({ principal: "user-early-access", persistence: null })
  let releaseFirst: ((grants: readonly ExternalAgentAccessGrantRecord[]) => void) | null = null
  let stallNext = false
  const service: KernelAccessGrantsService = {
    list(_id) {
      if (stallNext) return new Promise(() => {})
      return new Promise(resolve => { releaseFirst = resolve })
    },
    async revoke() {},
  }
  const el = document.createElement("div")
  document.body.append(el)
  const root = createRoot(el)
  t.after(async () => { store.close(); await act(async () => root.unmount()); el.remove() })

  // Mount, then unmount before first list() resolves.
  await act(async () => root.render(
    <DataProvider store={store}>
      <SettingsAgentAccess kernels={[kernelOf(k1, "studio")]} access={service} pollMs={0} />
    </DataProvider>,
  ))
  assert.ok(el.querySelector("[data-agent-access-loading]"), "initial cold load shows loading row")
  assert.ok(releaseFirst, "list() started")
  await act(async () => root.render(<DataProvider store={store}><div /></DataProvider>))

  // First read resolves after unmount; reopening with stalled reads must start warm on Frame 1 (empty list = loaded!).
  stallNext = true
  await act(async () => {
    releaseFirst!([])
    await Promise.resolve()
    await Promise.resolve()
  })
  await act(async () => root.render(
    <DataProvider store={store}>
      <SettingsAgentAccess kernels={[kernelOf(k1, "studio")]} access={service} pollMs={0} />
    </DataProvider>,
  ))
  assert.equal(el.querySelector("[data-agent-access-loading]"), null, "reopen must not flash loading after in-flight read finished")
  assert.ok(el.querySelector("[data-agent-access-empty]"), "reopen paints remembered empty access list on Frame 1")

  // Sign-out/purge fences any in-flight read from leaking into the next principal.
  const store2 = createDataStore({ principal: "user-retire-access", persistence: null })
  t.after(() => store2.close())
  let releaseRetired: ((grants: readonly ExternalAgentAccessGrantRecord[]) => void) | null = null
  const service2: KernelAccessGrantsService = {
    list() { return new Promise(resolve => { releaseRetired = resolve }) },
    async revoke() {},
  }
  await act(async () => root.render(
    <DataProvider store={store2}>
      <SettingsAgentAccess kernels={[kernelOf(k1, "studio")]} access={service2} pollMs={0} />
    </DataProvider>,
  ))
  assert.ok(releaseRetired)
  await act(async () => { await store2.purge() })
  await act(async () => {
    releaseRetired!([grantOf("leaked", "/usr/bin/codex", 999)])
    await Promise.resolve()
  })
  assert.equal(store2.view(kernelAccessGrantsResource, k1, undefined).state, "never-loaded", "retired store must reject late access read")
})

test("row 3236: slow SettingsAgentAccess read from an earlier mount cannot overwrite a newer mount's list", async t => {
  const store = createDataStore({ principal: "user-seq-access", persistence: null })
  let calls = 0
  let releaseSlowFirst: ((grants: readonly ExternalAgentAccessGrantRecord[]) => void) | null = null
  const service: KernelAccessGrantsService = {
    list() {
      calls += 1
      if (calls === 1) return new Promise(resolve => { releaseSlowFirst = resolve })
      return Promise.resolve([grantOf("g-new", "/usr/bin/codex", 100)])
    },
    async revoke() {},
  }
  const el = document.createElement("div")
  document.body.append(el)
  const root = createRoot(el)
  t.after(async () => { store.close(); await act(async () => root.unmount()); el.remove() })

  // 1. Open Settings -> slow read #1 starts.
  await act(async () => root.render(
    <DataProvider store={store}>
      <SettingsAgentAccess kernels={[kernelOf(k1, "studio")]} access={service} pollMs={0} />
    </DataProvider>,
  ))
  assert.ok(releaseSlowFirst, "slow read #1 started")

  // 2. Close Settings, then reopen -> fast read #2 resolves with newer grant.
  await act(async () => root.render(<DataProvider store={store}><div /></DataProvider>))
  await act(async () => root.render(
    <DataProvider store={store}>
      <SettingsAgentAccess kernels={[kernelOf(k1, "studio")]} access={service} pollMs={0} />
    </DataProvider>,
  ))
  await act(async () => { await Promise.resolve(); await Promise.resolve() })
  assert.deepEqual(
    [...el.querySelectorAll("[data-agent-access-grant]")].map(node => node.getAttribute("data-agent-access-grant")),
    ["g-new"],
    "second mount shows newer grant",
  )

  // 3. Slow read #1 from the closed mount resolves late with stale grant -> must be dropped.
  await act(async () => {
    releaseSlowFirst!([grantOf("g-old", "/usr/bin/claude", 99)])
    await Promise.resolve()
    await Promise.resolve()
  })
  assert.deepEqual(
    [...el.querySelectorAll("[data-agent-access-grant]")].map(node => node.getAttribute("data-agent-access-grant")),
    ["g-new"],
    "stale read from closed mount must not overwrite newer mount's list",
  )
})
