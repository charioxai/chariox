// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Row 1124: local-first Mode A phone boot without Chariox Cloud sign-in.
// Covers: kiosk phone status bar + Lock Screen + proactive SIM PIN prompt using localKernelId even without &machine= in URL,
// Settings -> Machines clean status (no "Last seen unknown", no broken Remove on own local machine), and Mode A/kiosk URL preservation.
import "./test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { kioskPhone } from "./kiosk-links.js"
import { FakeKernel, id, mount } from "./shell-test-support.js"

const phoneEntry = {
  kernelId: id("phone-1"),
  machineId: "oneplus-6",
  displayName: "This phone",
  issuer: "kernel" as const,
  presence: "online" as const,
}

test("row 1124: Mode A kiosk phone mounts status bar, lock screen, and SIM PIN prompt from localKernelId without &machine= in URL", async t => {
  const phone = new FakeKernel(id("phone-1"))
  let locked = true
  const push = async (area: string, result: unknown) => {
    const data = { result }
    await act(async () => phone.emit({
      event: "kernel_resource_changed",
      resource: area ? "device_area" : "device_areas",
      params: area ? { area } : {},
      revision: JSON.stringify(data),
      body: { snapshot: { data } },
    } as never))
  }
  const baseSend = phone.send.bind(phone)
  phone.send = async function<T>(request: Parameters<typeof baseSend>[0]): Promise<T> {
    if ("Device" in request) {
      const command = (request.Device as { command: Record<string, unknown> }).command
      if (command.op === "lock" && command.action === "unlock") {
        locked = false
        const nextLock = {
          op: "lock",
          lock: {
            pin_configured: true,
            locked: false,
            chariox_locked: false,
            shell_locked: false,
            screen_blanked: false,
            auto_lock_secs: 300,
            failed_attempts: 0,
            enforced_for_client: true,
            do_not_disturb: false,
          },
        }
        return { Device: { result: nextLock } } as T
      }
    }
    return baseSend<T>(request)
  }

  const { doc } = await mount(t, {
    compact: true,
    url: "http://127.0.0.1:44123/terminal?local_ui=1&kiosk=1&top_inset=32",
    localKernelId: id("phone-1"),
    principal: "local-ui:phone-1",
    kernels: [phone],
    entries: [phoneEntry],
  })
  await act(async () => phone.setStatus({ state: "ready", protocol: 1041 }))

  // Kiosk phone status bar mounts from localKernelId even when &machine= was omitted from the URL.
  assert.ok(doc.querySelector(".phone-status-bar"), "PhoneStatusBar mounts for Mode A kiosk phone without &machine=")
  assert.equal(doc.querySelector("[data-settings-window]"), null, "never opens Settings/sign-in on start when local phone is present")

  await push("", {
    op: "areas",
    areas: [
      { area: "lock", availability: { state: "available", service: "chariox" } },
      { area: "modem", availability: { state: "available", service: "ModemManager" } },
    ],
  })
  await push("lock", {
    op: "lock",
    lock: {
      pin_configured: true,
      locked: true,
      chariox_locked: true,
      shell_locked: false,
      screen_blanked: false,
      auto_lock_secs: 300,
      failed_attempts: 0,
      enforced_for_client: true,
      do_not_disturb: false,
    },
  })
  await push("modem", {
    op: "mobile",
    mobile: {
      sim: { state: "pin_required", retries_left: 3 },
      registration: "none",
      signal_percent: 0,
      data_enabled: false,
      data_connected: false,
      data_roaming_allowed: false,
    },
  })

  for (let i = 0; i < 8 && !doc.querySelector("[data-device-lock-screen]"); i += 1) {
    await act(async () => { await Promise.resolve() })
  }
  assert.ok(doc.querySelector("[data-device-lock-screen]"), "locked Mode A phone boots straight into lock screen")
  assert.equal(doc.querySelector("[data-sim-pin-sheet]"), null, "SIM PIN prompt waits behind device lock screen")

  // Unlocking device transitions straight to proactive SIM PIN prompt over Phone Home (no sign-in page).
  await push("lock", {
    op: "lock",
    lock: {
      pin_configured: true,
      locked: false,
      chariox_locked: false,
      shell_locked: false,
      screen_blanked: false,
      auto_lock_secs: 300,
      failed_attempts: 0,
      enforced_for_client: true,
      do_not_disturb: false,
    },
  })
  for (let i = 0; i < 8 && !doc.querySelector("[data-sim-pin-sheet]"); i += 1) {
    await act(async () => { await Promise.resolve() })
  }
  assert.equal(doc.querySelector("[data-device-lock-screen]"), null, "lock screen clears on unlock")
  assert.ok(doc.querySelector("[data-sim-pin-sheet][data-sim-unlock-mode='pin']"), "SIM PIN prompt appears after unlock")
  assert.equal(locked, true)
})

test("row 1431: a kiosk phone locked without a PIN shows the lock screen and a swipe up unlocks it with no PIN prompt", async t => {
  const phone = new FakeKernel(id("phone-1"))
  const lockState = (locked: boolean) => ({
    op: "lock",
    lock: {
      pin_configured: false,
      locked,
      chariox_locked: locked,
      shell_locked: false,
      screen_blanked: false,
      failed_attempts: 0,
      enforced_for_client: true,
      do_not_disturb: false,
    },
  })
  const unlockPins: unknown[] = []
  const baseSend = phone.send.bind(phone)
  phone.send = async function<T>(request: Parameters<typeof baseSend>[0]): Promise<T> {
    if ("Device" in request) {
      const command = (request.Device as { command: Record<string, unknown> }).command
      if (command.op === "lock" && command.action === "unlock") {
        unlockPins.push(command.pin)
        return { Device: { result: lockState(false) } } as T
      }
    }
    return baseSend<T>(request)
  }
  const push = async (area: string, result: unknown) => {
    const data = { result }
    await act(async () => phone.emit({
      event: "kernel_resource_changed",
      resource: area ? "device_area" : "device_areas",
      params: area ? { area } : {},
      revision: JSON.stringify(data),
      body: { snapshot: { data } },
    } as never))
  }
  const { doc } = await mount(t, {
    compact: true,
    url: "http://127.0.0.1:44123/terminal?local_ui=1&kiosk=1&top_inset=32",
    localKernelId: id("phone-1"),
    principal: "local-ui:phone-1",
    kernels: [phone],
    entries: [phoneEntry],
  })
  await act(async () => phone.setStatus({ state: "ready", protocol: 1041 }))
  await push("", { op: "areas", areas: [{ area: "lock", availability: { state: "available", service: "chariox" } }] })
  await push("lock", lockState(true))
  const lockScreen = () => doc.querySelector<HTMLElement>("[data-device-lock-screen]")
  for (let i = 0; i < 8 && !lockScreen(); i += 1) {
    await act(async () => { await Promise.resolve() })
  }
  const screen = lockScreen()
  assert.ok(screen, "the lock screen shows without a PIN configured")
  assert.ok(doc.querySelector("[data-lock-clock]"), "the cover shows the clock")

  const View = doc.defaultView!
  const swipe = async (type: string, clientY: number) => {
    await act(async () => { screen.dispatchEvent(new View.MouseEvent(type, { bubbles: true, cancelable: true, clientY })) })
  }
  await swipe("pointerdown", 700)
  await swipe("pointerup", 690)
  assert.deepEqual(unlockPins, [], "a tap does not unlock")
  await swipe("pointerdown", 700)
  await swipe("pointerup", 500)
  for (let i = 0; i < 8 && lockScreen(); i += 1) {
    await act(async () => { await Promise.resolve() })
  }
  assert.deepEqual(unlockPins, [""], "the swipe unlocks once, with an empty PIN")
  assert.equal(lockScreen(), null, "the lock screen is gone after the swipe")
})

for (const kiosk of [true, false]) test(kiosk
  ? "row 1524: the kiosk phone's page leaves the auto-lock time to the kernel, and Power locks at once"
  : "row 1524: without a kiosk the page itself locks the chosen time after the last touch", async t => {
  const phone = new FakeKernel(id("phone-1"))
  const lockState = (locked: boolean) => ({
    op: "lock",
    lock: {
      pin_configured: false,
      locked,
      chariox_locked: locked,
      shell_locked: false,
      screen_blanked: false,
      auto_lock_secs: 60,
      failed_attempts: 0,
      enforced_for_client: true,
      do_not_disturb: false,
    },
  })
  let locks = 0
  const baseSend = phone.send.bind(phone)
  phone.send = async function<T>(request: Parameters<typeof baseSend>[0]): Promise<T> {
    if ("Device" in request) {
      const command = (request.Device as { command: Record<string, unknown> }).command
      if (command.op === "lock" && command.action === "lock") {
        locks += 1
        return { Device: { result: lockState(true) } } as T
      }
    }
    return baseSend<T>(request)
  }
  const { doc } = await mount(t, {
    compact: true,
    url: `http://127.0.0.1:44123/terminal?local_ui=1${kiosk ? "&kiosk=1&top_inset=32" : ""}`,
    localKernelId: id("phone-1"),
    principal: "local-ui:phone-1",
    kernels: [phone],
    entries: [phoneEntry],
  })
  await act(async () => phone.setStatus({ state: "ready", protocol: 1041 }))
  // The auto-lock timer is the only 60 s timer of the page: keep it and fire it by hand.
  const realSet = globalThis.setTimeout, realClear = globalThis.clearTimeout
  const armed = new Map<object, () => void>()
  t.after(async () => { globalThis.setTimeout = realSet; globalThis.clearTimeout = realClear })
  globalThis.setTimeout = ((fn: () => void, ms?: number, ...rest: unknown[]) => {
    if (ms !== 60_000 || !new Error().stack?.includes("use-lock-enforcement")) return realSet(fn, ms, ...rest)
    const handle = {}
    armed.set(handle, fn)
    return handle
  }) as unknown as typeof setTimeout
  globalThis.clearTimeout = ((handle: never) => { if (!armed.delete(handle)) realClear(handle) }) as typeof clearTimeout

  const data = { result: lockState(false) }
  await act(async () => phone.emit({
    event: "kernel_resource_changed",
    resource: "device_area",
    params: { area: "lock" },
    revision: JSON.stringify(data),
    body: { snapshot: { data } },
  } as never))
  const touch = () => act(async () => { doc.body.dispatchEvent(new (doc.defaultView!.Event)("pointerdown", { bubbles: true })) })
  if (kiosk) {
    await touch()
    assert.equal(armed.size, 0, "a page cannot see the use of other pages, so it keeps no time")
    assert.equal(locks, 0)
    await act(async () => { doc.body.dispatchEvent(new (doc.defaultView!.KeyboardEvent)("keydown", { key: "Power", bubbles: true })) })
  } else {
    assert.equal(armed.size, 1, "the time runs while the screen is on")
    const first = [...armed.keys()][0]
    await touch()
    assert.equal(armed.size, 1)
    assert.notEqual([...armed.keys()][0], first, "a touch starts the time again")
    assert.equal(locks, 0)
    await act(async () => { [...armed.values()][0]!() })
  }
  assert.equal(locks, 1, "the kernel is asked to lock once")
  for (let i = 0; i < 8 && !doc.querySelector("[data-device-lock-screen]"); i += 1) {
    await act(async () => { await Promise.resolve() })
  }
  assert.ok(doc.querySelector("[data-device-lock-screen]"), "the lock screen shows without a PIN")
})

test("row 1124: Settings -> Machines hides Remove on local phone and omits Last seen unknown on Mode A", async t => {
  const phone = new FakeKernel(id("phone-1"))
  const { doc, click } = await mount(t, {
    compact: true,
    url: "http://127.0.0.1:44123/terminal?local_ui=1&kiosk=1&top_inset=32&machine=phone-1",
    localKernelId: id("phone-1"),
    principal: "local-ui:phone-1",
    kernels: [phone],
    entries: [phoneEntry],
  })
  await act(async () => phone.setStatus({ state: "ready", protocol: 1041 }))

  await click("[data-dock-item='settings']")
  for (let i = 0; i < 8 && !doc.querySelector("[data-settings-section='machines']"); i += 1) {
    await act(async () => { await Promise.resolve() })
  }
  await click("[data-settings-section='machines']")
  for (let i = 0; i < 8 && !doc.querySelector("[data-settings-kernel='phone-1']"); i += 1) {
    await act(async () => { await Promise.resolve() })
  }

  const row = doc.querySelector<HTMLElement>("[data-settings-kernel='phone-1']")!
  assert.ok(row, "local phone row renders in Settings -> Machines")
  assert.doesNotMatch(row.textContent ?? "", /Last seen unknown/i, "Mode A local phone never shows 'Last seen unknown'")
  assert.match(row.textContent ?? "", /Connected/)
  assert.equal(row.querySelector("button[aria-label^='Remove ']"), null, "Mode A local phone has no broken Remove button")
})

test("row 1124: Settings -> Machines never offers Remove for localKernelId even alongside removable Cloud machines", async t => {
  const phone = new FakeKernel(id("phone-1"))
  const remote = new FakeKernel(id("desk-1"))
  const forgotten: string[] = []
  const mixed = await mount(t, {
    compact: true,
    url: "http://127.0.0.1:44123/terminal?local_ui=1&kiosk=1&top_inset=32&machine=phone-1",
    localKernelId: id("phone-1"),
    principal: "user-1",
    kernels: [phone, remote],
    directory: {
      list: async () => [
        phoneEntry,
        { kernelId: id("desk-1"), displayName: "Studio", issuer: "cloud", presence: "online", heartbeatAt: Date.now() - 5_000 },
      ],
      onChanged: () => () => {},
      forget: async kernelId => { forgotten.push(kernelId) },
    },
  })
  await act(async () => {
    phone.setStatus({ state: "ready", protocol: 1041 })
    remote.setStatus({ state: "ready", protocol: 1041 })
  })
  await mixed.click("[data-dock-item='settings']")
  for (let i = 0; i < 8 && !mixed.doc.querySelector("[data-settings-section='machines']"); i += 1) {
    await act(async () => { await Promise.resolve() })
  }
  await mixed.click("[data-settings-section='machines']")
  for (let i = 0; i < 8 && !mixed.doc.querySelector("[data-settings-kernel='desk-1']"); i += 1) {
    await act(async () => { await Promise.resolve() })
  }
  const phoneRow = mixed.doc.querySelector<HTMLElement>("[data-settings-kernel='phone-1']")!
  const remoteRow = mixed.doc.querySelector<HTMLElement>("[data-settings-kernel='desk-1']")!
  assert.equal(phoneRow.querySelector("button[aria-label^='Remove ']"), null, "local phone never offers Remove even with Cloud machines")
  assert.ok(remoteRow.querySelector("button[aria-label='Remove Studio']"), "remote Cloud machine still offers Remove")
  assert.deepEqual(forgotten, [])
})

test("row 1124: startup-target URL cleanup preserves Mode A local_ui and kiosk query params", async t => {
  const phone = new FakeKernel(id("phone-1"))
  const { doc } = await mount(t, {
    compact: true,
    url: "http://127.0.0.1:44123/settings?local_ui=1&kiosk=1&top_inset=32&machine=phone-1",
    localKernelId: id("phone-1"),
    principal: "local-ui:phone-1",
    kernels: [phone],
    entries: [phoneEntry],
  })
  await act(async () => phone.setStatus({ state: "ready", protocol: 1041 }))
  const nextUrl = new URL(doc.defaultView!.location.href)
  assert.equal(nextUrl.pathname, "/terminal", "startup target pathname is reset to /terminal")
  assert.equal(nextUrl.searchParams.get("local_ui"), "1", "local_ui=1 is preserved")
  assert.equal(nextUrl.searchParams.get("kiosk"), "1", "kiosk=1 is preserved")
  assert.equal(nextUrl.searchParams.get("top_inset"), "32", "top_inset is preserved")
  assert.equal(nextUrl.searchParams.get("machine"), "phone-1", "machine is preserved")
})

test("row 1124: kioskPhone resolves live localKernelId before persisting local_wifi and overrides stale localStorage machine", async t => {
  const phone = new FakeKernel(id("phone-1"))
  const { doc } = await mount(t, {
    compact: true,
    url: "http://127.0.0.1:44123/terminal?local_ui=1&kiosk=1&top_inset=32&local_wifi=1",
    localKernelId: id("phone-1"),
    principal: "local-ui:phone-1",
    kernels: [phone],
    entries: [phoneEntry],
    beforeStart: ({ doc: startDoc }) => {
      startDoc.defaultView!.localStorage.setItem("chariox.kiosk.machine", "stale-old-phone")
    },
  })
  await act(async () => phone.setStatus({ state: "ready", protocol: 1041 }))

  const view = doc.defaultView!
  assert.equal(view.localStorage.getItem("chariox.kiosk.machine"), "phone-1", "live localKernelId overrides stale localStorage machine")
  assert.equal(view.sessionStorage.getItem("chariox.kiosk.wifi"), "phone-1", "local_wifi binds to resolved localKernelId")
  const reloaded = kioskPhone(view, "http://127.0.0.1:44123/terminal?local_ui=1", "phone-1")
  assert.deepEqual(reloaded, { machine: "phone-1", localWifi: true, height: 32 }, "localWifi and machine survive reload without query params")
})
