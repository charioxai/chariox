// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "./test-dom.js"
import { contactsReply } from "./programs/contacts/fake-contacts.testing.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { saveSelectedMachine, type KernelRequest } from "@chariox/terminal-domain"
import { FakePersonDocKernel } from "@chariox/terminal-domain/dist/person-doc/fake-person-doc-kernel.testing.js"
import { initialShellState } from "@chariox/terminal-os-model"
import { appears } from "./appears-test-support.js"
import { openProgram } from "./programs/open-program.js"
import { kioskPhone } from "./kiosk-links.js"
import { FakeKernel, id, memoryStorage, mount } from "./shell-test-support.js"

const kiosk = "https://app.test/terminal?kiosk=1&top_inset=32&machine=handset"
const settle = () => act(async () => { await new Promise(resolve => setTimeout(resolve, 60)) })

function voiceService(kernel: FakeKernel, present: boolean, delay?: Promise<void>) {
  kernel.holdPersonDoc(new FakePersonDocKernel(kernel.kernelId))
  let registration: "home" | "searching" | "none" = "home"
  const status = () => ({
    modem: present ? { state: "watching", modem_id: "0", model: "Phone" } : { state: "no_modem" },
    open_calls: [],
  })
  const send = kernel.send.bind(kernel)
  kernel.send = async <T,>(request: KernelRequest): Promise<T> => {
    if ("Call" in request) {
      const { op } = (request.Call as { command: { op: string } }).command
      if (op === "status") {
        const captured = status()
        await delay
        return { Call: { result: { event: "status", status: captured } } } as T
      }
      if (op === "history") return { Call: { result: { event: "history", calls: [] } } } as T
    }
    if ("PersonContacts" in request) return contactsReply([]) as T
    if ("Device" in request) {
      const { op } = (request.Device as { command: { op: string } }).command
      if (op === "areas") {
        const availability = present ? { state: "available", service: "ModemManager" } : { state: "absent", reason: "No modem" }
        return { Device: { result: { op, areas: [{ area: "modem", availability }] } } } as T
      }
      if (op === "mobile" && present) return { Device: { result: { op, mobile: {
        sim: { state: registration === "none" ? "missing" : "ready" }, registration, signal_percent: 60,
        data_enabled: true, data_connected: registration === "home", data_roaming_allowed: false,
      } } } } as T
    }
    return send<T>(request)
  }
  const pushResources = kernel.pushResources.bind(kernel)
  kernel.pushResources = async (watches = kernel.resourceWatches) => {
    await pushResources(watches)
    if (!delay && watches.some(watch => watch.resource === "calls")) {
      const data = status()
      kernel.emit({
        event: "kernel_resource_changed", resource: "calls", params: {},
        revision: JSON.stringify(data), body: { snapshot: { data } },
      } as never)
    }
  }
  return async (available: boolean, network: "home" | "searching" | "none" = "home") => {
    present = available
    registration = network
    await act(async () => kernel.pushResources(kernel.resourceWatches.filter(watch => watch.resource === "device_areas")))
    const data = status()
    assert.ok(kernel.resourceWatches.some(watch => watch.resource === "calls"))
    await act(async () => kernel.emit({ event: "kernel_resource_changed", resource: "calls",
      params: {}, revision: JSON.stringify(data), body: { snapshot: { data } } } as never))
    if (present) await act(async () => kernel.pushResources(kernel.resourceWatches.filter(watch => watch.resource === "device_area" && watch.params.area === "modem")))
    await settle()
  }
}

async function desk(t: Parameters<typeof mount>[0], remembered: string, options: {
  url?: string
  restored?: boolean
  previousLaunch?: boolean
  pendingStatus?: { available: boolean; release: Promise<void> }
} = {}) {
  const laptop = new FakeKernel(id("laptop"))
  const handset = new FakeKernel(id("handset"))
  voiceService(laptop, false)
  const modem = voiceService(handset, options.pendingStatus?.available ?? true, options.pendingStatus?.release)
  const storage = memoryStorage()
  saveSelectedMachine(storage, "person-1", id(remembered))
  const shell = await mount(t, {
    compact: true, url: options.url ?? kiosk, storage, kernels: [laptop, handset],
    ...(options.restored ? { shell: openProgram(initialShellState(), { programId: "phone", kernelId: laptop.kernelId }) } : {}),
    beforeStart: ({ doc }) => {
      if (!options.previousLaunch) return
      kioskPhone(doc.defaultView!, kiosk)
      doc.defaultView!.sessionStorage.clear()
    },
    entries: [
      { kernelId: laptop.kernelId, displayName: "Laptop", machineId: "computer", issuer: "cloud", presence: "online" },
      { kernelId: handset.kernelId, displayName: "Mobian", machineId: "oneplus", issuer: "cloud", presence: "online" },
    ],
  })
  await act(async () => {
    for (const kernel of [laptop, handset]) kernel.setStatus({ state: "ready", protocol: 1040 })
  })
  await settle()
  const select = async (target: string) => {
    await shell.click("[data-machine-chip]")
    const local = await appears(() => shell.doc.querySelector("[data-new-room-choices] [data-value='handset']"), "the machine menu lists the handset")
    assert.match(local.textContent ?? "", /This phone/)
    await shell.click(`[data-new-room-choices] [data-value='${target}']`)
    await settle()
  }
  const open = async () => {
    await appears(() => shell.doc.querySelector("[data-desktop-builtin='phone']"), "Home shows the Phone app")
    await shell.click("[data-desktop-builtin='phone']")
    await appears(() => shell.doc.querySelector("[data-phone-window]"), "the Phone app opens")
    await settle()
  }
  return { open, select, modem, doc: shell.doc, chip: () => shell.doc.querySelector("[data-machine-chip]")?.textContent,
    dialer: () => Boolean(shell.doc.querySelector("[data-dial-key='1']")),
    unavailable: () => Boolean(shell.doc.querySelector("[data-phone-unavailable]")) }
}

test("1237: the machine chip makes an explicit choice visible and switches back to this phone", async t => {
  const phone = await desk(t, "handset")
  await phone.open()
  await phone.select("laptop")
  assert.equal(phone.chip(), "Laptop")
  assert.ok(phone.unavailable())
  await phone.modem(false)
  await phone.modem(true)
  assert.ok(phone.unavailable(), "the handset feed cannot replace an explicit laptop selection")
  await phone.select("handset")
  assert.equal(phone.chip(), "Mobian")
  assert.ok(phone.dialer(), "no close and reopen required")
})

test("1237: compact web without a local phone keeps the selected machine", async t => {
  const phone = await desk(t, "laptop", { url: "https://app.test/terminal", restored: true })
  assert.equal(phone.chip(), "Laptop")
  await appears(() => phone.doc.querySelector("[data-phone-unavailable]"), "the Phone app says this machine has no phone")
  // Row 1238 (c#1757): without a local handset, no "Use Mobile" kiosk recovery button appears,
  // while the connected modem machine ("Use Mobian") is offered explicitly.
  const buttons = [...phone.doc.querySelectorAll("[data-phone-unavailable] button")]
  assert.ok(buttons.every(button => button.textContent !== "Use Mobile"))
  assert.equal(phone.doc.querySelector("[data-phone-unavailable] button[data-phone-use-machine='handset']")?.textContent, "Use Mobian")
})

test("1237: a late no-modem reply cannot hide a newer voice-ready update", async t => {
  let release!: () => void
  const pending = new Promise<void>(resolve => { release = resolve })
  const phone = await desk(t, "handset", { pendingStatus: { available: false, release: pending }, restored: true })
  await phone.modem(true)
  await act(async () => release())
  await settle()
  assert.ok(phone.dialer(), "keep the more recent voice state")
})

test("1237: ordinary tabs sharing storage with a kiosk keep their own selection", async t => {
  const phone = await desk(t, "laptop", { url: "https://app.test/terminal", previousLaunch: true, restored: true })
  assert.equal(phone.chip(), "Laptop")
  assert.ok(!phone.doc.querySelector(".phone-status-bar"))
  assert.ok(phone.unavailable())
})

test("1237: an open kiosk Home adopts the launcher identity when it arrives later", async t => {
  const phone = await desk(t, "laptop", { url: kiosk.split("&machine=")[0]!, restored: true })
  assert.ok(!phone.doc.querySelector(".phone-status-bar"))
  const view = phone.doc.defaultView!
  await act(async () => {
    view.localStorage.setItem("chariox.kiosk.machine", "handset")
    view.dispatchEvent(new view.StorageEvent("storage", {
      storageArea: view.localStorage, key: "chariox.kiosk.machine", newValue: "handset",
    }))
  })
  await settle()
  assert.ok(phone.doc.querySelector(".phone-status-bar"))
  assert.equal(phone.chip(), "Mobian")
  assert.ok(phone.dialer())
})
