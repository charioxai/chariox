// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Row 1827: battery saving follows the device the page is shown on, and only that device asks its person.
import "./test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { id, mount, type FakeKernel } from "./shell-test-support.js"
import { batteryModeStyles } from "./battery-mode.js"

const url = "https://app.test/terminal?kiosk=1&top_inset=32&machine=k1"
const entries = [{ kernelId: id("k1"), machineId: "machine-1", displayName: "Phone", issuer: "cloud", presence: "online" }] as const
const cardId = "device:battery_saving_question"
const question = {
  card_id: cardId, session_id: "", snoozed_until_ms: null,
  body: { notice: {
    card_type: "notify_person_notice_origin_agent", agent_id: cardId, title: "Turn on battery saving?",
    body: "The battery is at 20%. Movement on the screen gets simpler, so it lasts longer.",
    origin: "kernel", priority: "high", created_at_ms: Date.now(), read: false, folded: 0,
    action: { kind: "turn_on_battery_saving", kernel_id: "k1", label: "Turn on", dismiss_label: "Not now" },
  } },
}

async function push(kernel: FakeKernel, resource: string, params: Record<string, unknown>, data: unknown) {
  await act(async () => kernel.emit({ event: "kernel_resource_changed", resource, params, revision: JSON.stringify(data), body: { snapshot: { data } } } as never))
}
async function battery(kernel: FakeKernel, percent: number, saving: boolean) {
  await push(kernel, "device_areas", {}, { result: { op: "areas", areas: [{ area: "power", availability: { state: "available", service: "test" } }] } })
  await push(kernel, "device_area", { area: "power" }, { result: { op: "power", power: { battery_percent: percent, state: "discharging", on_external_power: false, warning: "none", battery_saving: saving } } })
}
async function shown(doc: Document, selector: string): Promise<HTMLElement> {
  for (let i = 0; i < 100; i++) {
    const found = doc.querySelector<HTMLElement>(selector)
    if (found) return found
    await act(async () => { await new Promise(resolve => setTimeout(resolve, 20)) })
  }
  throw new Error(`${selector} never came`)
}
async function ask(kernel: FakeKernel) {
  await act(async () => { await new Promise(resolve => setTimeout(resolve, 50)) })
  kernel.notices = [question]
  await act(async () => { await kernel.pushResources() })
}

test("the phone's page takes its own machine's battery mode and its bar shows the leaf", async t => {
  const { doc, kernel } = await mount(t, { compact: true, url, entries: [...entries] })
  await act(async () => kernel.setStatus({ state: "ready", protocol: 1068 }))
  await battery(kernel, 20, false)
  assert.equal(doc.documentElement.dataset.batteryMode, "normal")
  const sign = await shown(doc, '.phone-status-bar [aria-label="Battery 20 percent"]')
  assert.ok(sign.querySelector(".battery-saving-leaf") === null)
  await battery(kernel, 20, true)
  assert.equal(doc.documentElement.dataset.batteryMode, "saving")
  assert.ok(doc.querySelector('.phone-status-bar [aria-label="Battery 20 percent, battery saving on"] .battery-saving-leaf'))
  await battery(kernel, 80, false)
  assert.equal(doc.documentElement.dataset.batteryMode, "normal")
})

test("a computer shows the sign only while its own saving is on, and never takes the mode of a machine it looks at", async t => {
  const own = await mount(t, { localKernelId: id("k1") })
  await act(async () => own.kernel.setStatus({ state: "ready", protocol: 1068 }))
  await battery(own.kernel, 55, false)
  assert.ok(own.doc.querySelector("[data-battery-saving-sign]") === null)
  await battery(own.kernel, 55, true)
  assert.equal(own.doc.querySelector("[data-battery-saving-sign]")?.getAttribute("aria-label"), "Battery saving on")
  assert.equal(own.doc.querySelector("[data-battery-saving-sign]")?.textContent, "")
  assert.equal(own.doc.documentElement.dataset.batteryMode, "saving")
})

test("a page that only looks at the phone's machine keeps its own mode", async t => {
  const other = await mount(t, { localKernelId: null })
  await act(async () => other.kernel.setStatus({ state: "ready", protocol: 1068 }))
  await battery(other.kernel, 20, true)
  assert.equal(other.doc.documentElement.dataset.batteryMode, "normal")
  assert.ok(other.doc.querySelector("[data-battery-saving-sign]") === null)
})

test("the question at 20 percent offers Turn on and Not now, and Turn on tells the machine", async t => {
  const { doc, kernel } = await mount(t, { compact: true, url, entries: [...entries] })
  await act(async () => kernel.setStatus({ state: "ready", protocol: 1068 }))
  await ask(kernel)
  const answers = await shown(doc, "[data-notification-banner] [data-banner-answers]")
  assert.deepEqual([...answers.querySelectorAll("button")].map(button => button.textContent), ["Turn on", "Not now"])
  const send = kernel.send.bind(kernel), sent: unknown[] = []
  kernel.send = (async (request: Record<string, unknown>) => { if ("Device" in request) sent.push(request.Device); return send(request as never) }) as typeof kernel.send
  await act(async () => answers.querySelector<HTMLButtonElement>("[data-action='notice-action']")!.click())
  assert.deepEqual(sent, [{ command: { op: "power", action: "set_battery_saving", enabled: true } }])
})

test("Not now dismisses the question itself, not only its banner", async t => {
  const { doc, kernel } = await mount(t, { compact: true, url, entries: [...entries] })
  await act(async () => kernel.setStatus({ state: "ready", protocol: 1068 }))
  await ask(kernel)
  const answers = await shown(doc, "[data-notification-banner] [data-banner-answers]")
  await act(async () => answers.querySelector<HTMLButtonElement>("[data-action='dismiss-notice']")!.click())
  await act(async () => { await new Promise(resolve => setTimeout(resolve, 50)) })
  assert.deepEqual(kernel.notices, [])
  assert.ok(doc.querySelector("[data-notification-banner]") === null)
})

test("another screen that shows the phone's machine is not asked and counts nothing", async t => {
  const { doc, kernel } = await mount(t, { localKernelId: null })
  await act(async () => kernel.setStatus({ state: "ready", protocol: 1068 }))
  await ask(kernel)
  // A second card of the same machine proves that the page has taken the Inbox.
  kernel.notices = [question, { ...question, card_id: "device:sim_pin_required", body: { notice: { ...question.body.notice, agent_id: "device:sim_pin_required", title: "The SIM card needs its PIN", action: null } } }]
  await act(async () => { await kernel.pushResources() })
  const banner = await shown(doc, "[data-notification-banner]")
  assert.match(banner.textContent ?? "", /The SIM card needs its PIN/)
  assert.doesNotMatch(doc.body.textContent ?? "", /battery saving/i)
})

test("battery-saving styles throttle the current live-talk button and speaking wave selectors", () => {
  assert.equal(batteryModeStyles.includes(".voice-pill-dot"), false)
  assert.equal(
    batteryModeStyles.includes('.prompt-icon-button[data-action="toggle-voice-conversation"][data-voice-state]'),
    true,
  )
  assert.equal(
    batteryModeStyles.includes('.prompt-icon-button[data-action="toggle-voice-conversation"][data-voice-state="speaking"] .voice-bar'),
    true,
  )
})
