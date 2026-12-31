// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "./test-dom.js"
import assert from "node:assert/strict"
import test, { type TestContext } from "node:test"
import { act } from "react"
import { appears } from "./appears-test-support.js"
import { arrangement, id, mount } from "./shell-test-support.js"
import { phoneShellStyles } from "./phone-shell-styles.js"
import { prototypeStyles } from "./prototype-styles.js"
import { terminalOsStyles } from "./styles.js"
import { RoomWork } from "./room-work.js"
import { createRoot } from "react-dom/client"
import { createStore, type KernelId, type Navigator, type RoomBanner } from "@chariox/terminal-domain"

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
  assert.ok(statusBar().querySelector("[aria-label='Wi-Fi 89 percent, 4 of 4 bars']"), "Wi-Fi icon shown while connected")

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
  assert.ok(statusBar().querySelector("[aria-label='Wi-Fi 89 percent, 4 of 4 bars']"), "Wi-Fi icon restored once connected")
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

test("row 1782: restarted local Chariox ends Reconnecting…, places notice in its own non-overlapping row, and disables Send/Steer/Remove/Edit while keeping draft intact", async t => {
  const localEntries = [{ kernelId: id("k1"), machineId: "machine-1", displayName: "studio", issuer: "local", presence: "online" }] as const
  for (const compact of [false, true]) {
    const shell = await mount(t, { compact, entries: [...localEntries], localKernelId: id("k1"), ...(compact ? { shell: arrangement([1]) } : {}) })
    await act(async () => { shell.kernel.setStatus({ state: "ready", protocol: 1041 }) })
    if (compact) {
      const counterBefore = shell.doc.querySelector<HTMLElement>(".phone-working-count")
      assert.ok(counterBefore, "compact: working counter present in open window")
      assert.equal(counterBefore.getAttribute("data-unreachable"), null, "compact: working counter is active while ready")
    }
    const textarea = shell.doc.querySelector<HTMLTextAreaElement>("[data-prompt-input]")
    if (textarea) {
      await act(async () => {
        textarea.value = "Draft kept across restart"
        textarea.dispatchEvent(new shell.doc.defaultView!.Event("input", { bubbles: true }))
      })
    }
    await act(async () => { shell.kernel.setStatus({ state: "access-expired", issuer: "local" }) })

    const shellEl = shell.doc.querySelector<HTMLElement>(".shell")
    assert.equal(shellEl?.getAttribute("data-local-restarted"), "true", `compact=${compact}: shell enables dedicated notice row`)
    const notice = shell.doc.querySelector<HTMLElement>("[data-local-session-restarted='true']")
    assert.ok(notice, `compact=${compact}: shows restarted notice`)
    assert.match(notice.textContent ?? "", /Chariox was restarted\./)
    assert.match(notice.textContent ?? "", /Open Chariox again from its icon to go on\./)
    assert.equal(notice.querySelectorAll("button, a").length, 0, `compact=${compact}: no dead action button`)
    assert.ok(!shell.doc.querySelector("[data-phone-connectivity]"), `compact=${compact}: no duplicate Reconnecting… pill`)
    assert.doesNotMatch(shell.doc.body.textContent ?? "", /Reconnecting…/, `compact=${compact}: Reconnecting… is gone`)
    if (compact) {
      const counter = shell.doc.querySelector<HTMLElement>(".phone-working-count")
      assert.equal(counter?.getAttribute("data-unreachable"), "true", "compact: working counter ring turns neutral when restarted")
    }

    const sendBtn = shell.doc.querySelector<HTMLButtonElement>(".send-button")
    assert.ok(sendBtn, `compact=${compact}: send button present`)
    assert.equal(sendBtn.disabled, true, `compact=${compact}: send button is disabled after restart`)
    if (textarea) {
      await act(async () => {
        sendBtn.click()
        textarea.dispatchEvent(new shell.doc.defaultView!.KeyboardEvent("keydown", { key: "Enter", bubbles: true }))
      })
      assert.equal(textarea.value, "Draft kept across restart", `compact=${compact}: draft stays intact after pressing Send/Enter`)
    }
    await shell.dispose()
  }

  // RoomWork queued actions (Edit, Steer, Remove) are visibly disabled and invoke nothing when disabled=true (restarted).
  let steered = 0
  let cancelled = 0
  const host = document.createElement("div")
  document.body.appendChild(host)
  const root = createRoot(host)
  const stubNav = {
    kernels: createStore({ order: [], byId: {} }),
    prompts: {
      queueChanges: createStore([]),
      sendQueued: async () => { steered += 1 },
      cancelQueued: async () => { cancelled += 1 },
      updateQueued: async () => {},
    },
    remoteJobs: { processes: createStore({}) },
    requestKernel: async () => ({}),
  } as unknown as Navigator
  const queuedBanner: RoomBanner = {
    id: "queue:q1",
    label: "Queued",
    text: "Waiting prompt",
    queuedPromptId: "q1",
    canSteer: true,
    canCancel: true,
  }
  try {
    await act(async () => {
      root.render(<RoomWork navigator={stubNav} agent={{ kernelId: "k1" as KernelId, sessionId: "r1", agentId: "a1" }} name="Writer" banners={[queuedBanner]} disabled />)
    })
    const editBtn = host.querySelector<HTMLButtonElement>('button[data-action="edit-queued-prompt"]')!
    const steerBtn = host.querySelector<HTMLButtonElement>('button[data-action="send-queued-prompt"]')!
    const removeBtn = host.querySelector<HTMLButtonElement>('button[data-action="cancel-queued-prompt"]')!
    assert.equal(editBtn.disabled, true, "Edit is disabled when restarted")
    assert.equal(steerBtn.disabled, true, "Steer is disabled when restarted")
    assert.equal(removeBtn.disabled, true, "Remove is disabled when restarted")
    await act(async () => { editBtn.click(); steerBtn.click(); removeBtn.click() })
    assert.equal(steered, 0, "clicking disabled Steer sends nothing")
    assert.equal(cancelled, 0, "clicking disabled Remove cancels nothing")
  } finally {
    await act(async () => { root.unmount() })
    host.remove()
  }

  // Non-overlapping in-flow grid layout rules (never position: fixed on top of window chrome).
  assert.match(terminalOsStyles, /\.local-restarted-notice\s*\{\s*grid-area:\s*notice;/)
  assert.doesNotMatch(terminalOsStyles, /\.local-restarted-notice\s*\{[^}]*position:\s*fixed/)
  assert.match(prototypeStyles, /\.variant-a\[data-local-restarted="true"\] \{ grid-template: [^}]*"dock notice" auto/)
  assert.match(phoneShellStyles, /\[data-phone-window="true"\]\[data-local-restarted="true"\]\s*>\s*\.local-restarted-notice/)
  assert.match(phoneShellStyles, /\.shell\[data-local-restarted="true"\]\s+\.window-body\s*\{\s*padding-top:\s*var\(--density-gap\);/)
  assert.match(phoneShellStyles, /\.phone-working-count\[data-unreachable="true"\]\s*\{\s*border-color:\s*var\(--muted\);\s*color:\s*var\(--muted\);/)
  assert.match(prototypeStyles, /\.work-icon-action\.work-delete:hover:not\(:disabled\)/)
  assert.match(terminalOsStyles, /\.work-icon-action\.work-choice\.work-delete:hover:not\(:disabled\)/)
})

test("row 1782: restarted local Chariox disables Escape-to-Stop in composer and renders Offline agents section without a dead fold button", async t => {
  const localEntries = [{ kernelId: id("k1"), machineId: "machine-1", displayName: "studio", issuer: "local", presence: "online" }] as const
  const shell = await mount(t, {
    compact: false,
    entries: [...localEntries],
    localKernelId: id("k1"),
    beforeStart: ({ kernel }) => { kernel.working = true },
  })
  await act(async () => { shell.kernel.setStatus({ state: "ready", protocol: 1041 }) })
  await shell.openRoom()
  await act(async () => { await new Promise(resolve => setTimeout(resolve, 20)) })

  // Before restart, the composer targets the working agent and shows Stop turn.
  const sendBtnBefore = shell.doc.querySelector<HTMLButtonElement>(".send-button")
  assert.equal(sendBtnBefore?.getAttribute("data-action"), "stop-turn", "working agent offers stop-turn while ready")

  // Restart local Chariox: composer must no longer be stoppable, and Escape must not invoke Stop or open confirmation.
  await act(async () => { shell.kernel.setStatus({ state: "access-expired", issuer: "local" }) })
  await act(async () => { await new Promise(resolve => setTimeout(resolve, 20)) })

  const sendBtnAfter = shell.doc.querySelector<HTMLButtonElement>(".send-button")
  assert.equal(sendBtnAfter?.getAttribute("data-action"), "send-prompt", "restarted composer switches out of stop-turn")
  assert.equal(sendBtnAfter?.disabled, true, "restarted send button stays disabled")

  const sentBeforeEscape = shell.kernel.requests.length
  const textarea = shell.doc.querySelector<HTMLTextAreaElement>("[data-prompt-input]")!
  await act(async () => {
    textarea.dispatchEvent(new shell.doc.defaultView!.KeyboardEvent("keydown", { key: "Escape", bubbles: true }))
    await new Promise(resolve => setTimeout(resolve, 10))
  })
  assert.equal(shell.kernel.requests.length, sentBeforeEscape, "Escape while restarted sends no Stop request")
  assert.equal(shell.doc.querySelector("[role='alertdialog'], dialog[open]"), null, "Escape while restarted opens no Stop confirmation dialog")

  // Open Agents panel via Start: the Offline (unreachable) status group must not render a non-working collapse toggle button.
  await shell.click("[data-dock-start]")
  await act(async () => { await new Promise(resolve => setTimeout(resolve, 40)) })
  const offlineSection = shell.doc.querySelector<HTMLElement>("[data-section='unreachable']")
  assert.ok(offlineSection, "Offline (unreachable) section is rendered in Agents panel")
  assert.equal(offlineSection.querySelector(".agents-section-header button[aria-expanded]"), null, "Offline section must not render a dead collapse toggle button")
  assert.equal(offlineSection.querySelector(".agents-section-toggle"), null, "Offline section must not render an agents-section-toggle")

  await shell.dispose()
})
