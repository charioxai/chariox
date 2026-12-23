// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"

import { createStore } from "../store.js"
import { applyDirectory, applyLinkStatus, noKernels, type KernelsState } from "./kernels-store.js"
import { actionPatienceMs, actionSendingMs, whenKernelReady } from "./kernel-action.js"
import { entry, kernelId } from "./test-support.js"

const a = kernelId("a")
const setup = (presence: "online" | "offline" | "unknown" = "unknown") => {
  const kernels = createStore<KernelsState>(applyDirectory(noKernels, [entry("a", { displayName: "Studio", presence })], 0))
  let now = 0
  const pending: { run: () => void; due: number; cancelled: boolean }[] = []
  const schedule = (run: () => void, delayMs: number) => { const timer = { run, due: now + delayMs, cancelled: false }; pending.push(timer); return () => { timer.cancelled = true } }
  const wait = (onSlow?: () => void) => {
    const result: { value?: "ready" | string } = {}
    const done = whenKernelReady(kernels, a, { schedule, ...(onSlow ? { onSlow } : {}) }).then(() => { result.value = "ready" }, error => { result.value = (error as Error).message })
    return { result, done }
  }
  /** Moves the clock and fires what has come due. */
  const at = (ms: number) => { now = ms; for (const timer of pending.splice(0)) if (timer.cancelled) continue; else if (timer.due <= now) timer.run(); else pending.push(timer) }
  return { kernels, wait, at }
}
const flush = async () => { for (let i = 0; i < 10; i++) await Promise.resolve() }

test("an action on a connected machine runs at once", async () => {
  const page = setup()
  page.kernels.update(state => applyLinkStatus(state, a, { state: "ready", protocol: 1 }, 0))
  const { result, done } = page.wait(); await done
  assert.equal(result.value, "ready")
})

test("an action on an unknown or connecting machine waits for the link and then runs once", async () => {
  const page = setup()
  const { result } = page.wait(); await flush()
  assert.equal(result.value, undefined, "nothing happens while the link is not up")
  page.kernels.update(state => applyLinkStatus(state, a, { state: "connecting" }, 100)); await flush()
  assert.equal(result.value, undefined)
  page.kernels.update(state => applyLinkStatus(state, a, { state: "ready", protocol: 1 }, 200)); await flush()
  assert.equal(result.value, "ready")
})

test("'sending' is said only when the wait lasts more than 2 s", async () => {
  const page = setup()
  let slow = 0
  const { result } = page.wait(() => { slow++ }); await flush()
  assert.equal(slow, 0)
  page.at(actionSendingMs - 1); await flush()
  assert.equal(slow, 0, "not yet at 2 s")
  page.at(actionSendingMs); await flush()
  assert.equal(slow, 1, "said once after 2 s")
  assert.equal(result.value, undefined, "still waiting, not failed")
  page.kernels.update(state => applyLinkStatus(state, a, { state: "ready", protocol: 1 }, 2_500)); await flush()
  assert.equal(result.value, "ready")
  page.at(60_000); await flush()
  assert.equal(slow, 1)
})

test("a machine that is certainly offline fails at once with a clear message and is never sent later", async () => {
  const page = setup("offline")
  const { result, done } = page.wait(); await done
  assert.equal(result.value, "Could not reach Studio. Try again when it is back.")
  page.kernels.update(state => applyLinkStatus(state, a, { state: "ready", protocol: 1 }, 5)); await flush()
  assert.equal(result.value, "Could not reach Studio. Try again when it is back.", "the result does not change when the machine returns")
})

test("a waiting action fails when the machine is found offline, and when 30 s pass without a link", async () => {
  const early = setup()
  const first = early.wait(); await flush()
  early.kernels.update(state => applyDirectory(state, [entry("a", { displayName: "Studio", presence: "offline" })], 1_000)); await flush()
  assert.equal(first.result.value, "Could not reach Studio. Try again when it is back.")
  const late = setup()
  const second = late.wait(); await flush()
  late.at(actionPatienceMs); await flush()
  assert.equal(second.result.value, "Could not reach Studio. Try again when it is back.", "30 s without a link is the limit")
})

test("a signed-out machine and one that needs an update give their own words at once", async () => {
  const out = setup("online")
  out.kernels.update(state => applyLinkStatus(state, a, { state: "access-expired", issuer: "cloud" }, 0))
  const first = out.wait(); await first.done
  assert.match(first.result.value!, /Sign in again/)
  const old = setup("online")
  old.kernels.update(state => applyLinkStatus(state, a, { state: "needs-update", protocol: 1 }, 0))
  const second = old.wait(); await second.done
  assert.match(second.result.value!, /Update this machine/)
})

test("a link that stopped being ready inside the 5 s grace still waits: the action is not sent into a down link", async () => {
  const page = setup("online")
  page.kernels.update(state => applyLinkStatus(state, a, { state: "ready", protocol: 1 }, 0))
  page.kernels.update(state => applyLinkStatus(state, a, { state: "reconnecting", reason: "transport disconnected" }, 1_000))
  assert.equal(page.kernels.get().byId[a]?.connectivity.state, "connected", "the dot stays green for the grace")
  const { result } = page.wait(); await flush()
  assert.equal(result.value, undefined, "the display state is not the link: nothing is sent while the link is down")
  page.kernels.update(state => applyLinkStatus(state, a, { state: "ready", protocol: 1 }, 2_000)); await flush()
  assert.equal(result.value, "ready")
})

test("a slow wait inside the grace still says 'Sending…' after 2 s and fails after 30 s", async () => {
  const page = setup("online")
  page.kernels.update(state => applyLinkStatus(state, a, { state: "ready", protocol: 1 }, 0))
  page.kernels.update(state => applyLinkStatus(state, a, { state: "reconnecting", reason: "transport disconnected" }, 1_000))
  let slow = 0
  const { result } = page.wait(() => { slow++ }); await flush()
  page.at(actionSendingMs); await flush()
  assert.equal(slow, 1)
  page.at(actionPatienceMs); await flush()
  assert.equal(result.value, "Could not reach Studio. Try again when it is back.")
})
