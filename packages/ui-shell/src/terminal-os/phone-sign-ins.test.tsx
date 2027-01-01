// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "./test-dom.js"
;(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true
import assert from "node:assert/strict"
import test, { type TestContext } from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"
import type { SignInsPermission, SignedInDevice } from "@chariox/kernel-client/device"
import { createDataStore, deviceLockResource, type KernelId, type Navigator, type OutlineKernel } from "@chariox/terminal-domain"
import { phoneSignInsMinimumProtocolVersion } from "@chariox/terminal-domain/phone-sign-ins"
import { DataProvider } from "./data/data-context.js"
import { PhoneSignIns } from "./phone-sign-ins.js"

const kernelId = "phone-1" as KernelId
const code = "KTRW-4H7M"
const minutes = (from: number) => new Date(Date.now() + from * 60_000).toISOString()
const firefox: SignedInDevice = {
  id: "s1", device: "Firefox on Windows", place: "Ghent, Belgium", phone_name: "Sam's phone",
  signed_in_at: minutes(0), expires_at: minutes(30 * 24 * 60),
}
const earlier: SignedInDevice = { ...firefox, id: "s0", signed_in_at: minutes(-60) }
const refused = (reason: string, message: string) => Object.assign(new Error(message), { code: reason })
const settle = (ms = 0) => act(async () => { await new Promise(done => setTimeout(done, ms)) })

/** The page on a phone whose machine answers as `phone` says; `asked` keeps every request but the regular look. */
async function open(t: TestContext, options: { readonly ownScreen?: boolean; readonly permission?: SignInsPermission; readonly pin?: boolean; readonly devices?: SignedInDevice[]; readonly unread?: Error } = {}) {
  const phone = { permission: options.permission ?? "on", pin: options.pin ?? true, devices: options.devices ?? [], approved: false, codeEnds: 9, fails: null as Error | null, unread: options.unread ?? null }
  const asked: Record<string, unknown>[] = []
  let looks = 0, lockOpened = 0
  const answer = (command: Record<string, unknown>) => {
    if (command.action === "status") { looks++; if (phone.unread) throw phone.unread; return { kind: "state", permission: phone.permission, pin_configured: phone.pin, devices: phone.devices } }
    asked.push(command)
    if (phone.fails) throw phone.fails
    switch (command.action) {
      case "show_code": return { kind: "waiting", waiting: { code, device: firefox.device, requested_at: minutes(-1), expires_at: minutes(phone.codeEnds), signed_in_for_days: 30, approved: phone.approved } }
      case "approve": phone.approved = true; return { kind: "approved", device: firefox.device }
      case "refuse": return { kind: "refused", device: firefox.device }
      case "allow": phone.permission = "on"; return { kind: "done" }
      case "disallow": phone.permission = "off"; return { kind: "done" }
      default: phone.devices = []; return { kind: "done" }
    }
  }
  const navigator = {
    requestKernel: async (_: KernelId, request: { Device: { command: Record<string, unknown> } }) => {
      const { op, ...command } = request.Device.command
      assert.equal(op, "sign_ins")
      return { Device: { result: { op, sign_ins: answer(command) } } }
    },
  } as unknown as Navigator
  const store = createDataStore({ principal: "person-1", persistence: null })
  store.put(deviceLockResource, kernelId, undefined, {
    pin_configured: true, pin_length: 4, locked: false, chariox_locked: false, shell_locked: false, screen_blanked: false, failed_attempts: 0,
    enforced_for_client: options.ownScreen ?? true,
  })
  const kernels = [{ id: kernelId, name: "Sam's phone", shared: false, connectivity: { state: "connected", protocol: phoneSignInsMinimumProtocolVersion }, projects: [] }] as unknown as OutlineKernel[]
  const host = document.createElement("div")
  document.body.append(host)
  const root = createRoot(host)
  await act(async () => { root.render(<DataProvider store={store}><PhoneSignIns navigator={navigator} kernels={kernels} onOpenLock={() => { lockOpened++ }} /></DataProvider>) })
  await settle()
  t.after(async () => { await act(async () => { root.unmount() }); host.remove() })
  const text = () => document.body.textContent ?? ""
  const button = (name: string) => [...document.querySelectorAll("button")].find(entry => entry.textContent === name || entry.getAttribute("aria-label") === name)
  const press = async (name: string) => {
    const found = button(name)
    assert.ok(found, `there is a button "${name}" in: ${text()}`)
    await act(async () => { found.click() })
    await settle()
  }
  const type = async (value: string) => {
    const field = document.querySelector<HTMLInputElement>('[aria-label="Code on the new device"]')
    assert.ok(field, "the field for the code is shown")
    await act(async () => {
      Object.getOwnPropertyDescriptor(document.defaultView!.HTMLInputElement.prototype, "value")!.set!.call(field, value)
      field.dispatchEvent(new (document.defaultView!.Event)("input", { bubbles: true }))
    })
  }
  const pin = async (digits: string) => { for (const digit of digits) await press(digit) }
  return { phone, asked, text, button, press, type, pin, looks: () => looks, lockOpened: () => lockOpened }
}

test("the person compares the device, approves it with the PIN, and can sign it out", async t => {
  const page = await open(t)
  await page.press("Sign in another device")
  assert.match(page.text(), /Only enter a code that you see on a screen in front of you/)
  await page.type(code)
  await page.press("Continue")
  assert.match(page.text(), /Is this your device\?.*KTRW-4H7M.*Firefox on Windows.*As the device says.*Place not known.*30 days, or until you sign it out/)
  await page.press("Approve")
  assert.deepEqual(page.asked.map(command => command.action), ["show_code"], "nothing is approved before the PIN")
  await page.pin("2580")
  assert.deepEqual(page.asked.at(-1), { action: "approve", code, pin: "2580" })
  assert.match(page.text(), /Approved\. Firefox on Windows signs in now\./, "the device has not fetched it yet")
  await settle(2_200)
  assert.doesNotMatch(page.text(), /is signed in\./)
  page.phone.devices = [firefox]
  await settle(2_200)
  assert.match(page.text(), /Firefox on Windows is signed in\./)
  const looks = page.looks()
  await page.press("Close")
  await settle(2_200)
  assert.equal(page.looks(), looks, "it stops looking")
  assert.match(page.text(), /Signed in with your phone.*Firefox on Windows.*Near Ghent, Belgium/)
  await page.press("Sign out Firefox on Windows")
  assert.deepEqual(page.asked.at(-1), { action: "sign_out", id: "s1" })
  assert.doesNotMatch(page.text(), /Firefox on Windows/)
})

test("refusing asks for no PIN and says that nobody was signed in", async t => {
  const page = await open(t)
  await page.press("Sign in another device")
  await page.type(code)
  await page.press("Continue")
  await page.press("Refuse")
  assert.deepEqual(page.asked.at(-1), { action: "refuse", code })
  assert.match(page.text(), /Refused\. The device was not signed in\./)
})

test("a code that this phone already approved is not offered for approval again", async t => {
  const page = await open(t)
  page.phone.approved = true
  await page.press("Sign in another device")
  await page.type(code)
  await page.press("Continue")
  assert.equal(document.querySelector('[role="alert"]')?.textContent, "You already approved this code. To sign in again, get a new code on the device.")
  assert.ok(document.querySelector('[aria-label="Code on the new device"]'), "another code can be typed")
  assert.ok(page.button("Approve") === undefined)
})

test("a wrong code and a wrong PIN are said where they were typed", async t => {
  const page = await open(t)
  await page.press("Sign in another device")
  page.phone.fails = refused("not_found", "No device is waiting with this code. Nothing was approved. Check the code and try again.")
  await page.type("AAAA-BBBB")
  await page.press("Continue")
  assert.equal(document.querySelector('[role="alert"]')?.textContent, page.phone.fails.message)
  assert.ok(page.button("Continue"), "the code can be typed again")
  page.phone.fails = null
  await page.press("Continue")
  await page.press("Approve")
  page.phone.fails = refused("pin_incorrect", "Incorrect PIN. Try again.")
  await page.pin("1111")
  assert.equal(document.querySelector('[role="alert"]')?.textContent, "Incorrect PIN. Try again.")
  assert.ok(document.querySelector('[aria-label="PIN, empty"]'), "the wrong PIN is gone")
})

test("without the permission the page says what to do, and goes on by itself when it was given", async t => {
  const page = await open(t, { permission: "off" })
  await page.press("Sign in another device")
  assert.match(page.text(), /This phone may not sign in other devices yet\..*Next to “Sam's phone may not sign in other devices”, press Allow\./)
  assert.ok(!document.querySelector("input"), "there is no field for a code")
  assert.doesNotMatch(page.text(), /PIN/)
  page.phone.permission = "waiting"
  await settle(2_200)
  assert.match(page.text(), /Allow this phone to sign in other devices\?/)
  await page.press("Enter your PIN")
  await page.pin("2580")
  assert.deepEqual(page.asked, [{ action: "allow", pin: "2580" }])
  assert.ok(document.querySelector('[aria-label="Code on the new device"]'), "the same page now takes a code")
  const looks = page.looks()
  await settle(2_200)
  assert.equal(page.looks(), looks, "with the permission it stops looking")
})

test("without a PIN the page leads to the lock screen's settings", async t => {
  const page = await open(t, { pin: false, permission: "waiting" })
  await page.press("Sign in another device")
  assert.match(page.text(), /Set a PIN for the lock screen first\./)
  await page.press("Open Lock screen")
  assert.equal(page.lockOpened(), 1)
})

/** Up to the approval whose answer is lost. */
async function unanswered(t: TestContext, devices: SignedInDevice[] = []) {
  const page = await open(t, { devices })
  await page.press("Sign in another device")
  await page.type(code)
  await page.press("Continue")
  await page.press("Approve")
  page.phone.fails = refused("sign_ins_unsure", "We don't know yet if it worked.")
  await page.pin("2580")
  assert.match(page.text(), /We don’t know yet if it worked\./)
  return page
}

test("an approval without an answer is not called done or failed before the phone knows", async t => {
  const page = await unanswered(t, [earlier])
  await settle(2_200)
  assert.match(page.text(), /We don’t know yet if it worked\./, "still no answer")
  page.phone.fails = null
  page.phone.approved = true
  await settle(2_200)
  assert.match(page.text(), /Approved\. Firefox on Windows signs in now\./, "a slow browser is not a failure")
  page.phone.devices = [earlier, firefox]
  await settle(2_200)
  assert.match(page.text(), /Firefox on Windows is signed in\./)
})

test("an approval that never arrived is said to have failed", async t => {
  const page = await unanswered(t)
  page.phone.fails = null
  await settle(2_200)
  assert.match(page.text(), /It did not work\. Nothing was approved\./)
})

test("a device that never fetches its sign-in is not called signed in, and one that is late appears after Close", async t => {
  const page = await open(t)
  const approve = async () => {
    await page.press("Sign in another device")
    await page.type(code)
    await page.press("Continue")
    await page.press("Approve")
    await page.pin("2580")
  }
  page.phone.codeEnds = 0
  await approve()
  await settle(2_200)
  assert.match(page.text(), /Firefox on Windows did not answer in time\. It was not signed in\./)
  await page.press("Close")
  page.phone.codeEnds = 9
  page.phone.approved = false
  await approve()
  await page.press("Close")
  page.phone.devices = [firefox]
  await settle(2_200)
  assert.ok(page.button("Sign out Firefox on Windows"))
})

test("a phone that cannot read the list after the code has ended says nothing about the device until it can", async t => {
  const page = await open(t)
  await page.press("Sign in another device")
  await page.type(code)
  page.phone.codeEnds = 0
  await page.press("Continue")
  await page.press("Approve")
  page.phone.unread = refused("sign_ins_not_reached", "No internet.")
  await page.pin("2580")
  await settle(2_200)
  assert.doesNotMatch(page.text(), /It was not signed in/)
  page.phone.unread = null
  page.phone.devices = [firefox]
  await settle(2_200)
  assert.match(page.text(), /Firefox on Windows is signed in\./)
})

test("a phone that is not signed in to Cloud hides Sign in another device", async t => {
  const page = await open(t, { unread: refused("sign_ins_not_linked", "This phone is not linked to your account. Link it in Settings, Machines.") })
  assert.equal(Boolean(page.button("Sign in another device")), false)
  assert.equal(page.text().trim(), "")
})

test("a phone that cannot read its state says why, and goes on when it can", async t => {
  const page = await open(t, { unread: refused("sign_ins_offline", "No internet.") })
  await page.press("Sign in another device")
  assert.match(page.text(), /No internet\./)
  page.phone.unread = null
  await settle(2_200)
  assert.ok(document.querySelector('[aria-label="Code on the new device"]'))
})

test("a browser elsewhere never shows it and asks nothing", async t => {
  const page = await open(t, { ownScreen: false, devices: [firefox] })
  assert.equal(page.text().trim(), "")
  assert.equal(page.looks(), 0)
})

test("phone sign-ins routes requests through the data client preserving navigator receiver binding", async t => {
  const seen: { self: unknown; kernel: KernelId }[] = []
  const navigator = {
    tag: "nav-receiver",
    async requestKernel(this: { tag?: string }, id: KernelId) {
      seen.push({ self: this, kernel: id })
      return { Device: { result: { op: "sign_ins", sign_ins: { kind: "state", permission: "on", pin_configured: true, devices: [] } } } }
    },
  } as unknown as Navigator
  const store = createDataStore({ principal: "person-1", persistence: null })
  store.put(deviceLockResource, kernelId, undefined, {
    pin_configured: true, pin_length: 4, locked: false, chariox_locked: false, shell_locked: false, screen_blanked: false, failed_attempts: 0,
    enforced_for_client: true,
  })
  const kernels = [{ id: kernelId, name: "Sam's phone", shared: false, connectivity: { state: "connected", protocol: phoneSignInsMinimumProtocolVersion }, projects: [] }] as unknown as OutlineKernel[]
  const host = document.createElement("div")
  document.body.append(host)
  const root = createRoot(host)
  t.after(async () => { await act(async () => { root.unmount() }); host.remove() })
  await act(async () => { root.render(<DataProvider store={store}><PhoneSignIns navigator={navigator} kernels={kernels} onOpenLock={() => {}} /></DataProvider>) })
  await settle()
  assert.equal(seen.length, 1)
  assert.equal(seen[0]?.self, navigator)
  assert.equal(seen[0]?.kernel, kernelId)
})
