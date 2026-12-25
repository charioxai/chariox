// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "./test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { createDataStore, deviceAreasResource, deviceMobileResource } from "@chariox/terminal-domain"
import { appears } from "./appears-test-support.js"
import { FakeKernel, id, memoryResourcePersistence, mount } from "./shell-test-support.js"

const url = "https://app.test/terminal?kiosk=1&top_inset=32&machine=k1"
const entries = [{ kernelId: id("k1"), machineId: "machine-1", displayName: "Phone", issuer: "cloud", presence: "online" }] as const

test("the kiosk follows its own machine's device feed across windows and hides missing areas", async t => {
  const { doc, kernel, openRoom } = await mount(t, { compact: true, url, entries: [...entries] })
  await act(async () => kernel.setStatus({ state: "ready", protocol: 1040 }))
  const bar = await appears(() => doc.querySelector(".phone-status-bar"), "the phone status bar shows")
  assert.match(bar.querySelector("time")!.textContent!, /^\d\d:\d\d$/)
  const push = async (area: string, result: unknown) => {
    const data = { result }
    await act(async () => kernel.emit({ event: "kernel_resource_changed", resource: area ? "device_area" : "device_areas",
      params: area ? { area } : {}, revision: JSON.stringify(data), body: { snapshot: { data } } } as never))
  }
  const areas = (names: string[]) => push("", { op: "areas", areas: names.map(area => ({ area, availability: { state: "available", service: "test" } })) })
  await areas(["power", "network", "modem", "bluetooth", "sound"])
  const battery = (state: string) => push("power", { op: "power", power: { battery_percent: 76, state, on_external_power: state === "charging", warning: "none" } })
  await battery("charging")
  const mobile = (enabled: boolean) => push("modem", { op: "mobile", mobile: { sim: { state: "ready" }, registration: "home", signal_percent: 52, data_enabled: enabled, data_connected: enabled, data_roaming_allowed: false } })
  await mobile(true)
  await push("network", { op: "wifi", wifi: { enabled: true, radio_available: true, networks: [{ ssid: "Home", connected: true, saved: true, security: "password", strength: 89 }] } })
  await push("sound", { op: "sound", sound: { outputs: [{ id: 1, name: "Speaker", default: true, volume_percent: 40, muted: true }], inputs: [] } })
  const bluetooth = (enabled: boolean) => push("bluetooth", { op: "bluetooth", bluetooth: { enabled, devices: [], discovering: false } })
  await bluetooth(true)
  const has = (label: string) => !!bar.querySelector(`[aria-label="${label}"]`)
  for (const label of ["Battery 76 percent, charging", "Mobile signal 52 percent, 3 of 4 bars", "Mobile data on", "Wi-Fi 89 percent, 4 of 4 bars", "Bluetooth on", "Sound muted"]) assert.ok(has(label), label)
  await openRoom()
  assert.ok(doc.querySelector(".phone-status-bar") === bar)
  await battery("discharging")
  await bluetooth(false)
  await mobile(false)
  assert.ok(has("Battery 76 percent"))
  assert.ok(!has("Bluetooth on") && !has("Mobile data on"))
  await areas(["network"])
  assert.ok(!has("Battery 76 percent") && has("Wi-Fi 89 percent, 4 of 4 bars"))
  assert.deepEqual(kernel.resourceWatches.filter(w => w.resource === "device_area").map(w => w.params.area).sort(), ["lock", "network"])
})

test("the Wi-Fi bars follow the link: full from about -67 dBm, and no weak bar while the strength is not measured", async t => {
  const { doc, kernel } = await mount(t, { compact: true, url, entries: [...entries] })
  await act(async () => kernel.setStatus({ state: "ready", protocol: 1041 }))
  const push = async (area: string, result: unknown) => {
    const data = { result }
    await act(async () => kernel.emit({ event: "kernel_resource_changed", resource: area ? "device_area" : "device_areas",
      params: area ? { area } : {}, revision: JSON.stringify(data), body: { snapshot: { data } } } as never))
  }
  await push("", { op: "areas", areas: [{ area: "network", availability: { state: "available", service: "test" } }] })
  const drawn = async (strength: number) => {
    await push("network", { op: "wifi", wifi: { enabled: true, radio_available: true, networks: [{ ssid: "Home", connected: true, saved: true, security: "password", strength }] } })
    const icon = doc.querySelector(".phone-status-bar [aria-label^='Wi-Fi']")!
    return [icon.getAttribute("aria-label"), ...[...icon.querySelectorAll("path")].map(arc => Number(arc.getAttribute("opacity")))]
  }
  assert.deepEqual(await drawn(53), ["Wi-Fi 53 percent, 4 of 4 bars", 1, 1, 1])
  assert.deepEqual(await drawn(52), ["Wi-Fi 52 percent, 3 of 4 bars", 1, 1, .25])
  assert.deepEqual(await drawn(44), ["Wi-Fi 44 percent, 2 of 4 bars", 1, .25, .25])
  assert.deepEqual(await drawn(37), ["Wi-Fi 37 percent, 1 of 4 bars", .25, .25, .25])
  assert.deepEqual(await drawn(0), ["Wi-Fi connected", .6, .6, .6])
})

for (const [name, compact, address] of [
  ["desktop", false, url], ["ordinary phone", true, url.replace("kiosk=1", "kiosk=0")],
  ["missing machine", true, url.split("&machine")[0]], ["invalid inset", true, url.replace("32", "-1")],
] as const) test(`no bar or device watches on ${name}`, async t => {
  const { doc, kernel } = await mount(t, { compact, url: address, entries: [...entries] })
  assert.ok(doc.querySelector(".phone-status-bar") === null)
  assert.ok(!kernel.resourceWatches.some(w => w.resource.startsWith("device_")))
})

test("the kiosk ignores a different machine even when it is the only one", async t => {
  const { doc, kernel } = await mount(t, { compact: true, url: url.replace("machine=k1", "machine=other"), entries: [...entries] })
  await appears(() => doc.querySelector(".phone-status-bar time"), "the phone status bar shows")
  assert.ok(!kernel.resourceWatches.some(w => w.resource.startsWith("device_")))
})

test("a modem that stopped for good asks for a restart until it is back", async t => {
  const { doc, kernel } = await mount(t, { compact: true, url, entries: [...entries] })
  await act(async () => kernel.setStatus({ state: "ready", protocol: 1041 }))
  const modem = async (availability: object) => {
    const data = { result: { op: "areas", areas: [{ area: "modem", availability }] } }
    await act(async () => kernel.emit({ event: "kernel_resource_changed", resource: "device_areas", params: {},
      revision: JSON.stringify(data), body: { snapshot: { data } } } as never))
  }
  const notice = () => doc.querySelector("[data-modem-stopped]")?.textContent
  await modem({ state: "available", service: "ModemManager" })
  assert.equal(notice(), undefined)
  await modem({ state: "absent", reason: "ModemManager is not running on this machine." })
  assert.equal(notice(), undefined, "a modem that restarts comes back by itself")
  await modem({ state: "absent", reason: "Calls and Wi-Fi stopped. Restart your phone." })
  assert.equal(notice(), "Calls and Wi-Fi stopped. Restart your phone.")
  const lock = async (locked: boolean, screen_blanked = false) => {
    const data = { result: { op: "lock", lock: { pin_configured: true, locked, chariox_locked: locked, shell_locked: false, screen_blanked, failed_attempts: 0, enforced_for_client: true } } }
    await act(async () => kernel.emit({ event: "kernel_resource_changed", resource: "device_area", params: { area: "lock" },
      revision: JSON.stringify(data), body: { snapshot: { data } } } as never))
  }
  await lock(true)
  assert.equal(doc.querySelector(".phone-status-bar")?.getAttribute("data-locked"), "true")
  assert.equal(notice(), "Calls and Wi-Fi stopped. Restart your phone.", "the locked phone says the same")
  assert.equal(doc.querySelector("[data-modem-stopped]")?.closest("[aria-hidden],[inert]"), null, "and it is read aloud")
  await lock(true, true)
  assert.equal(notice(), undefined, "a dark screen stays dark")
  await lock(false)
  await modem({ state: "available", service: "ModemManager" })
  assert.equal(notice(), undefined)
})

test("after a restart the page does not repeat the stopped modem it remembers", async t => {
  const areas = [{ area: "modem", availability: { state: "absent", reason: "Calls and Wi-Fi stopped. Restart your phone." } }]
  const persistence = memoryResourcePersistence()
  await persistence.write([{ kind: "put", record: { principal: "person-1", kernel: id("k1"), resource: "device.areas", params: "", data: areas, revision: "r1", fetchedAt: 1, confirmedAt: 1, schema: 1 } }])
  const data = createDataStore({ principal: "person-1", persistence, remembered: await persistence.readAll("person-1") })
  assert.equal(data.view(deviceAreasResource, id("k1"), undefined).state, "data")
  const { doc, kernel } = await mount(t, { compact: true, url, entries: [...entries], data, persistence })
  assert.ok(doc.querySelector(".phone-status-bar"))
  assert.equal(doc.querySelector("[data-modem-stopped]"), null)
  await act(async () => kernel.setStatus({ state: "ready", protocol: 1041 }))
  await act(async () => kernel.emit({ event: "kernel_resource_changed", resource: "device_areas", params: {}, revision: "r2", body: { snapshot: { data: { result: { op: "areas", areas } } } } } as never))
  assert.ok(doc.querySelector("[data-modem-stopped]"), "until the kernel says it again")
})

for (const gap of [false, true]) test(`SIM removal and insertion update the phone status bar ${gap ? "across modem restarts" : "immediately"}`, async t => {
  const { doc, kernel, navigator } = await mount(t, { compact: true, url, entries: [...entries] })
  await act(async () => kernel.setStatus({ state: "ready", protocol: 1041 }))
  const bar = await appears(() => doc.querySelector(".phone-status-bar"), "the phone status bar shows")
  const push = async (area: string, result: unknown) => {
    const data = { result }
    await act(async () => kernel.emit({
      event: "kernel_resource_changed",
      resource: area ? "device_area" : "device_areas",
      params: area ? { area } : {},
      revision: JSON.stringify(data),
      body: { snapshot: { data } },
    } as never))
  }
  const modem = (available: boolean) => push("", {
    op: "areas", areas: [{ area: "modem", availability: available
      ? { state: "available", service: "ModemManager" }
      : { state: "absent", reason: "No modem" } }],
  })
  await modem(true)
  // Another subscriber can receive the new reading before the status bar learns the modem is back.
  if (gap) t.after(navigator.watchKernelResource(id("k1"), deviceMobileResource, undefined, { area: "modem" }, () => {}))
  await push("modem", {
    op: "mobile",
    mobile: { sim: { state: "ready" }, operator: "o2 - de", registration: "home", access_technology: "4g", signal_percent: 60, data_enabled: true, data_connected: true, data_roaming_allowed: false },
  })
  assert.ok(bar.querySelector("[aria-label='Mobile signal 60 percent, 3 of 4 bars']"))
  assert.ok(!bar.querySelector("[data-sim-indicator]"))

  assert.ok(!doc.querySelector(".toast"), "the initial state is quiet")
  if (gap) {
    await modem(false)
    assert.ok(!bar.querySelector("[aria-label^='Mobile signal']"), "mobile data really left the feed")
    assert.ok(!bar.querySelector("[data-sim-indicator]"))
    assert.ok(!doc.querySelector(".toast"), "a lost feed does not mean removal")
  }
  if (gap) {
    await modem(true)
    assert.ok(!bar.querySelector("[aria-label^='Mobile signal']"), "returning modem cannot reuse stale registration")
    await modem(false)
  }
  // SIM removed: status bar replaces signal bars with No SIM immediately.
  await push("modem", {
    op: "mobile",
    mobile: { sim: { state: "missing" }, registration: "none", signal_percent: 0, data_enabled: false, data_connected: false, data_roaming_allowed: false },
  })
  if (gap) await modem(true)
  assert.equal(doc.querySelector(".toast")?.textContent, "No SIM card · Emergency calls only")
  assert.equal(bar.querySelector("[data-sim-indicator='missing']")?.textContent, "No SIM")
  assert.ok(bar.querySelector("[aria-label='No SIM card']"))
  assert.ok(!bar.querySelector("[aria-label^='Mobile signal']"))
  assert.ok(!bar.querySelector("[aria-label='Mobile data on']"))

  if (gap) await modem(false)
  // SIM inserted: status bar restores signal bars immediately and shared toast shows clean carrier name (never raw "- de").
  await push("modem", {
    op: "mobile",
    mobile: { sim: { state: "ready" }, operator: "o2 - de", registration: "home", access_technology: "4g", signal_percent: 80, data_enabled: true, data_connected: true, data_roaming_allowed: false },
  })
  if (gap) await modem(true)
  assert.ok(!bar.querySelector("[data-sim-indicator]"))
  assert.ok(bar.querySelector("[aria-label='Mobile signal 80 percent, 4 of 4 bars']"))
  assert.match(doc.querySelector(".toast")?.textContent ?? "", /SIM ready · o2(?!\s*-)/)
  if (gap) {
    await push("modem", { op: "mobile", mobile: {
      sim: { state: "ready" }, registration: "searching", signal_percent: 70,
      data_enabled: false, data_connected: false, data_roaming_allowed: false,
    } })
    assert.ok(!bar.querySelector("[aria-label^='Mobile signal']"), "wait for registration before showing bars")
  }
})

test("row 1105: phone screen prompts proactively for SIM PIN and PUK with tries left", async t => {
  const { doc, kernel } = await mount(t, { compact: true, url, entries: [...entries] })
  await act(async () => kernel.setStatus({ state: "ready", protocol: 1041 }))
  const push = async (area: string, result: unknown) => {
    const data = { result }
    await act(async () => kernel.emit({
      event: "kernel_resource_changed",
      resource: area ? "device_area" : "device_areas",
      params: area ? { area } : {},
      revision: JSON.stringify(data),
      body: { snapshot: { data } },
    } as never))
  }
  let simState: { state: "pin_required"; retries_left: number } | { state: "puk_required"; retries_left: number } | { state: "ready" } = {
    state: "pin_required",
    retries_left: 3,
  }
  const currentMobile = () => ({
    op: "mobile",
    mobile: {
      sim: simState,
      ...(simState.state === "ready" ? { operator: "o2 - de", access_technology: "4g" } : {}),
      registration: simState.state === "ready" ? "home" : "none",
      signal_percent: simState.state === "ready" ? 72 : 0,
      data_enabled: false,
      data_connected: false,
      data_roaming_allowed: false,
    },
  })
  const sentCommands: Record<string, unknown>[] = []
  const baseSend = kernel.send.bind(kernel)
  kernel.send = async function<T>(request: Parameters<typeof baseSend>[0]): Promise<T> {
    if (!("Device" in request)) return baseSend<T>(request)
    const command = (request.Device as { command: Record<string, unknown> }).command
    sentCommands.push(command)
    if (command.op === "mobile" && command.action === "status") return { Device: { result: currentMobile() } } as T
    if (command.op === "mobile" && command.action === "unlock_sim") {
      simState = { state: "puk_required", retries_left: 10 }
      throw new Error("The SIM is blocked and needs its PUK. (code=sim_puk_required)")
    }
    if (command.op === "mobile" && command.action === "unlock_sim_puk") {
      if (command.puk !== "87654321") {
        simState = { state: "puk_required", retries_left: 9 }
        throw new Error("That SIM PUK is wrong. 9 tries are left before the SIM is permanently blocked. (code=sim_puk_wrong)")
      }
      simState = { state: "ready" }
      return { Device: { result: currentMobile() } } as T
    }
    return { Device: { result: currentMobile() } } as T
  }

  await push("", { op: "areas", areas: [{ area: "modem", availability: { state: "available", service: "ModemManager" } }] })
  await push("modem", currentMobile())
  // Wait for lazy SimUnlockSheet chunk to resolve.
  for (let i = 0; i < 6 && !doc.querySelector("[data-sim-pin-sheet]"); i += 1) {
    await act(async () => { await Promise.resolve() })
  }
  assert.ok(doc.querySelector("[data-sim-pin-sheet][data-sim-unlock-mode='pin']"), "SIM PIN prompt opens proactively on phone screen")
  assert.match(doc.querySelector("[data-sim-tries-left='3']")!.textContent ?? "", /3 tries left/)
  assert.equal((doc.querySelector("[data-sim-pin-sheet]")!.textContent ?? "").match(/3 tries left/g)?.length, 1, "tries left is stated once")
  assert.ok(!doc.querySelector("[data-sim-pin-error]"), "no error styling at rest in PIN mode")

  assert.equal(doc.querySelectorAll(".phone-keypad [data-sim-key]").length, 10)
  assert.ok(!doc.querySelector("[data-sim-key='*'], [data-sim-key='#']"))
  const unlockRow = () => doc.querySelector<HTMLButtonElement>("[data-action=sim-unlock-notice]")
  assert.ok(!unlockRow())
  await act(async () => doc.querySelector<HTMLButtonElement>("[data-action='sim-cancel-unlock']")!.click())
  assert.equal(unlockRow()?.textContent, "SIM locked · Unlock")
  await act(async () => unlockRow()!.click())
  assert.ok(doc.querySelector("[data-sim-pin-sheet]"))
  assert.ok(!unlockRow())
  // The compact status bar shortcut also remains available.
  await act(async () => doc.querySelector<HTMLButtonElement>("[data-action='sim-cancel-unlock']")!.click())
  assert.ok(!doc.querySelector("[data-sim-pin-sheet]"))
  await push("", { op: "areas", areas: [{ area: "modem", availability: { state: "absent", reason: "No modem" } }] })
  await push("", { op: "areas", areas: [{ area: "modem", availability: { state: "available", service: "ModemManager" } }] })
  await push("modem", currentMobile())
  assert.ok(!doc.querySelector("[data-sim-pin-sheet]"), "a temporary modem gap preserves dismissal")
  await push("modem", { op: "mobile", mobile: { ...currentMobile().mobile, sim: { state: "missing" } } })
  await push("modem", currentMobile())
  assert.ok(doc.querySelector("[data-sim-pin-sheet]"), "a real removal and reinsertion re-arms the prompt")
  await act(async () => doc.querySelector<HTMLButtonElement>("[data-action='sim-cancel-unlock']")!.click())
  const reopen = doc.querySelector<HTMLButtonElement>("[data-action='phone-open-sim-unlock']")!
  assert.equal(reopen.textContent, "SIM PIN")
  await act(async () => reopen.click())
  assert.ok(doc.querySelector("[data-sim-pin-sheet][data-sim-unlock-mode='pin']"))

  // Keypad enters PIN without storing digits in React state; wrong final PIN transitions cleanly to PUK mode.
  for (const digit of ["0", "0", "0", "0"]) {
    await act(async () => doc.querySelector<HTMLButtonElement>(`[data-sim-key='${digit}']`)!.click())
  }
  await act(async () => {
    doc.querySelector<HTMLFormElement>("[data-sim-pin-sheet]")!.dispatchEvent(new window.Event("submit", { bubbles: true, cancelable: true }))
    await Promise.resolve()
    await Promise.resolve()
  })
  assert.ok(doc.querySelector("[data-sim-pin-sheet][data-sim-unlock-mode='puk']"), "transitions cleanly to PUK mode")
  assert.match(doc.querySelector("[data-sim-tries-left='10']")!.textContent ?? "", /10 tries left/)
  assert.equal((doc.querySelector("[data-sim-pin-sheet]")!.textContent ?? "").match(/10 tries left/g)?.length, 1, "PUK tries left is stated once")
  assert.ok(!doc.querySelector("[data-sim-pin-error]"), "no error alert or red field borders at rest in PUK mode")

  // Mismatched new PINs stay disabled and do not burn a PUK try.
  const pukInput = doc.querySelector<HTMLInputElement>("[data-sim-puk-input]")!
  const newPinInput = doc.querySelector<HTMLInputElement>("[data-sim-new-pin-input]")!
  const confirmPinInput = doc.querySelector<HTMLInputElement>("[data-sim-confirm-pin-input]")!
  const submitBtn = doc.querySelector<HTMLButtonElement>("[data-action='sim-submit-pin']")!
  await act(async () => {
    pukInput.value = "87654321"; pukInput.dispatchEvent(new window.Event("input", { bubbles: true }))
    newPinInput.value = "2468"; newPinInput.dispatchEvent(new window.Event("input", { bubbles: true }))
    confirmPinInput.value = "1357"; confirmPinInput.dispatchEvent(new window.Event("input", { bubbles: true }))
  })
  assert.equal(submitBtn.disabled, true)
  assert.match(doc.querySelector("[data-sim-pin-error]")!.textContent ?? "", /do not match/)

  // Matching PUK + new PIN unlocks the SIM and closes the prompt.
  await act(async () => {
    confirmPinInput.value = "2468"; confirmPinInput.dispatchEvent(new window.Event("input", { bubbles: true }))
  })
  assert.equal(submitBtn.disabled, false)
  await act(async () => {
    doc.querySelector<HTMLFormElement>("[data-sim-pin-sheet]")!.dispatchEvent(new window.Event("submit", { bubbles: true, cancelable: true }))
    await Promise.resolve()
    await Promise.resolve()
  })
  assert.ok(!doc.querySelector("[data-sim-pin-sheet]"), "prompt closes once SIM is ready")
  assert.ok(doc.querySelector(".phone-status-bar [aria-label='Mobile signal 72 percent, 3 of 4 bars']"))
  assert.ok(sentCommands.some(c => c.action === "unlock_sim_puk" && c.puk === "87654321" && c.new_pin === "2468"))
  assert.equal(doc.body.innerHTML.includes("87654321"), false)
  assert.equal(doc.body.innerHTML.includes("2468"), false)
})

test("the kiosk offers to unlock its own blocked Vault until another client resolves the request", async t => {
  const phone = new FakeKernel(id("k1")), other = new FakeKernel(id("k2"))
  phone.dictation.keyState = "locked"
  const { doc, click } = await mount(t, { compact: true, url, kernels: [phone, other],
    entries: [...entries, { kernelId: id("k2"), displayName: "Desktop", issuer: "cloud", presence: "online" }] })
  await act(async () => {
    phone.setStatus({ state: "ready", protocol: 1040 })
    other.setStatus({ state: "ready", protocol: 1040 })
  })
  const request = {
    surface: "card", card_type: "vault_unlock", id: "unlock", agent_id: "agent-1",
    kind: "choice", level: "critical", title: "Unlock Chariox Vault", message: "Voice needs the Vault.", requested_at_ms: 1,
    choices: [{ id: "unlock_kernel", label: "Until the machine stops", style: "primary", vault_unlock: { kind: "until_kernel_stops" } }],
    custom_choice: { id: "passphrase", label: "Vault passphrase", placeholder: "", min_length: 1, max_length: 512, input_kind: "secret" },
  }
  const update = (machine: FakeKernel, revision: string) => act(async () => {
    machine.emit({ event: "kernel_resource_changed", resource: "person_inbox", params: {}, revision,
      body: { snapshot: { data: machine.personInbox().PersonInbox } } } as never)
  })
  const prompt = () => doc.querySelector("[data-action=phone-unlock-vault]")
  other.interactions = [request]
  await update(other, "remote")
  assert.ok(prompt() === null, "another machine cannot trigger the phone prompt")
  phone.interactions = [request]
  phone.inboxSnoozes.set(request.id, Date.now() + 60_000)
  await update(phone, "snoozed")
  assert.ok(prompt() === null)
  phone.inboxSnoozes.clear()
  await update(phone, "active")
  assert.equal(prompt()?.textContent, "Unlock Vault", "blocked Vault must be actionable on the phone")
  await click("[data-action=phone-unlock-vault]")
  assert.ok(doc.querySelector(".vault-unlock-form input[type=password]"), "opens the phone's masked Vault form")
  phone.interactions = []
  await update(phone, "resolved")
  assert.ok(prompt() === null, "another client unlocked the Vault")
  assert.ok(doc.querySelector(".vault-unlock-form") === null)
  phone.interactions = [request]
  await update(phone, "again")
  await click("[data-action=phone-unlock-vault]")
  await act(async () => {
    const form = doc.querySelector<HTMLFormElement>(".vault-unlock-form")!
    form.querySelector<HTMLInputElement>("input[type=password]")!.value = "fixture-only"
    form.dispatchEvent(new doc.defaultView!.Event("submit", { bubbles: true, cancelable: true }))
  })
  const answers = (machine: FakeKernel) => machine.requests.filter(request => "RespondToInteraction" in request)
  assert.equal(answers(phone).length, 1)
  assert.equal(answers(other).length, 0)
  assert.ok(prompt() === null)
})
