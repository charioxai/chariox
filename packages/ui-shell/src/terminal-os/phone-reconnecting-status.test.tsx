// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "./test-dom.js"
import assert from "node:assert/strict"
import test, { type TestContext } from "node:test"
import { act } from "react"
import { appears } from "./appears-test-support.js"
import { arrangement, id, mount } from "./shell-test-support.js"

const kioskUrl = "https://app.test/terminal?kiosk=1&top_inset=32&machine=k1"
const phoneEntries = [{ kernelId: id("k1"), machineId: "machine-1", displayName: "mobian", issuer: "cloud", presence: "online" }] as const

async function pushDevice(kernel: { emit: (event: never) => void }, area: string, result: unknown) {
  const data = { result }
  await act(async () => kernel.emit({
    event: "kernel_resource_changed",
    resource: area ? "device_area" : "device_areas",
    params: area ? { area } : {},
    revision: JSON.stringify(data),
    body: { snapshot: { data } },
  } as never))
}

test("row 1309: phone shows plain Reconnecting… instead of a silent grey dot during transient drops, hides stale Wi-Fi, and restores cleanly on recovery", async t => {
  const shell = await mount(t, { compact: true, url: kioskUrl, entries: [...phoneEntries] })
  await act(async () => { shell.kernel.setStatus({ state: "ready", protocol: 1041 }) })
  await appears(() => shell.doc.querySelector(".phone-status-bar"), "the phone status bar shows")
  await appears(() => shell.doc.querySelector("[data-machine-chip]"), "the phone shows its machine chip")
  await pushDevice(shell.kernel, "", { op: "areas", areas: [{ area: "network", availability: { state: "available", service: "test" } }] })
  await pushDevice(shell.kernel, "network", { op: "wifi", wifi: { enabled: true, radio_available: true, networks: [{ ssid: "Home", connected: true, saved: true, security: "password", strength: 89 }] } })

  const chip = () => shell.doc.querySelector<HTMLElement>("[data-machine-chip]")!
  const statusBar = () => shell.doc.querySelector<HTMLElement>(".phone-status-bar")!

  assert.equal(chip().textContent, "mobian")
  assert.equal(chip().getAttribute("data-connectivity-state"), null)
  assert.ok(statusBar().querySelector("[aria-label='Wi-Fi 89 percent']"), "Wi-Fi icon shown while connected")

  // Transient Wi-Fi drop: browser reports network offline -> connectivity transitions to reconnecting.
  await act(async () => {
    shell.kernel.setStatus({ state: "reconnecting", reason: "The device is offline.", networkOffline: true })
  })

  assert.equal(chip().getAttribute("data-connectivity-state"), "reconnecting")
  assert.equal(chip().querySelector("[data-connectivity-label='reconnecting']")?.textContent, "Reconnecting…")
  assert.equal(chip().querySelector(".kernel-status-dot")?.className, "kernel-status-dot reconnecting")
  assert.equal(chip().querySelectorAll(".kernel-status-dot line").length, 8, "uses spinner rather than a static grey dot")
  assert.match(chip().getAttribute("aria-label") ?? "", /mobian.*Reconnecting…/)
  assert.doesNotMatch(chip().textContent ?? "", /websocket|relay|error|failed/i)
  assert.ok(!shell.doc.querySelector("[data-phone-connectivity]"), "no duplicate floating pill while chip already shows Reconnecting…")
  assert.ok(!statusBar().querySelector("[aria-label^='Wi-Fi']"), "stale Wi-Fi icon hidden while disconnected")

  // Quick Settings keeps the Wi-Fi tile available while disconnected so the person can toggle or open Wi-Fi settings.
  const win = statusBar().ownerDocument.defaultView!
  await act(async () => {
    const start = new win.Event("touchstart", { bubbles: true, cancelable: true })
    Object.assign(start, { touches: [{ clientX: 120, clientY: 8, identifier: 1 }], changedTouches: [{ clientX: 120, clientY: 8, identifier: 1 }] })
    statusBar().dispatchEvent(start)
    const end = new win.Event("touchend", { bubbles: true, cancelable: true })
    Object.assign(end, { touches: [], changedTouches: [{ clientX: 120, clientY: 105, identifier: 1 }] })
    statusBar().dispatchEvent(end)
  })
  assert.ok(shell.doc.querySelector("dialog[aria-label='Quick settings'] [role=switch][aria-label='Wi-Fi']"), "Quick Settings keeps the Wi-Fi tile while disconnected")

  // Wi-Fi recovers automatically: returns cleanly to the machine name and live Wi-Fi icon.
  await act(async () => { shell.kernel.setStatus({ state: "ready", protocol: 1041 }) })
  assert.equal(chip().textContent, "mobian")
  assert.equal(chip().getAttribute("data-connectivity-state"), null)
  assert.ok(statusBar().querySelector("[aria-label='Wi-Fi 89 percent']"), "Wi-Fi icon restored once connected")
})

async function settleOffline(t: TestContext, deviceOnline: boolean) {
  let now = Date.now()
  const timers = new Map<() => void, number>()
  const shell = await mount(t, {
    compact: true,
    url: kioskUrl,
    entries: [...phoneEntries],
    shell: arrangement([1]),
    now: () => now,
    schedule: (callback, delay) => { timers.set(callback, delay); return () => { timers.delete(callback) } },
  })
  const tick = (ms: number) => act(async () => {
    now += ms
    const statusTimer = [...timers].find(([, delay]) => delay === 1_000)?.[0]
    statusTimer?.()
  })
  const onLine = Object.getOwnPropertyDescriptor(globalThis.navigator, "onLine")
  Object.defineProperty(globalThis.navigator, "onLine", { configurable: true, get: () => deviceOnline })
  t.after(() => { if (onLine) Object.defineProperty(globalThis.navigator, "onLine", onLine); else delete (globalThis.navigator as { onLine?: boolean }).onLine })

  await act(async () => { shell.kernel.setStatus({ state: "ready", protocol: 1041 }) })
  const chip = () => shell.doc.querySelector<HTMLElement>(".phone-controls [data-machine-chip]")!
  await appears(chip, "the phone shows its machine chip")
  assert.equal(chip().textContent, "mobian")

  // Transient drop past grace window -> Reconnecting…
  await act(async () => { shell.kernel.setStatus({ state: "reconnecting", reason: "connection lost" }) })
  await act(async () => { shell.kernel.setStatus({ state: "reconnecting", reason: "disconnected", attemptFailed: true }) })
  await tick(5_001)
  assert.equal(chip().getAttribute("data-connectivity-state"), "reconnecting")
  assert.equal(chip().textContent, "Reconnecting…")

  // Sustained loss past lastKnownKernelMs.
  await tick(70_000)
  await act(async () => { shell.kernel.setStatus({ state: "reconnecting", reason: "retry failed", attemptFailed: true }) })
  return { shell, chip }
}

test("row 1478: this phone's own kernel lost while the device has network reads Reconnecting to this phone…, never Check connection", async t => {
  const { shell, chip } = await settleOffline(t, true)
  assert.equal(chip().getAttribute("data-connectivity-state"), "reconnecting")
  assert.equal(chip().textContent, "Reconnecting…")
  assert.match(chip().getAttribute("aria-label") ?? "", /mobian.*Reconnecting to this phone…/)
  const pill = shell.doc.querySelector<HTMLElement>("[data-phone-connectivity]")
  assert.ok(pill, "shows the reconnecting pill")
  assert.equal(pill.getAttribute("data-phone-connectivity"), "reconnecting")
  assert.equal(pill.getAttribute("role"), "status")
  assert.equal(pill.textContent, "Reconnecting to this phone…")
  assert.ok(!shell.doc.body.textContent?.includes("Check connection"), "never tells the person to check a working network")

  // Recovery clears both.
  await act(async () => {
    shell.navigator.reconnectKernel(id("k1"))
    shell.kernel.setStatus({ state: "ready", protocol: 1041 })
  })
  assert.equal(chip().textContent, "mobian")
  assert.equal(chip().getAttribute("data-connectivity-state"), null)
  assert.ok(!shell.doc.querySelector("[data-phone-connectivity]"))
})

test("row 1309: phone window header shows Offline · Check connection once reconnect settles persistently offline while the device has no network", async t => {
  const { shell, chip } = await settleOffline(t, false)
  assert.equal(chip().getAttribute("data-connectivity-state"), "offline")
  assert.equal(chip().textContent, "Offline")
  assert.match(chip().getAttribute("aria-label") ?? "", /mobian.*Offline\. Check connection\./)
  const pill = shell.doc.querySelector<HTMLElement>("[data-phone-connectivity='offline']")
  assert.ok(pill, "shows calm persistent offline pill")
  assert.equal(pill.getAttribute("role"), "status")
  assert.equal(pill.getAttribute("aria-live"), "polite")
  assert.equal(pill.textContent, "Offline · Check connection")

  // Recovery clears both the Offline label and the glass pill.
  await act(async () => {
    shell.navigator.reconnectKernel(id("k1"))
    shell.kernel.setStatus({ state: "ready", protocol: 1041 })
  })
  assert.equal(chip().textContent, "mobian")
  assert.equal(chip().getAttribute("data-connectivity-state"), null)
  assert.ok(!shell.doc.querySelector("[data-phone-connectivity]"))
})

test("row 1309: desktop machine chip keeps the machine name and cold phone load does not flash Reconnecting…", async t => {
  const desktop = await mount(t, { compact: false, entries: [...phoneEntries] })
  await act(async () => { desktop.kernel.setStatus({ state: "ready", protocol: 1041 }) })
  await act(async () => { desktop.kernel.setStatus({ state: "reconnecting", reason: "offline", networkOffline: true }) })
  assert.equal(desktop.doc.querySelector("[data-machine-chip]")?.textContent, "mobian", "desktop keeps the machine name")
  await desktop.dispose()

  const coldPhone = await mount(t, { compact: true, url: kioskUrl, entries: [...phoneEntries] })
  assert.equal(coldPhone.doc.querySelector("[data-machine-chip]")?.getAttribute("data-connectivity-state"), null, "cold connecting load does not flash Reconnecting…")
  assert.ok(!coldPhone.doc.querySelector("[data-phone-connectivity]"))
})

test("row 1309: non-kiosk phone browser keeps Offline · Check connection pill visible after reconnect settles unreachable and hides MachineChip", async t => {
  let now = Date.now()
  const timers = new Map<() => void, number>()
  const shell = await mount(t, {
    compact: true,
    entries: [...phoneEntries],
    now: () => now,
    schedule: (callback, delay) => { timers.set(callback, delay); return () => { timers.delete(callback) } },
  })
  const tick = (ms: number) => act(async () => {
    now += ms
    const statusTimer = [...timers].find(([, delay]) => delay === 1_000)?.[0]
    statusTimer?.()
  })

  await act(async () => { shell.kernel.setStatus({ state: "ready", protocol: 1041 }) })
  assert.equal((await appears(() => shell.doc.querySelector("[data-machine-chip]"), "the phone shows its machine chip")).textContent, "mobian")

  await act(async () => { shell.kernel.setStatus({ state: "reconnecting", reason: "connection lost" }) })
  await act(async () => { shell.kernel.setStatus({ state: "reconnecting", reason: "disconnected", attemptFailed: true }) })
  await tick(5_001)
  assert.equal(shell.doc.querySelector("[data-machine-chip]")?.textContent, "Reconnecting…")

  // Once unreachable past grace, resolveSelectedMachine returns null (MachineChip hides), and the offline glass pill must stay visible.
  await tick(70_000)
  await act(async () => { shell.kernel.setStatus({ state: "reconnecting", reason: "retry failed", attemptFailed: true }) })
  assert.ok(!shell.doc.querySelector("[data-machine-chip]"), "non-kiosk phone hides MachineChip when the only default machine is unreachable")
  const pill = shell.doc.querySelector<HTMLElement>("[data-phone-connectivity='offline']")
  assert.ok(pill, "non-kiosk phone keeps Offline · Check connection pill visible")
  assert.equal(pill.textContent, "Offline · Check connection")

  await act(async () => {
    shell.navigator.reconnectKernel(id("k1"))
    shell.kernel.setStatus({ state: "ready", protocol: 1041 })
  })
  assert.equal(shell.doc.querySelector("[data-machine-chip]")?.textContent, "mobian")
  assert.ok(!shell.doc.querySelector("[data-phone-connectivity]"))
})
