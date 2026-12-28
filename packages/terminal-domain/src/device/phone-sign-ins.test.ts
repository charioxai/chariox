// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import type { OutlineKernel } from "../navigator/outline.js"
import { kernelSignsInDevices, phoneSignInsMinimumProtocolVersion, phoneSignInsRefusal, startPhoneSignIns } from "./phone-sign-ins.js"

test("only a connected machine that knows the request is asked", () => {
  const kernel = (state: string, protocol: number) => ({ connectivity: { state, protocol } }) as unknown as OutlineKernel
  assert.equal(kernelSignsInDevices(kernel("connected", phoneSignInsMinimumProtocolVersion)), true)
  assert.equal(kernelSignsInDevices(kernel("connected", phoneSignInsMinimumProtocolVersion - 1)), false)
  assert.equal(kernelSignsInDevices(kernel("offline", phoneSignInsMinimumProtocolVersion)), false)
})

test("every request of the page is sent as the machine reads it", async () => {
  const sent: unknown[] = []
  const answers: unknown[] = [
    { kind: "state", permission: "on", pin_configured: true, devices: [] },
    { kind: "waiting", waiting: { code: "KTRW-4H7M", device: "Firefox on Windows", requested_at: "a", expires_at: "b", signed_in_for_days: 30, approved: false } },
    { kind: "approved", device: "Firefox on Windows" },
    { kind: "refused", device: "Firefox on Windows" },
    { kind: "done" }, { kind: "done" }, { kind: "done" },
  ]
  const phone = startPhoneSignIns(async request => { sent.push(request); return { Device: { result: { op: "sign_ins", sign_ins: answers.shift() } } } })
  assert.deepEqual(await phone.status(), { permission: "on", pinConfigured: true, devices: [] })
  assert.equal((await phone.showCode("KTRW-4H7M")).device, "Firefox on Windows")
  assert.equal(await phone.approve("KTRW-4H7M", "2580"), "Firefox on Windows")
  await phone.refuse("KTRW-4H7M")
  await phone.allow("2580")
  await phone.disallow()
  await phone.signOut("s1")
  assert.deepEqual(sent, [
    { action: "status" },
    { action: "show_code", code: "KTRW-4H7M" },
    { action: "approve", code: "KTRW-4H7M", pin: "2580" },
    { action: "refuse", code: "KTRW-4H7M" },
    { action: "allow", pin: "2580" },
    { action: "disallow" },
    { action: "sign_out", id: "s1" },
  ].map(command => ({ Device: { command: { op: "sign_ins", ...command } } })))
})

test("an answer of another kind never counts as approved", async () => {
  const phone = startPhoneSignIns(async () => ({ Device: { result: { op: "sign_ins", sign_ins: { kind: "refused", device: "Firefox on Windows" } } } }))
  await assert.rejects(phone.approve("KTRW-4H7M", "2580"))
})

test("a request without an answer is told apart from one that did nothing", () => {
  const refused = (code: string, message: string) => Object.assign(new Error(message), { code })
  assert.deepEqual(phoneSignInsRefusal(refused("sign_ins_unsure", "We don't know yet if it worked.")), { notLinked: false, unsure: true, noAnswer: true, text: "We don't know yet if it worked." })
  assert.deepEqual(phoneSignInsRefusal(refused("sign_ins_not_linked", "This phone is not linked to your account.")), { notLinked: true, unsure: false, noAnswer: false, text: "This phone is not linked to your account." })
  assert.equal(phoneSignInsRefusal(refused("sign_ins_offline", "No internet. Nothing was approved.")).noAnswer, true)
  assert.equal(phoneSignInsRefusal(refused("authorization_expired", "This code is too old.")).noAnswer, false)
  assert.equal(phoneSignInsRefusal(refused("pin_incorrect", "Incorrect PIN. Try again.")).unsure, false)
})
