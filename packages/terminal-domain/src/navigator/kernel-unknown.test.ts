// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"

import { applyDirectory, applyLinkStatus, advanceConnectivity, connectivityLabel, connectionOfflineAttempts, kernelIsListed, noKernels } from "./kernels-store.js"
import { startNavigator } from "./navigator.js"
import { entry, FakeDirectory, FakeLink, kernelId, manualTimers, settle, snapshot } from "./test-support.js"
import { rememberedStore } from "../data/test-support.js"

const seeded = (id = "a") => applyDirectory(noKernels, [entry(id, { presence: "unknown" })], 1_000)
const state = (kernels: ReturnType<typeof seeded>, id = "a") => kernels.byId[id]!.connectivity.state

test("a remembered kernel nothing was heard from is unknown, listed, and read as checking", () => {
  const kernels = seeded()
  assert.equal(state(kernels), "unknown")
  assert.ok(kernelIsListed(kernels.byId.a!))
  assert.equal(connectivityLabel(kernels.byId.a!.connectivity), "Checking…", "nothing confirmed it, so it is neither green nor red")
})

test("an unknown kernel becomes connecting, offline or connected only from evidence", () => {
  assert.equal(state(applyDirectory(seeded(), [entry("a")], 2_000)), "connecting", "Cloud lists it online")
  assert.equal(state(applyDirectory(seeded(), [entry("a", { presence: "offline" })], 2_000)), "offline", "Cloud says it is offline")
  assert.equal(state(applyDirectory(seeded(), [entry("a", { presence: "unknown" })], 2_000)), "unknown", "an unknown directory answer is no evidence")
  assert.equal(state(applyLinkStatus(seeded(), kernelId("a"), { state: "connecting" }, 2_000)), "connecting", "a link attempt starts")
  assert.equal(state(applyLinkStatus(seeded(), kernelId("a"), { state: "ready", protocol: 1 }, 2_000)), "connected")
})

test("an unknown kernel is never offline before 30 s and 2 failed attempts", () => {
  let kernels = applyLinkStatus(seeded(), kernelId("a"), { state: "reconnecting", reason: "x", attemptFailed: true }, 1_000)
  kernels = advanceConnectivity(kernels, 20_000)
  assert.notEqual(state(kernels), "offline")
  assert.notEqual(state(kernels), "unreachable")
  kernels = applyLinkStatus(kernels, kernelId("a"), { state: "reconnecting", reason: "x", attemptFailed: true }, 21_000)
  assert.equal(kernels.byId.a!.failedAttempts, connectionOfflineAttempts)
  assert.ok(["unreachable", "offline"].includes(state(advanceConnectivity(kernels, 31_001))), "30 s and 2 attempts is the evidence")
})

test("the navigator seeds remembered kernels as unknown until Cloud or a link answers", async () => {
  const directory = new FakeDirectory()
  directory.entries = [entry("a")]
  const timers = manualTimers()
  const data = rememberedStore([{ kernel: entry("a", { presence: "unknown" }), snapshot: snapshot([]), confirmedAt: 1 }])
  const navigator = startNavigator({ directory, openKernelLink: () => new FakeLink(kernelId("a")), now: () => 1_000, schedule: timers.schedule, data })
  try {
    assert.equal(navigator.kernels.get().byId.a!.connectivity.state, "unknown", "first paint, before anything answered")
    await settle()
    assert.notEqual(navigator.kernels.get().byId.a!.connectivity.state, "offline")
  } finally { await navigator.close() }
})
