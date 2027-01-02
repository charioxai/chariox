// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import type { OutlineKernel } from "../navigator/outline.js"
import {
  deviceLockFeedOf,
  deviceLockMinimumProtocolVersion,
  deviceLockRefusal,
  deviceLockRequest,
  deviceLockResource,
  deviceLockStateOf,
  kernelSupportsDeviceLock,
  kernelTalksRemotelyWhileLocked,
  startKernelDeviceLock,
  type DeviceLockRequest,
} from "./kernel-lock.js"
import { parseLockScreenCards, parseLockScreenSound } from "./lock-screen-cards.js"

const kernel = (connectivity: unknown) => ({ id: "k-phone", name: "mobian", connectivity }) as unknown as OutlineKernel

test("kernelSupportsDeviceLock requires a connected protocol >= 1040 kernel", () => {
  assert.equal(deviceLockMinimumProtocolVersion, 1040)
  assert.equal(kernelSupportsDeviceLock(kernel({ state: "connected", protocol: 1039 })), false)
  assert.equal(kernelSupportsDeviceLock(kernel({ state: "connected", protocol: 1040 })), true)
  assert.equal(kernelSupportsDeviceLock(kernel({ state: "connected", protocol: 1041 })), true)
  assert.equal(kernelSupportsDeviceLock(kernel({ state: "reconnecting", protocol: 1040 })), false)
  assert.equal(kernelSupportsDeviceLock(kernel({ state: "offline", protocol: 1040 })), false)
})

test("remote lock-screen focus requires a connected kernel at protocol 1124 or later", () => {
  assert.equal(kernelTalksRemotelyWhileLocked(kernel({ state: "connected", protocol: 1123 })), false)
  assert.equal(kernelTalksRemotelyWhileLocked(kernel({ state: "connected", protocol: 1124 })), true)
  assert.equal(kernelTalksRemotelyWhileLocked(kernel({ state: "connected", protocol: 1125 })), true)
  assert.equal(kernelTalksRemotelyWhileLocked(kernel({ state: "connected" })), false)
  assert.equal(kernelTalksRemotelyWhileLocked(kernel({ state: "reconnecting", protocol: 1124 })), false)
})

test("deviceLockRequest and parsers match the OSS device-lock-1040.json wire contract", async () => {
  const sent: DeviceLockRequest[] = []
  const state = {
    pin_configured: true,
    locked: true,
    chariox_locked: true,
    shell_locked: false,
    screen_blanked: false,
    auto_lock_secs: 300,
    failed_attempts: 3,
    retry_after_ms: 5000,
    enforced_for_client: true,
  }
  const client = startKernelDeviceLock(async request => {
    sent.push(request)
    return { Device: { result: { op: "lock", lock: state } } }
  })

  assert.deepEqual(await client.status(), state)
  await client.lock()
  await client.unlock("2580")
  await client.setPin({ newPin: "2580" })
  await client.setPin({ currentPin: "2580", newPin: "4916" })
  await client.clearPin("4916")
  await client.setAutoLock(300)
  await client.setAutoLock(null)

  assert.deepEqual(sent, [
    { Device: { command: { op: "lock", action: "status" } } },
    { Device: { command: { op: "lock", action: "lock" } } },
    { Device: { command: { op: "lock", action: "unlock", pin: "2580" } } },
    { Device: { command: { op: "lock", action: "set_pin", new_pin: "2580" } } },
    { Device: { command: { op: "lock", action: "set_pin", current_pin: "2580", new_pin: "4916" } } },
    { Device: { command: { op: "lock", action: "clear_pin", current_pin: "4916" } } },
    { Device: { command: { op: "lock", action: "set_auto_lock", seconds: 300 } } },
    { Device: { command: { op: "lock", action: "set_auto_lock" } } },
  ])

  assert.deepEqual(deviceLockRequest({ action: "status" }), { Device: { command: { op: "lock", action: "status" } } })
  assert.deepEqual(deviceLockStateOf({ Device: { result: { op: "lock", lock: state } } }), state)
  assert.deepEqual(deviceLockFeedOf({ result: { op: "lock", lock: state } }), state)
  assert.equal(deviceLockFeedOf({ result: { op: "wifi", wifi: {} } }), null)
  assert.equal(deviceLockStateOf({ Device: { result: { op: "lock", lock: { locked: "yes" } } } }), null)
})

test("deviceLockResource strips secret-shaped fields and refuses malformed values", () => {
  assert.equal(deviceLockResource.revision, "kernel-feed")
  assert.equal(deviceLockResource.feed, "device_area")
  assert.equal(deviceLockResource.cache, "memory")

  const clean = deviceLockResource.sanitize({
    pin_configured: true,
    pin_length: 6,
    locked: false,
    chariox_locked: false,
    shell_locked: false,
    screen_blanked: false,
    failed_attempts: 0,
    enforced_for_client: false,
    pin: "2580",
    password: "secret",
  })
  assert.ok(clean)
  assert.equal(clean.pin_length, 6)
  assert.equal("pin" in (clean as unknown as Record<string, unknown>), false)
  assert.equal("password" in (clean as unknown as Record<string, unknown>), false)
  assert.equal(deviceLockResource.sanitize({ locked: true }), undefined)
  assert.equal(deviceLockStateOf({ Device: { result: { op: "lock", lock: { ...clean, pin_length: 2 } } } }), null)
})

test("deviceLockRefusal extracts kernel error code and clean user message", () => {
  assert.deepEqual(
    deviceLockRefusal(new Error("local transport `device` failed: Wrong PIN. Try again. (code=pin_incorrect retryable=false)")),
    { code: "pin_incorrect", message: "Wrong PIN. Try again." },
  )
  assert.deepEqual(
    deviceLockRefusal(new Error("kernel transport `device` failed: Too many wrong PINs. Wait 5 seconds and try again. (code=pin_rate_limited retryable=false)")),
    { code: "pin_rate_limited", message: "Too many wrong PINs. Wait 5 seconds and try again." },
  )
  assert.deepEqual(
    deviceLockRefusal(Object.assign(new Error("This device is locked. Enter your PIN to unlock."), { code: "device_locked" })),
    { code: "device_locked", message: "This device is locked. Enter your PIN to unlock." },
  )
})

test("parseDeviceLockState parses privacy-safe notifications and strips unexpected fields", () => {
  const parsed = deviceLockResource.sanitize({
    result: {
      op: "lock",
      lock: {
        pin_configured: true,
        locked: true,
        chariox_locked: true,
        shell_locked: false,
        screen_blanked: false,
        failed_attempts: 0,
        enforced_for_client: true,
        notifications: [
          { kind: "messages", count: 2, latest_at_ms: 1797260000000, sender: "SHOULD_STRIP", body: "SECRET" },
          { kind: "missed_calls", count: 1 },
          { kind: "notifications", count: 3 },
          { kind: "unknown_kind", count: 5 },
          { kind: "messages", count: 0 },
        ],
      },
    },
  })
  assert.ok(parsed)
  assert.deepEqual(parsed.notifications, [
    { kind: "messages", count: 2, latest_at_ms: 1797260000000 },
    { kind: "missed_calls", count: 1 },
    { kind: "notifications", count: 3 },
  ])
})

test("parseDeviceLockState preserves valid talk_to target and ignores malformed ones", () => {
  const base = {
    pin_configured: false,
    locked: false,
    chariox_locked: false,
    shell_locked: false,
    screen_blanked: false,
    failed_attempts: 0,
    enforced_for_client: true,
  }
  const valid = deviceLockResource.sanitize({
    result: {
      op: "lock",
      lock: { ...base, talk_to: { session_id: "hidden-asst-2", agent_id: "agent-asst-2" } },
    },
  })
  assert.deepEqual(valid?.talk_to, { session_id: "hidden-asst-2", agent_id: "agent-asst-2" })
  const withRoom = deviceLockResource.sanitize({
    result: {
      op: "lock",
      lock: {
        ...base,
        locked: true,
        talk_to: { session_id: "room-1", agent_id: "agent-1", name: "Chef", room_title: "Kitchen" },
      },
    },
  })
  assert.deepEqual(withRoom?.talk_to, {
    session_id: "room-1",
    agent_id: "agent-1",
    name: "Chef",
    room_title: "Kitchen",
  })
  const malformed = deviceLockResource.sanitize({
    result: {
      op: "lock",
      lock: { ...base, talk_to: { session_id: "", agent_id: "agent-asst-2" } },
    },
  })
  assert.equal(malformed?.talk_to, undefined)
})

test("createDeviceLockClient.cancelTalk sends action cancel_talk and surfaces old-kernel refusal cleanly", async () => {
  const sent: unknown[] = []
  const okClient = createDeviceLockClient(async req => {
    sent.push(req)
    return {
      result: {
        op: "lock",
        lock: {
          pin_configured: false,
          locked: false,
          chariox_locked: false,
          shell_locked: false,
          screen_blanked: false,
          failed_attempts: 0,
          enforced_for_client: true,
        },
      },
    }
  })
  const state = await okClient.cancelTalk()
  assert.equal(state.locked, false)
  assert.deepEqual(sent, [{ Device: { command: { op: "lock", action: "cancel_talk" } } }])

  // New page with old kernel: unknown action error rejects cleanly without throwing synchronously.
  const oldKernelClient = createDeviceLockClient(async () => {
    throw new Error("unknown variant `cancel_talk`")
  })
  await assert.rejects(() => oldKernelClient.cancelTalk(), /cancel_talk/)
})

test("parseDeviceLockState parses protocol 1041 do_not_disturb and keeps LockState.cards for the lock screen, which keeps only well-formed cards", () => {
  const parsed = deviceLockResource.sanitize({
    result: {
      op: "lock",
      lock: {
        pin_configured: true,
        locked: true,
        chariox_locked: true,
        shell_locked: false,
        screen_blanked: false,
        failed_attempts: 0,
        enforced_for_client: true,
        do_not_disturb: false,
        cards: [
          { card_id: "a1b2c3d4e5f60718293a4b5c6d7e8f90", kind: "message", title: "New message", body: "Unlock to view", created_at_ms: 1797260000000 },
          { card_id: "0f1e2d3c4b5a69788796a5b4c3d2e1f0", kind: "needs_you", title: "Approve deploy", body: "Builder · Release", created_at_ms: 1797260000500 },
          { card_id: "bad-kind", kind: "unknown", title: "Skip", created_at_ms: 1 },
          { card_id: "", kind: "notice", title: "Skip empty id", created_at_ms: 2 },
        ],
      },
    },
  })
  assert.ok(parsed)
  assert.equal(parsed.do_not_disturb, false)
  assert.deepEqual(parseLockScreenCards(parsed.cards), [
    { card_id: "a1b2c3d4e5f60718293a4b5c6d7e8f90", kind: "message", title: "New message", body: "Unlock to view", created_at_ms: 1797260000000 },
    { card_id: "0f1e2d3c4b5a69788796a5b4c3d2e1f0", kind: "needs_you", title: "Approve deploy", body: "Builder · Release", created_at_ms: 1797260000500 },
  ])
  const dnd = deviceLockStateOf({
    Device: {
      result: {
        op: "lock",
        lock: {
          pin_configured: true,
          locked: true,
          chariox_locked: true,
          shell_locked: false,
          screen_blanked: false,
          failed_attempts: 0,
          enforced_for_client: true,
          do_not_disturb: true,
          cards: [],
        },
      },
    },
  })
  assert.ok(dnd)
  assert.equal(dnd.do_not_disturb, true)
  assert.deepEqual(parseLockScreenCards(dnd.cards), [])
  assert.deepEqual(parseLockScreenCards(undefined), [])
  assert.deepEqual(parseLockScreenCards({ card_id: "not-a-list" }), [])
})

test("LockState.sound (protocol 1073) reaches the lock screen as sent, and only a named sound is shown", () => {
  const lock = { pin_configured: true, locked: true, chariox_locked: true, shell_locked: false, screen_blanked: false, failed_attempts: 0, enforced_for_client: true }
  const heard = (sound: unknown) => parseLockScreenSound(deviceLockResource.sanitize({ result: { op: "lock", lock: { ...lock, sound } } })?.sound)
  assert.deepEqual(heard({ title: "One", line: "The Tones", playing: true }), { title: "One", line: "The Tones", playing: true })
  assert.deepEqual(heard({ title: "One", playing: false }), { title: "One", playing: false })
  for (const wrong of [undefined, null, "One", { title: " ", playing: true }, { title: "One" }]) assert.equal(heard(wrong), null)
})

test("LockState hey_phone_while_locked and hey_phone_status parse cleanly (protocol 1103)", async () => {
  const base = { pin_configured: true, locked: true, chariox_locked: true, shell_locked: false, screen_blanked: false, failed_attempts: 0, enforced_for_client: true }
  const parsed = deviceLockStateOf({
    Device: {
      result: {
        op: "lock",
        lock: {
          ...base,
          hey_phone_while_locked: true,
          hey_phone_status: "Paused: mic disconnected",
        },
      },
    },
  })
  assert.ok(parsed)
  assert.equal(parsed.hey_phone_while_locked, true)
  assert.equal(parsed.hey_phone_status, "Paused: mic disconnected")

  const sent: unknown[] = []
  const client = startKernelDeviceLock(async request => {
    sent.push(request)
    return { Device: { result: { op: "lock", lock: { ...base, hey_phone_while_locked: true } } } }
  })
  const next = await client.setHeyPhoneWhileLocked(true)
  assert.equal(next.hey_phone_while_locked, true)
  assert.deepEqual(sent[0], { Device: { command: { op: "lock", action: "set_hey_phone_while_locked", on: true } } })
})
