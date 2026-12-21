// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"

import { advanceConnectivity, applyDirectory, applyKernelPresence, applyLinkStatus, applyMachinePresence, kernelConnectivity, kernelPresenceValue, noKernels } from "./kernels-store.js"
import { applyMachines, noMachines } from "./machines-store.js"
import { entry, kernelId } from "./test-support.js"

// Row 630: one derivation for every kernel dot and for the agents. First-hand (this client's own link) beats second-hand (the
// directory flag, age-checked against the heartbeat stamp; then the machine list).
const machineListSays = (state: ReturnType<typeof applyDirectory>, presence: "online" | "reconnecting", now: number) => {
  // The list names the machine's live kernels: here every kernel of the page runs on it.
  const machines = applyMachines(kernelId("other"), { machines: [{ machine_id: "m1", presence, kernels: state.order.map(kernel_id => ({ kernel_id })) }], offline_machines: [] }, noMachines, now)
  return applyMachinePresence(state, machines)
}
const withMachine = (id: string, overrides = {}) => entry(id, { machineId: "m1", ...overrides })

test("a link that failed repeatedly is Offline, whatever the machine list says of the machine", () => {
  let state = applyDirectory(noKernels, [withMachine("a")], 1_000)
  state = applyLinkStatus(state, kernelId("a"), { state: "reconnecting", reason: "x", attemptFailed: true }, 1_000)
  state = applyLinkStatus(state, kernelId("a"), { state: "reconnecting", reason: "x", attemptFailed: true }, 2_000)
  state = advanceConnectivity(state, 40_000)
  state = machineListSays(state, "reconnecting", 40_000)
  assert.equal(state.byId.a!.connectivity.state, "unreachable")
  assert.equal(kernelConnectivity(state.byId.a!).state, "unreachable", "the dot is red, not Reconnecting for ten minutes")
  assert.equal(kernelPresenceValue(state.byId.a!).state, "offline", "and the agents agree with the dot")
})

test("with no verdict of its own, a kernel on a machine the list calls Reconnecting is still Reconnecting", () => {
  let state = applyDirectory(noKernels, [withMachine("a", { presence: "offline" })], 1_000)
  state = machineListSays(state, "reconnecting", 1_000)
  assert.equal(kernelConnectivity(state.byId.a!).state, "reconnecting")
  assert.equal(kernelPresenceValue(state.byId.a!).state, "degraded", "the agents say the same as the dot")
})

test("a link that is ready wins over the directory and the machine list", () => {
  const now = 10 * 24 * 3_600_000
  let state = machineListSays(applyDirectory(noKernels, [withMachine("a", { presence: "offline" })], now), "reconnecting", now)
  state = applyLinkStatus(state, kernelId("a"), { state: "ready", protocol: 1000 }, now)
  assert.equal(kernelConnectivity(state.byId.a!).state, "connected")
})

test("the presence seam: an event of kernel presence writes the same fields as the directory, and the dots and agents follow", () => {
  let state = applyDirectory(noKernels, [entry("a")], 1_000)
  state = applyLinkStatus(state, kernelId("a"), { state: "ready", protocol: 1000 }, 1_000)
  state = applyKernelPresence(state, { kernelId: kernelId("a"), state: "offline", since: 5_000 }, 5_000)
  assert.equal(state.byId.a!.presence, "offline")
  assert.equal(state.byId.a!.heartbeatAt, 5_000)
  assert.equal(applyKernelPresence(state, { kernelId: kernelId("missing"), state: "online", since: 1 }, 6_000), state, "an unknown kernel changes nothing")
})

test("a first link attempt that has not answered or failed is no verdict: the machine list still speaks", () => {
  let state = applyDirectory(noKernels, [withMachine("a")], 1_000)
  state = machineListSays(state, "reconnecting", 1_000)
  state = applyLinkStatus(state, kernelId("a"), { state: "connecting" }, 1_500)
  assert.equal(kernelConnectivity(state.byId.a!).state, "reconnecting", "a cold page connecting to a dropped machine keeps Reconnecting, never a steady green")
  state = applyLinkStatus(state, kernelId("a"), { state: "reconnecting", reason: "x", attemptFailed: true }, 2_000)
  state = applyLinkStatus(state, kernelId("a"), { state: "reconnecting", reason: "x", attemptFailed: true }, 3_000)
  state = advanceConnectivity(state, 40_000)
  assert.equal(kernelConnectivity(state.byId.a!).state, "unreachable", "failed attempts are a verdict")
})

test("a machine the list calls Online does not hide a link that failed repeatedly: Not reachable within the existing windows", () => {
  let state = applyDirectory(noKernels, [withMachine("a", { presence: "offline" })], 1_000)
  state = machineListSays(state, "online", 1_000)
  assert.equal(kernelConnectivity(state.byId.a!).state, "reconnecting", "with no verdict of its own, the list that calls the machine online still speaks")
  state = applyLinkStatus(state, kernelId("a"), { state: "reconnecting", reason: "x", attemptFailed: true }, 2_000)
  state = applyLinkStatus(state, kernelId("a"), { state: "reconnecting", reason: "x", attemptFailed: true }, 3_000)
  state = advanceConnectivity(state, 40_000)
  state = machineListSays(state, "online", 40_000)
  assert.equal(kernelConnectivity(state.byId.a!).state, "offline", "after 30 s and 2 failed attempts")
  assert.equal(kernelPresenceValue(state.byId.a!).state, "offline", "and the agents agree")
})

test("ROW680 advanceConnectivity never reverts an offline or unreachable kernel back to reconnecting on a failed attempt or elapsed grace", () => {
  let offline = applyDirectory(noKernels, [entry("a", { presence: "offline" })], 1_000)
  offline = applyLinkStatus(offline, kernelId("a"), { state: "connecting" }, 1_000)
  offline = applyLinkStatus(offline, kernelId("a"), { state: "unreachable", reason: "retired" }, 1_000)
  for (const now of [4_000, 8_000, 11_000, 31_000, 61_000]) {
    offline = advanceConnectivity(offline, now)
    assert.equal(offline.byId.a!.connectivity.state, "offline", `offline stays offline at t=${now}`)
    assert.equal(kernelPresenceValue(offline.byId.a!).state, "offline")
  }
  let unreachable = applyDirectory(noKernels, [entry("b", { presence: "online" })], 1_000)
  unreachable = applyLinkStatus(unreachable, kernelId("b"), { state: "reconnecting", reason: "lost", attemptFailed: true }, 1_000)
  unreachable = applyLinkStatus(unreachable, kernelId("b"), { state: "reconnecting", reason: "lost", attemptFailed: true }, 2_000)
  unreachable = advanceConnectivity(unreachable, 35_000)
  assert.equal(unreachable.byId.b!.connectivity.state, "unreachable")
  unreachable = applyLinkStatus(unreachable, kernelId("b"), { state: "reconnecting", reason: "This device is offline.", networkOffline: true }, 36_000)
  assert.equal(unreachable.byId.b!.connectivity.state, "unreachable", "settled unreachable never reverts to reconnecting")
})
