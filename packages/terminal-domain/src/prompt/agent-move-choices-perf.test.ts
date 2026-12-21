// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"

import { shownKernelIds, type KernelItem, type KernelsState } from "../navigator/kernels-store.js"
import type { KernelId } from "../platform/kernel-link.js"
import { agentMoveChoices } from "./agent-move-choices.js"

const item = (id: string, name: string): KernelItem => ({
  id: id as KernelId,
  name,
  machineName: null,
  issuer: "cloud" as KernelItem["issuer"],
  presence: "online",
  machinePresence: "unknown",
  lastSeenAt: null,
  heartbeatAt: null,
  heardAt: null,
  failedSince: null,
  failedAttempts: 0,
  droppedAt: null,
  connectivity: { state: "connected", protocol: 966 },
  link: { state: "ready", protocol: 966 },
})

test("agentMoveChoices avoids intermediate ids/map arrays when building move rows", () => {
  const kernels: KernelsState = {
    order: ["home", "b3", "b4"] as KernelId[],
    byId: { home: item("home", "Mac"), b3: item("b3", "b3"), b4: item("b4", "b4") },
  }

  const originalMap = Array.prototype.map
  let mapCalls = 0
  Array.prototype.map = function (this: unknown[], ...args: Parameters<typeof originalMap>) {
    mapCalls += 1
    return originalMap.apply(this, args)
  } as typeof Array.prototype.map

  try {
    // Baseline Array.map calls made inside shownKernelIds() itself.
    shownKernelIds(kernels)
    const baselineShownMapCalls = mapCalls

    mapCalls = 0
    const atHome = agentMoveChoices({ kernels, homeKernelId: "home" as KernelId, homeName: "Mac", executesOn: null, provider: "codex", move: null })
    assert.equal(atHome.selected, "home")
    assert.equal(atHome.choices.length, 3)
    assert.ok(mapCalls <= baselineShownMapCalls, `expected <= ${baselineShownMapCalls} Array.map calls, got ${mapCalls}`)

    mapCalls = 0
    const away = agentMoveChoices({ kernels, homeKernelId: "home" as KernelId, homeName: "Mac", executesOn: "b3", provider: "codex", move: null })
    assert.equal(away.selected, "b3")
    assert.equal(away.choices.length, 2)
    assert.equal(mapCalls, 0)
  } finally {
    Array.prototype.map = originalMap
  }
})
