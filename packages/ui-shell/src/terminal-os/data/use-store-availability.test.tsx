// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "../test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"
import type { KernelId, OutlineKernel } from "@chariox/terminal-domain"
import { memoryStorage } from "../shell-test-support.js"
import { useReachableStores } from "./use-store-availability.js"

function machine(id: string, state: "connected" | "reconnecting" | "offline" = "connected"): OutlineKernel {
  return {
    id: id as KernelId,
    name: "Personal phone",
    shared: false,
    connectivity: { state, protocol: 1041 },
    projects: [],
  } as unknown as OutlineKernel
}

const settle = () => act(async () => { await new Promise(resolve => setTimeout(resolve, 40)) })

test("row 1567: Store icon stays visible on reload before listStoreApps settles and never vanishes on transient RPC failure or reconnect", async t => {
  const storage = memoryStorage()
  const principal = "user-1"
  const k1 = machine("phone-1", "connected")

  let mode: "ok" | "throw" | "unconfigured" = "ok"
  let gate: Promise<void> | null = null
  const navigator = {
    onMissedEvents: () => () => {},
    requestKernel: async () => {
      if (gate) await gate
      if (mode === "throw") throw new Error("Timed out")
      if (mode === "unconfigured") {
        return { Store: { result: { kind: "not_configured", message: "No store configured" } } }
      }
      return { Store: { result: { kind: "listed", store_url: "https://store.example", apps: [] } } }
    },
  } as never

  const host = document.createElement("div")
  document.body.appendChild(host)
  const root = createRoot(host)
  t.after(async () => { await act(async () => root.unmount()); host.remove() })

  let latest: readonly OutlineKernel[] = []
  function Harness({ machines }: { readonly machines: readonly OutlineKernel[] }) {
    latest = useReachableStores(navigator, machines, storage, principal)
    return <span data-store-count={String(latest.length)} />
  }

  // 1. First load discovers the reachable store and remembers it.
  await act(async () => { root.render(<Harness machines={[k1]} />) })
  await settle()
  assert.equal(latest.length, 1, "store becomes available once catalog answers")

  // 2. Transient reconnect must NOT drop Store availability (otherwise 7 icons after Store shift).
  await act(async () => { root.render(<Harness machines={[machine("phone-1", "reconnecting")]} />) })
  assert.equal(latest.length, 1, "transient reconnect keeps Store icon in place")

  // 3. Reconnecting when listStoreApps transiently fails must NOT remove Store availability.
  mode = "throw"
  await act(async () => { root.render(<Harness machines={[machine("phone-1", "connected")]} />) })
  await settle()
  assert.equal(latest.length, 1, "transient listStoreApps failure keeps Store icon in place")

  // 4. Reload (fresh mount) shows Store on the very first frame before listStoreApps returns.
  await act(async () => root.unmount())
  let releaseGate!: () => void
  gate = new Promise<void>(resolve => { releaseGate = resolve })
  mode = "ok"
  const root2 = createRoot(host)
  t.after(async () => { await act(async () => root2.unmount()) })
  await act(async () => { root2.render(<Harness machines={[k1]} />) })
  assert.equal(latest.length, 1, "fresh page load shows Store immediately from remembered state before RPC resolves")
  releaseGate()
  await settle()
  assert.equal(latest.length, 1)

  // 5. Authoritative unconfigured store response removes Store cleanly.
  mode = "unconfigured"
  await act(async () => { root2.render(<Harness machines={[machine("phone-1", "reconnecting")]} />) })
  await act(async () => { root2.render(<Harness machines={[machine("phone-1", "connected")]} />) })
  await settle()
  assert.equal(latest.length, 0, "authoritative unconfigured store hides Store")
})
