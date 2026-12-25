// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import type { KernelId, KernelsState } from "@chariox/terminal-domain"
import { newRoomKernelConnected, newRoomMachineChoices } from "./new-room-machines.js"

const k1 = "k1" as KernelId
const k2 = "k2" as KernelId

const kernels: KernelsState = {
  order: [k1, k2],
  byId: {
    [k1]: {
      id: k1,
      name: "studio",
      machineId: "m1",
      availability: { listed: true, shown: true, machineUp: true },
      connectivity: { state: "connected", protocol: 1100 },
      link: { state: "ready", protocol: 1100 },
    },
    [k2]: {
      id: k2,
      name: "attic",
      machineId: "m2",
      availability: { listed: false, shown: true, machineUp: true },
      connectivity: { state: "needs-update", protocol: 100 },
      link: { state: "ready", protocol: 100 },
    },
  },
} as unknown as KernelsState

test("newRoomMachineChoices marks unoffered shown machines as disabled with connectivity detail", () => {
  const choices = newRoomMachineChoices(kernels, [k1])
  assert.equal(choices.length, 2)
  assert.deepEqual(choices[0], { value: k1, label: "studio", icon: "desktop" })
  assert.equal(choices[1]!.value, k2)
  assert.equal(choices[1]!.disabled, true)
  assert.ok(typeof choices[1]!.detail === "string" && choices[1]!.detail.length > 0)
})

test("newRoomKernelConnected reports true only for connected kernels", () => {
  assert.equal(newRoomKernelConnected(kernels, k1), true)
  assert.equal(newRoomKernelConnected(kernels, k2), false)
  assert.equal(newRoomKernelConnected(kernels, "missing"), false)
})
