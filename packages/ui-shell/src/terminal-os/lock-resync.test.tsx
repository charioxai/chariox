// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Row 3294: when the kiosk page misses a lock push while dark, waking (visibilitychange/focus/online)
// resyncs device.lock.status immediately and restores DeviceLockScreen + GLASS_LOCK_MARK.
import "./test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { deviceLockResource, type KernelEntry, type KernelRequest } from "@chariox/terminal-domain"
import { act } from "@testing-library/react"

import { glassMarks } from "./glass-mark.js"
import { FakeKernel, id, mount } from "./shell-test-support.js"

const phone = id("phone-1")
const lockState = (locked: boolean) => ({
  pin_configured: false,
  locked,
  chariox_locked: locked,
  shell_locked: false,
  screen_blanked: false,
  auto_lock_secs: 300,
  failed_attempts: 0,
  enforced_for_client: true,
  do_not_disturb: false,
})
const settle = () => act(async () => { await new Promise(resolve => setTimeout(resolve, 30)) })

test("row 3294: waking a page that missed a lock push resyncs device.lock.status and draws the lock screen", async t => {
  const realRaf = globalThis.requestAnimationFrame
  const realCaf = globalThis.cancelAnimationFrame
  const pendingRaf = new Map<number, ReturnType<typeof setTimeout>>()
  let nextRaf = 0
  globalThis.requestAnimationFrame = cb => {
    const handle = ++nextRaf
    const timer = setTimeout(() => {
      pendingRaf.delete(handle)
      cb(Date.now())
    }, 0)
    timer.unref?.()
    pendingRaf.set(handle, timer)
    return handle
  }
  globalThis.cancelAnimationFrame = id => {
    const timer = pendingRaf.get(id)
    if (timer) {
      clearTimeout(timer)
      pendingRaf.delete(id)
    }
  }
  const kernel = new FakeKernel(phone)
  let kernelLocked = false
  let statusCalls = 0
  const baseSend = kernel.send.bind(kernel)
  kernel.send = (async <T,>(req: KernelRequest): Promise<T> => {
    if ("Device" in req) {
      const cmd = (req.Device as { command?: { op?: string; action?: string } }).command
      if (cmd?.op === "lock" && cmd?.action === "status") {
        statusCalls += 1
        return { Device: { result: { op: "lock", lock: lockState(kernelLocked) } } } as T
      }
    }
    return baseSend<T>(req)
  }) as typeof kernel.send

  const entries: KernelEntry[] = [{
    kernelId: phone,
    displayName: "Phone",
    machineId: "phone",
    machineName: "phone",
    issuer: "kernel",
    presence: "online",
  }]
  const shell = await mount(t, {
    kernels: [kernel],
    entries,
    compact: true,
    url: "http://127.0.0.1:44123/terminal?local_ui=1&kiosk=1&top_inset=32",
    principal: "local-ui:phone-1",
    localKernelId: phone,
    screenLock: lockState(false),
  })
  t.after(() => {
    for (const timer of pendingRaf.values()) clearTimeout(timer)
    pendingRaf.clear()
    globalThis.requestAnimationFrame = realRaf
    globalThis.cancelAnimationFrame = realCaf
  })
  await act(async () => { kernel.setStatus({ state: "ready", protocol: 1051 }) })
  await act(async () => { shell.data.put(deviceLockResource, phone, undefined, lockState(false)) })
  await settle()

  assert.equal(shell.doc.querySelector("[data-device-lock-screen]"), null)
  assert.equal(shell.doc.title.includes(glassMarks.lock), false)

  // Kernel locks while the screen is dark, without pushing a feed update to the page.
  kernelLocked = true
  const callsBeforeWake = statusCalls

  // Page wakes / receives focus: must immediately resync device.lock.status and mount lock screen.
  await act(async () => {
    window.dispatchEvent(new window.Event("focus"))
  })
  for (
    const end = Date.now() + 10_000;
    (!shell.doc.querySelector("[data-device-lock-screen]") || !shell.doc.title.includes(glassMarks.lock)) && Date.now() < end;
  ) {
    await settle()
  }

  assert.ok(statusCalls > callsBeforeWake, "focus wake must query device.lock.status")
  assert.ok(shell.doc.querySelector("[data-device-lock-screen]"), "DeviceLockScreen must mount after resync")
  assert.equal(shell.doc.title.includes(glassMarks.lock), true, "GLASS_LOCK_MARK must be restored")
})

test("row 3294: late unlocked status() answer never overwrites a newer locked update that arrived in flight", async t => {
  const realRaf = globalThis.requestAnimationFrame
  const realCaf = globalThis.cancelAnimationFrame
  const pendingRaf = new Map<number, ReturnType<typeof setTimeout>>()
  let nextRaf = 0
  globalThis.requestAnimationFrame = cb => {
    const handle = ++nextRaf
    const timer = setTimeout(() => {
      pendingRaf.delete(handle)
      cb(Date.now())
    }, 0)
    timer.unref?.()
    pendingRaf.set(handle, timer)
    return handle
  }
  globalThis.cancelAnimationFrame = id => {
    const timer = pendingRaf.get(id)
    if (timer) {
      clearTimeout(timer)
      pendingRaf.delete(id)
    }
  }
  const kernel = new FakeKernel(phone)
  let resolveLateStatus: ((value: unknown) => void) | null = null
  const baseSend = kernel.send.bind(kernel)
  kernel.send = (async <T,>(req: KernelRequest): Promise<T> => {
    if ("Device" in req) {
      const cmd = (req.Device as { command?: { op?: string; action?: string } }).command
      if (cmd?.op === "lock" && cmd?.action === "status") {
        return new Promise<T>(resolve => {
          resolveLateStatus = resolve as (value: unknown) => void
        })
      }
    }
    return baseSend<T>(req)
  }) as typeof kernel.send

  const entries: KernelEntry[] = [{
    kernelId: phone,
    displayName: "Phone",
    machineId: "phone",
    machineName: "phone",
    issuer: "kernel",
    presence: "online",
  }]
  const shell = await mount(t, {
    kernels: [kernel],
    entries,
    compact: true,
    url: "http://127.0.0.1:44123/terminal?local_ui=1&kiosk=1&top_inset=32",
    principal: "local-ui:phone-1",
    localKernelId: phone,
    screenLock: lockState(false),
  })
  t.after(() => {
    for (const timer of pendingRaf.values()) clearTimeout(timer)
    pendingRaf.clear()
    globalThis.requestAnimationFrame = realRaf
    globalThis.cancelAnimationFrame = realCaf
  })
  await act(async () => { kernel.setStatus({ state: "ready", protocol: 1051 }) })
  await act(async () => { shell.data.put(deviceLockResource, phone, undefined, lockState(false)) })
  await settle()

  // Focus triggers an in-flight device.lock.status() request while unlocked.
  await act(async () => {
    window.dispatchEvent(new window.Event("focus"))
  })
  assert.ok(resolveLateStatus, "focus must have started a status() request")

  // Before that status() returns, a newer locked push arrives in the store.
  await act(async () => {
    shell.data.put(deviceLockResource, phone, undefined, lockState(true))
  })
  for (
    const end = Date.now() + 5_000;
    (!shell.doc.querySelector("[data-device-lock-screen]") || !shell.doc.title.includes(glassMarks.lock)) && Date.now() < end;
  ) {
    await settle()
  }
  assert.ok(shell.doc.querySelector("[data-device-lock-screen]"), "newer locked push must mount DeviceLockScreen")
  assert.equal(shell.doc.title.includes(glassMarks.lock), true, "newer locked push must set GLASS_LOCK_MARK")

  // Now the late "unlocked" status() answer finally arrives: it MUST be discarded.
  await act(async () => {
    resolveLateStatus!({ Device: { result: { op: "lock", lock: lockState(false) } } })
  })
  await settle()
  await settle()

  const view = shell.data.view(deviceLockResource, phone, undefined)
  assert.equal(view.state === "data" && view.data.locked, true, "late unlocked status() must NOT overwrite newer locked store entry")
  assert.ok(shell.doc.querySelector("[data-device-lock-screen]"), "DeviceLockScreen must stay mounted")
  assert.equal(shell.doc.title.includes(glassMarks.lock), true, "GLASS_LOCK_MARK must stay set")
})
