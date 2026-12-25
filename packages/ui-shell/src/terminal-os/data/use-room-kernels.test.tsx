// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "../test-dom.js"
;(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"
import type { KernelId, Navigator } from "@chariox/terminal-domain"
import { useRoomKernelState } from "./use-room-kernels.js"

test("useRoomKernelState tracks room kernel reachability, download capability, remote agent kernel, and ignores unrelated kernel churn", async t => {
  const k1 = "k1" as KernelId
  const k2 = "k2" as KernelId
  const k3 = "k3" as KernelId
  const listeners = new Set<() => void>()
  const k1Entry = { id: k1, name: "home", connectivity: { state: "connected" as const, protocol: 1100 } }
  let k2Entry: { id: KernelId; name: string; connectivity: { state: "connected"; protocol: number } | { state: "offline" } } = {
    id: k2,
    name: "worker",
    connectivity: { state: "connected", protocol: 1100 },
  }
  let k3Entry = { id: k3, name: "unrelated", connectivity: { state: "connected" as const, protocol: 1100 } }

  const navigator = {
    kernels: {
      get: () => ({
        order: [k1, k2, k3],
        byId: { [k1]: k1Entry, [k2]: k2Entry, [k3]: k3Entry },
      }),
      subscribe: (fn: () => void) => { listeners.add(fn); return () => listeners.delete(fn) },
    },
  } as unknown as Navigator

  const remotes: readonly KernelId[] = [k2]
  let renders = 0
  let latest: ReturnType<typeof useRoomKernelState> | null = null
  function Probe() {
    renders += 1
    latest = useRoomKernelState(navigator, k1, remotes)
    return null
  }
  const host = document.createElement("div")
  document.body.append(host)
  const root = createRoot(host)
  t.after(async () => {
    await act(async () => { root.unmount() })
    host.remove()
  })

  await act(async () => { root.render(<Probe />) })
  assert.equal(renders, 1)
  assert.equal(latest!.connected, true)
  assert.equal(latest!.speaksBrowserDownloads, true)
  assert.deepEqual(latest!.remoteKernel({ runsOnKernelId: k2 }), { name: "worker", reachable: true })
  assert.equal(latest!.remoteKernel({ runsOnKernelId: k1 }), null)

  // Unrelated kernel k3 heartbeat does not re-render.
  k3Entry = { ...k3Entry }
  await act(async () => { for (const fn of listeners) fn() })
  assert.equal(renders, 1)

  // Remote kernel k2 going offline updates remoteKernel().reachable.
  k2Entry = { id: k2, name: "worker", connectivity: { state: "offline" } }
  await act(async () => { for (const fn of listeners) fn() })
  assert.equal(renders, 2)
  assert.deepEqual(latest!.remoteKernel({ runsOnKernelId: k2 }), { name: "worker", reachable: false })
})
