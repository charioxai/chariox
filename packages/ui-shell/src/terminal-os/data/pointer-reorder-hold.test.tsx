// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "../test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"
import {
  createDataStore,
  decodeWindowResources,
  deviceLockResource,
  kernelAccessGrantsResource,
  type ExternalAgentAccessGrantRecord,
  type KernelAccessGrantsService,
  type KernelId,
  type OutlineKernel,
} from "@chariox/terminal-domain"
import { DataProvider } from "./data-context.js"
import { watchWindowPointerRelease } from "./pointer-reorder-hold.js"
import { useAgentAccess } from "./use-agent-access.js"

Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true })
await decodeWindowResources()

function makeKernel(id: KernelId, name: string): OutlineKernel {
  return {
    id,
    name,
    machineId: id,
    machineName: name,
    connectivity: { state: "connected", reason: null },
    availability: { listed: true, reachable: true, reason: null },
    capabilities: { accessGrants: true },
  } as unknown as OutlineKernel
}

function makeGrant(id: string, name: string): ExternalAgentAccessGrantRecord {
  return {
    grantId: id,
    holderPid: 100,
    holderExecutable: name,
    holderHarness: null,
    term: "until_holder_exits",
    expiresAtMs: null,
    covered: [],
  }
}

test("watchWindowPointerRelease fires on window pointerup, pointercancel, and blur (never sticks when pointer leaves list)", () => {
  let releases = 0
  const stop1 = watchWindowPointerRelease(() => { releases += 1 })
  window.dispatchEvent(new window.Event("pointerup"))
  assert.equal(releases, 1)
  window.dispatchEvent(new window.Event("pointerup"))
  assert.equal(releases, 1, "must auto-clean after first release")
  stop1()

  const stop2 = watchWindowPointerRelease(() => { releases += 1 })
  window.dispatchEvent(new window.Event("pointercancel"))
  assert.equal(releases, 2)
  stop2()

  const stop3 = watchWindowPointerRelease(() => { releases += 1 })
  window.dispatchEvent(new window.Event("blur"))
  assert.equal(releases, 3)
  stop3()

  const stop4 = watchWindowPointerRelease(() => { releases += 1 })
  stop4()
  window.dispatchEvent(new window.Event("pointerup"))
  assert.equal(releases, 3, "explicit cleanup must prevent release callback")
})

test("useAgentAccess drops a locked kernel's grants immediately even while another kernel stays unlocked and pointer is held, and releases hold on window pointerup", async t => {
  const store = createDataStore({ principal: "user-a", persistence: null })
  const k1 = "k1" as KernelId
  const k2 = "k2" as KernelId
  const kernels = [makeKernel(k1, "Mac"), makeKernel(k2, "Linux")]
  store.put(kernelAccessGrantsResource, k1, undefined, [makeGrant("g1", "Mac Agent")])
  store.put(kernelAccessGrantsResource, k2, undefined, [makeGrant("g2", "Linux Agent")])
  const access: KernelAccessGrantsService = {
    list: async (id: KernelId) => store.view(kernelAccessGrantsResource, id, undefined).state === "data"
      ? (store.view(kernelAccessGrantsResource, id, undefined) as { state: "data"; data: readonly ExternalAgentAccessGrantRecord[] }).data
      : [],
    revoke: async () => {},
  } as unknown as KernelAccessGrantsService

  let latest: ReturnType<typeof useAgentAccess> | null = null
  function Probe() {
    latest = useAgentAccess(kernels, access, 0)
    return null
  }

  const host = document.createElement("div")
  document.body.append(host)
  const root = createRoot(host)
  t.after(async () => {
    await act(async () => root.unmount())
    host.remove()
  })

  await act(async () => {
    root.render(<DataProvider store={store}><Probe /></DataProvider>)
  })
  assert.deepEqual(latest!.grants.map(g => g.grantId), ["g1", "g2"])

  // Hold pointer inside list -> K1 locks while K2 stays unlocked -> K1's grant MUST disappear immediately!
  await act(async () => { latest!.holdReorder(true) })
  await act(async () => {
    store.put(deviceLockResource, k1, undefined, {
      pin_configured: true,
      locked: true,
      chariox_locked: true,
      shell_locked: false,
      screen_blanked: false,
      auto_lock_secs: 300,
      failed_attempts: 0,
      retry_after_ms: 0,
      enforced_for_client: true,
    })
  })
  assert.deepEqual(
    latest!.grants.map(g => g.grantId),
    ["g2"],
    "locked kernel's grants must vanish immediately even when another kernel stays unlocked and holdReorder is true",
  )

  // Window-level pointerup (e.g. released outside list) releases hold so live updates resume
  await act(async () => {
    window.dispatchEvent(new window.Event("pointerup"))
  })
  await act(async () => {
    store.put(kernelAccessGrantsResource, k2, undefined, [makeGrant("g3", "New Linux Agent")])
  })
  assert.deepEqual(latest!.grants.map(g => g.grantId), ["g3"], "window pointerup must release hold so live updates apply")
})
