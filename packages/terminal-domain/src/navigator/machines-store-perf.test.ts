// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import type { KernelId } from "../platform/kernel-link.js"
import { applyMachines, carryMachine, machineKernelProtocols, noMachines, type MachinesState } from "./machines-store.js"

test("machineKernelProtocols reuses an empty Map when unknown and carryMachine short-circuits offline checks without spreading carriedOffline", () => {
  assert.equal(
    machineKernelProtocols(noMachines),
    machineKernelProtocols(noMachines),
    "unknown phase should return a shared empty Map reference",
  )

  const state = applyMachines("k1" as KernelId, {
    machines: [],
    offline_machines: [{ machine_id: "m-off", display_name: "Offline Box", last_seen_ms: 1000 }],
  }, noMachines, 2000)

  let carriedReads = 0
  const carriedOffline = new Proxy([{ machineId: "m-other", name: "Other", lastSeenMs: 500, directory: null }], {
    get(target, prop, receiver) {
      if (typeof prop === "string" && /^\d+$/.test(prop)) carriedReads += 1
      return Reflect.get(target, prop, receiver)
    },
  })
  const instrumented: MachinesState = state.phase === "known" ? { ...state, carriedOffline } : state

  const next = carryMachine(instrumented, "m-off", null, 3000)
  assert.equal(next, instrumented)
  assert.equal(carriedReads, 0, `expected 0 carriedOffline element reads when offline matched, got ${carriedReads}`)
})
