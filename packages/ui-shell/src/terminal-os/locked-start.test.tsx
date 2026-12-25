// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// A locked device's page: its first answer brings the lock, so the desk is never on screen before the lock screen.
import "./test-dom.js"
import assert from "node:assert/strict"
import test, { type TestContext } from "node:test"
import { deviceLockResource, type KernelEntry } from "@chariox/terminal-domain"
import { act } from "@testing-library/react"

import { FakeKernel, id, mount } from "./shell-test-support.js"
import { outOfReach } from "./out-of-reach.js"

const phone = id("phone-1")
const lockState = (locked: boolean) => ({
  pin_configured: true, locked, chariox_locked: locked, shell_locked: false, screen_blanked: false,
  auto_lock_secs: 300, failed_attempts: 0, enforced_for_client: true, do_not_disturb: false,
})
const settle = () => act(async () => { await new Promise(resolve => setTimeout(resolve, 25)) })
const lockScreen = (doc: Document) => doc.querySelector<HTMLElement>("[data-device-lock-screen]")

async function page(t: TestContext, screenLock: unknown, beforeStart?: (doc: Document) => void) {
  const kernel = new FakeKernel(phone)
  const entries: KernelEntry[] = [{ kernelId: phone, displayName: "Phone", machineId: "phone", machineName: "phone", issuer: "kernel", presence: "online" }]
  const shell = await mount(t, { kernels: [kernel], entries, compact: true, localKernelId: phone, screenLock, ...(beforeStart ? { beforeStart: ({ doc }) => beforeStart(doc) } : {}) })
  return { kernel, shell, lock: async (locked: boolean) => { await act(async () => { shell.data.put(deviceLockResource, phone, undefined, lockState(locked)) }); await settle() } }
}

// First in this file: here the lock screen's own code is not loaded yet, as on a page that starts.
test("a locked phone starts with its lock screen: its desk is never uncovered, and only the live state opens it", async t => {
  const seen = new Set<string>()
  const { kernel, shell, lock } = await page(t, lockState(true), doc => {
    const look = () => {
      const desk = doc.querySelector(".shell")
      if (desk) seen.add(!desk.matches(outOfReach) ? "usable desk" : lockScreen(doc) ? "lock screen" : doc.querySelector(".device-lock-wait") ? "cover" : "uncovered desk")
    }
    new doc.defaultView!.MutationObserver(look).observe(doc, { childList: true, subtree: true, attributes: true })
  })
  // The lock screen's code takes as long to load as this computer is busy.
  for (const end = Date.now() + 45_000; !lockScreen(shell.doc) && Date.now() < end;) await settle()
  const drawn = lockScreen(shell.doc)
  assert.ok(drawn, "no lock screen before the connection")
  assert.equal(kernel.status().state, "connecting")
  await settle()
  assert.deepEqual([...seen], ["cover", "lock screen"])

  await act(async () => { kernel.setStatus({ state: "ready", protocol: 1051 }) })
  await lock(true)
  assert.ok(lockScreen(shell.doc) === drawn, "the live lock keeps the same lock screen")
  assert.deepEqual([...seen], ["cover", "lock screen"])
  await lock(false)
  assert.ok(lockScreen(shell.doc) === null, "unlocked, the desk is there")
  assert.equal(shell.doc.querySelector(".shell")!.matches(outOfReach), false)
})

test("a missing, broken or open lock in the first answer starts with the desk", async t => {
  for (const screenLock of [undefined, null, true, "locked", {}, { locked: true }, lockState(false), { ...lockState(true), enforced_for_client: false }]) await t.test(JSON.stringify(screenLock)?.slice(0, 60) ?? "missing", async t => {
    const { shell } = await page(t, screenLock)
    await settle()
    assert.ok(shell.doc.querySelector("[data-device-lock-screen], .device-lock-wait") === null)
    assert.equal(shell.doc.querySelector(".shell")!.matches(outOfReach), false)
  })
})
