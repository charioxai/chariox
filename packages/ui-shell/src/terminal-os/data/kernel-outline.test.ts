// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import type { KernelId, OutlineKernel } from "@chariox/terminal-domain"
import { answeringKernelIds, loadingRoomListKernels } from "./kernel-outline.js"

function outlineKernel(
  id: string,
  connectivity: OutlineKernel["connectivity"],
  roomListState: OutlineKernel["roomList"]["state"],
): OutlineKernel {
  return {
    id: id as KernelId,
    name: id,
    connectivity,
    roomList: { state: roomListState },
  } as unknown as OutlineKernel
}

test("answeringKernelIds selects only connected machines", () => {
  const kernels = [
    outlineKernel("k1", { state: "connected", protocol: 1100 }, "ready"),
    outlineKernel("k2", { state: "connecting" }, "loading"),
    outlineKernel("k3", { state: "offline" }, "loading"),
    outlineKernel("k4", { state: "connected", protocol: 1100 }, "loading"),
  ]
  assert.equal(answeringKernelIds(kernels), "k1\nk4")
})

test("loadingRoomListKernels selects loading room lists on unknown, connecting, and connected machines only", () => {
  const kernels = [
    outlineKernel("k1", { state: "connected", protocol: 1100 }, "ready"),
    outlineKernel("k2", { state: "connecting" }, "loading"),
    outlineKernel("k3", { state: "unknown" }, "loading"),
    outlineKernel("k4", { state: "connected", protocol: 1100 }, "loading"),
    outlineKernel("k5", { state: "offline" }, "loading"),
    outlineKernel("k6", { state: "unreachable", reason: "down" }, "loading"),
  ]
  assert.deepEqual([...loadingRoomListKernels(kernels)], ["k2", "k3", "k4"])
})
