// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Row 3293: the locked phone opens ONLY on a bottom-edge upward swipe while the screen is lit.
// Tests 200 simulated pocket touches/movements (0 opens) and 40 real bottom-edge swipes (40/40 opens),
// plus dark-screen wake touch isolation and zero tap-to-unlock without a PIN.
import "./test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { deviceLockResource, type KernelEntry, type KernelRequest } from "@chariox/terminal-domain"

import { isValidUnlockSwipe, resolveSwipeContainerBounds } from "./lock-swipe-gesture.js"
import { FakeKernel, id, mount } from "./shell-test-support.js"

const phone = id("phone-3293")
const H = 800
const W = 390

const lockState = (locked: boolean, extra: Record<string, unknown> = {}) => ({
  pin_configured: false,
  locked,
  chariox_locked: locked,
  shell_locked: false,
  screen_blanked: false,
  auto_lock_secs: 300,
  failed_attempts: 0,
  enforced_for_client: true,
  do_not_disturb: false,
  ...extra,
})

const settle = (ms = 20) => act(async () => { await new Promise(resolve => setTimeout(resolve, ms)) })

function makeTouch(target: EventTarget, identifier: number, clientX: number, clientY: number) {
  return { identifier, target, clientX, clientY, pageX: clientX, pageY: clientY, screenX: clientX, screenY: clientY }
}

function dispatchTouch(el: HTMLElement, type: "touchstart" | "touchend", touches: ReturnType<typeof makeTouch>[], changed: ReturnType<typeof makeTouch>[]) {
  const win = el.ownerDocument.defaultView!
  const ev = new win.Event(type, { bubbles: true, cancelable: true })
  Object.defineProperty(ev, "touches", { value: touches })
  Object.defineProperty(ev, "changedTouches", { value: changed })
  el.dispatchEvent(ev)
}

async function swipeTouch(el: HTMLElement, startX: number, startY: number, endX: number, endY: number, target: EventTarget = el) {
  const start = makeTouch(target, 1, startX, startY)
  const end = makeTouch(target, 1, endX, endY)
  await act(async () => { dispatchTouch(el, "touchstart", [start], [start]) })
  await act(async () => { dispatchTouch(el, "touchend", [], [end]) })
}

test("row 3293: 200 simulated pocket touches and drags open 0 times; 40 real bottom-edge swipes open 40/40", async t => {
  const kernel = new FakeKernel(phone)
  let unlockCalls = 0
  let lockedNow = true
  const baseSend = kernel.send.bind(kernel)
  kernel.send = (async <T,>(req: KernelRequest): Promise<T> => {
    if ("Device" in req) {
      const cmd = (req.Device as { command?: { op?: string; action?: string } }).command
      if (cmd?.op === "lock") {
        if (cmd.action === "unlock") {
          unlockCalls += 1
          lockedNow = false
        }
        return { Device: { result: { op: "lock", lock: lockState(lockedNow) } } } as T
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
    localKernelId: phone,
    screenLock: lockState(true),
  })
  await act(async () => { kernel.setStatus({ state: "ready", protocol: 1051 }) })
  await act(async () => { shell.data.put(deviceLockResource, phone, undefined, lockState(true)) })
  for (let i = 0; i < 40 && !shell.doc.querySelector("[data-device-lock-screen]"); i += 1) await settle()

  const getLockEl = () => {
    const el = shell.doc.querySelector<HTMLElement>("[data-device-lock-screen]")
    assert.ok(el, "lock screen must be mounted")
    el.getBoundingClientRect = () => ({
      top: 0, left: 0, right: W, bottom: H, width: W, height: H, x: 0, y: 0, toJSON: () => ({}),
    })
    return el
  }

  // Deterministic PRNG for 200 diverse pocket touches, taps, sideways brushes, mid-screen swipes, short swipes, multi-touch.
  let seed = 0x5f3759df
  const nextRand = () => {
    seed = (Math.imul(seed, 1664525) + 1013904223) >>> 0
    return seed / 0x100000000
  }

  const lockEl = getLockEl()
  for (let i = 0; i < 200; i += 1) {
    const kind = i % 5
    if (kind === 0) {
      // Tap anywhere including bottom swipe cue and Talk button (must never unlock without PIN).
      const cue = shell.doc.querySelector<HTMLElement>("[data-action='lock-swipe-unlock']")
      const talk = shell.doc.querySelector<HTMLElement>("[data-action='lock-screen-talk']")
      const target = (i % 10 === 0 && cue) ? cue : (i % 10 === 5 && talk) ? talk : lockEl
      await act(async () => { target.click() })
    } else if (kind === 1) {
      // Upward swipe starting above the bottom edge (top 80% of screen: y = 60..630).
      const sx = 30 + nextRand() * (W - 60)
      const sy = 60 + nextRand() * 570
      const ey = Math.max(0, sy - (120 + nextRand() * 260))
      await swipeTouch(lockEl, sx, sy, sx + (nextRand() - 0.5) * 40, ey)
    } else if (kind === 2) {
      // Sideways or mostly-horizontal drag starting even inside the bottom edge.
      const sx = 40 + nextRand() * 140
      const sy = H - 10 - nextRand() * 100
      const ex = sx + 140 + nextRand() * 160
      const ey = sy - (20 + nextRand() * 80)
      await swipeTouch(lockEl, sx, sy, ex, ey)
    } else if (kind === 3) {
      // Short upward twitch from bottom edge (< 95 px) that must fall back.
      const sx = 50 + nextRand() * (W - 100)
      const sy = H - 15 - nextRand() * 80
      const ey = sy - (5 + nextRand() * 85)
      await swipeTouch(lockEl, sx, sy, sx, ey)
    } else {
      // Two-finger palm/pocket contact starting in the bottom edge and sliding up.
      const t1 = makeTouch(lockEl, 1, 140, H - 30)
      const t2 = makeTouch(lockEl, 2, 240, H - 35)
      const e1 = makeTouch(lockEl, 1, 140, H - 320)
      await act(async () => { dispatchTouch(lockEl, "touchstart", [t1, t2], [t1, t2]) })
      await act(async () => { dispatchTouch(lockEl, "touchend", [t2], [e1]) })
    }
  }
  await settle()
  assert.equal(unlockCalls, 0, "200 pocket touches/drags/taps must open 0 times")
  assert.ok(shell.doc.querySelector("[data-device-lock-screen]"), "lock screen must still be up")

  // Verify pure helper also rejects long presses (> 1500 ms) from the bottom edge.
  const bounds = resolveSwipeContainerBounds(lockEl)
  assert.equal(
    isValidUnlockSwipe({ startX: 195, startY: H - 20, endX: 195, endY: H - 300, durationMs: 1_800, bounds }),
    false,
    "long press > 1.5 s must not unlock",
  )

  // 40 real bottom-edge upward swipes must open 40/40 times.
  for (let i = 0; i < 40; i += 1) {
    lockedNow = true
    await act(async () => { shell.data.put(deviceLockResource, phone, undefined, lockState(true)) })
    for (let k = 0; k < 20 && !shell.doc.querySelector("[data-device-lock-screen]"); k += 1) await settle(10)
    const el = getLockEl()
    const sx = 80 + (i % 5) * 55
    const sy = H - 12 - (i % 4) * 28 // strictly within bottom edge zone (y = 704..788)
    const ex = sx + ((i % 3) - 1) * 25 // slight natural thumb slant
    const ey = sy - (180 + (i % 4) * 55)
    const before: number = unlockCalls
    await swipeTouch(el, sx, sy, ex, ey)
    for (let k = 0; k < 25 && unlockCalls === before; k += 1) await settle(10)
    assert.equal(unlockCalls, before + 1, `bottom-edge swipe #${i + 1} must unlock`)
  }
  assert.equal(unlockCalls, 40, "40/40 bottom-edge swipes must unlock")
})

test("row 3293: dark-screen touch only wakes the screen and never unlocks even if dragged from bottom edge", async t => {
  const kernel = new FakeKernel(phone)
  let unlockCalls = 0
  const baseSend = kernel.send.bind(kernel)
  kernel.send = (async <T,>(req: KernelRequest): Promise<T> => {
    if ("Device" in req) {
      const cmd = (req.Device as { command?: { op?: string; action?: string } }).command
      if (cmd?.op === "lock") {
        if (cmd.action === "unlock") unlockCalls += 1
        return { Device: { result: { op: "lock", lock: lockState(true, { screen_blanked: true }) } } } as T
      }
    }
    return baseSend<T>(req)
  }) as typeof kernel.send

  const shell = await mount(t, {
    kernels: [kernel],
    entries: [{ kernelId: phone, displayName: "Phone", machineId: "phone", machineName: "phone", issuer: "kernel", presence: "online" }],
    compact: true,
    localKernelId: phone,
    screenLock: lockState(true, { screen_blanked: true }),
  })
  await act(async () => { kernel.setStatus({ state: "ready", protocol: 1051 }) })
  await act(async () => { shell.data.put(deviceLockResource, phone, undefined, lockState(true, { screen_blanked: true })) })
  for (let i = 0; i < 40 && !shell.doc.querySelector("[data-device-lock-screen]"); i += 1) await settle()

  const el = shell.doc.querySelector<HTMLElement>("[data-device-lock-screen]")!
  el.getBoundingClientRect = () => ({
    top: 0, left: 0, right: W, bottom: H, width: W, height: H, x: 0, y: 0, toJSON: () => ({}),
  })
  assert.equal(el.getAttribute("data-screen-blanked"), "true")

  // Same touch wakes blank screen and drags straight up from the bottom edge: MUST NOT unlock.
  const win = el.ownerDocument.defaultView!
  const pd = new win.Event("pointerdown", { bubbles: true, cancelable: true })
  Object.defineProperty(pd, "pointerType", { value: "touch" })
  await act(async () => { el.dispatchEvent(pd) })
  await swipeTouch(el, 195, H - 15, 195, H - 400)
  await settle()
  assert.equal(unlockCalls, 0, "the touch that wakes a dark screen must never unlock")
  assert.equal(el.getAttribute("data-screen-blanked"), null, "screen is now lit on the lock cover")
})
