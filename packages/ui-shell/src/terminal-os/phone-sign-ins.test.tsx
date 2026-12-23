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
const firefox: SignedInDevice = {
  id: "s1", device: "Firefox on Windows", place: "Ghent, Belgium", phone_name: "Sam's phone",
  signed_in_at: "2026-12-23T19:21:00.000Z", expires_at: "2027-01-22T19:21:00.000Z",
}
const refused = (reason: string, message: string) => Object.assign(new Error(message), { code: reason })
const settle = (ms = 0) => act(async () => { await new Promise(done => setTimeout(done, ms)) })

/** The page on a phone whose machine answers as `phone` says; `asked` keeps every request but the regular look. */
async function open(t: TestContext, options: { readonly ownScreen?: boolean; readonly permission?: SignInsPermission; readonly pin?: boolean; readonly devices?: SignedInDevice[] } = {}) {
  const phone = { permission: options.permission ?? "on", pin: options.pin ?? true, devices: options.devices ?? [], fails: null as Error | null }
  const asked: Record<string, unknown>[] = []
  let looks = 0, lockOpened = 0
  const answer = (command: Record<string, unknown>) => {
    if (command.action === "status") { looks++; return { kind: "state", permission: phone.permission, pin_configured: phone.pin, devices: phone.devices } }
    asked.push(command)
    if (phone.fails) throw phone.fails
    switch (command.action) {
      case "show_code": return { kind: "waiting", waiting: { code, device: firefox.device, requested_at: "2026-12-23T19:20:00.000Z", expires_at: "2026-12-23T19:30:00.000Z", signed_in_for_days: 30 } }
      case "approve": phone.devices = [firefox]; return { kind: "approved", device: firefox.device }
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
  assert.match(page.text(), /Firefox on Windows is signed in\./)
  await page.press("Close")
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
  assert.match(page.text(), /This phone may not sign in other devices yet\..*Go to Settings, Machines, Sam's phone\./)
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

test("an approval without an answer is not called done or failed before the phone knows", async t => {
  const page = await open(t)
  await page.press("Sign in another device")
  await page.type(code)
  await page.press("Continue")
  await page.press("Approve")
  page.phone.fails = refused("sign_ins_unsure", "We don't know yet if it worked.")
  await page.pin("2580")
  assert.match(page.text(), /We don’t know yet if it worked\./)
  page.phone.devices = [firefox]
  await settle(2_200)
  assert.match(page.text(), /Firefox on Windows is signed in\./)
})

test("a browser elsewhere never shows it and asks nothing", async t => {
  const page = await open(t, { ownScreen: false, devices: [firefox] })
  assert.equal(page.text().trim(), "")
  assert.equal(page.looks(), 0)
})
