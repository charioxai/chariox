// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import type { KernelConnectivity } from "./kernels-store.js"
import { kernelRemovable } from "./kernel-management.js"

// Row 500: an offline kernel can be removed from the Machines window; one that may come back asks first.
const states: readonly [KernelConnectivity, "plain" | "confirm" | null][] = [
  [{ state: "offline" }, "plain"],
  [{ state: "unreachable", reason: "x" }, "plain"],
  [{ state: "access-expired", issuer: "cloud" }, "plain"],
  [{ state: "reconnecting", reason: "x" }, "confirm"],
  [{ state: "connected", protocol: 1 }, null],
  [{ state: "connecting" }, null],
  [{ state: "unknown" }, null],
  [{ state: "needs-update", protocol: 1 }, null],
]

test("an unreachable kernel is removed at once, a reconnecting one asks, a live or unsettled one is not offered", () => {
  for (const [connectivity, expected] of states) assert.equal(kernelRemovable({ connectivity }), expected, connectivity.state)
})

test("a kernel shared with this account is never the person's to remove", () => {
  assert.equal(kernelRemovable({ connectivity: { state: "offline" }, shared: true }), null)
})
