// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "./test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { saveSelectedMachine, type KernelEventRecord, type KernelId, type KernelRequest, type KernelResourceWatch } from "@chariox/terminal-domain"

import { isAppVisibleForMachine, machineServicesStoragePrefix, readRememberedMachineServices } from "./data/use-machine-services.js"
import { FakeKernel, memoryStorage, mount } from "./shell-test-support.js"
import { appears } from "./appears-test-support.js"

const connected = { state: "ready", protocol: 1041 } as const
const settle = (ms = 40) => act(async () => { await new Promise(resolve => setTimeout(resolve, ms)) })

function configureMachineServices(
  kernel: FakeKernel,
  opts: {
    readonly voiceCapable: boolean
    readonly smsCapable: boolean
    readonly cameraAvailable?: boolean
  },
) {
  let feedWatchProbes = 0
  const emitFeed = (resource: string, data: unknown) => {
    kernel.emit({
      event: "kernel_resource_changed",
      resource,
      params: {},
      revision: JSON.stringify(data),
      body: { snapshot: { data } },
    } as unknown as KernelEventRecord)
  }

  const origPush = kernel.pushResources.bind(kernel)
  kernel.pushResources = async (watches: readonly KernelResourceWatch[] = kernel.resourceWatches) => {
    await origPush(watches)
    for (const watch of watches) {
      if (watch.resource === "calls") {
        feedWatchProbes++
        emitFeed("calls", {
          result: {
            status: {
              voice_capable: opts.voiceCapable,
              modem_name: opts.voiceCapable ? "OnePlus 6" : undefined,
              open_calls: [],
              missed_count: 0,
            },
          },
        })
      } else if (watch.resource === "messages") {
        feedWatchProbes++
        emitFeed("messages", {
          result: {
            status: {
              sms_capable: opts.smsCapable,
              modem_name: opts.smsCapable ? "OnePlus 6" : null,
              unread_count: 0,
              threads_revision: 1,
              rules: { default_rule: { mode: "off", instruction: "" }, contact_rules: [] },
            },
          },
        })
      }
    }
  }

  const origSend = kernel.send.bind(kernel)
  kernel.send = async <T,>(request: KernelRequest): Promise<T> => {
    if ("Device" in request) {
      const cmd = (request.Device as { command?: { op?: string } }).command
      if (cmd?.op === "areas") {
        return {
          Device: {
            result: {
              op: "areas",
              areas: [
                { area: "contacts", availability: { state: "absent", reason: "no address book" } },
                opts.cameraAvailable
                  ? { area: "camera", availability: { state: "available", service: "pipewire" } }
                  : { area: "camera", availability: { state: "absent", reason: "no camera" } },
              ],
            },
          },
        } as T
      }
    }
    return origSend<T>(request)
  }

  return {
    getFeedWatchProbes: () => feedWatchProbes,
    resetFeedWatchProbes: () => { feedWatchProbes = 0 },
    pushIncomingCall: async (callId: string, remoteNumber: string) => {
      kernel.kernelAccessInteractions = [{
        id: `call-ring-${callId}`,
        card_type: "incoming_call",
        surface: "card",
        kind: "choice",
        level: "info",
        call: { number: remoteNumber, contact_name: null, machine_id: kernel.kernelId, machine_name: "mobian" },
        title: remoteNumber,
        message: "Incoming call",
        requested_at_ms: Date.now(),
        choices: [
          { id: "answer", label: "Answer", style: "primary" },
          { id: "agent_answers", label: "Agent answers", style: "secondary" },
          { id: "decline", label: "Decline", style: "danger" },
        ],
      }]
      await kernel.pushResources()
    },
  }
}

const dockIds = (doc: Document) =>
  [...doc.querySelectorAll<HTMLElement>("[data-dock-kept] [data-dock-item]")].map(el => el.dataset.dockItem)
const desktopIds = (doc: Document) =>
  [...doc.querySelectorAll<HTMLElement>("[data-desktop-builtin]")].map(el => el.dataset.desktopBuiltin)
const launcherIds = (doc: Document) =>
  [...doc.querySelectorAll<HTMLElement>("[data-launcher-builtin]")].map(el => el.dataset.launcherBuiltin)

test("Row 1480 rule: Contacts is always visible; Phone, Messages, and future Camera follow selected machine services", () => {
  assert.equal(isAppVisibleForMachine({ id: "contacts" }, { phone: false, messages: false, camera: false }), true)
  assert.equal(isAppVisibleForMachine({ id: "contacts" }, null), true)
  assert.equal(isAppVisibleForMachine({ id: "phone" }, { phone: false, messages: true, camera: true }), false)
  assert.equal(isAppVisibleForMachine({ id: "phone" }, { phone: true, messages: false, camera: false }), true)
  assert.equal(isAppVisibleForMachine({ id: "messages" }, { phone: true, messages: false, camera: true }), false)
  assert.equal(isAppVisibleForMachine({ id: "messages" }, { phone: false, messages: true, camera: false }), true)
  assert.equal(isAppVisibleForMachine({ id: "camera" }, { phone: true, messages: true, camera: false }), false)
  assert.equal(isAppVisibleForMachine({ id: "camera" }, { phone: false, messages: false, camera: true }), true)
  assert.equal(isAppVisibleForMachine({ id: "terminal" }, { phone: false, messages: false, camera: false }), true)
})

test("Row 1480: Contacts is universal; Phone & Messages show only for selected modem machine across Dock/Desktop/Apps/search, switch immediately with 0 probes, incoming calls still ring & answer, and reload keeps state", async t => {
  const storage = memoryStorage()
  const server = new FakeKernel("k-20a7" as KernelId)
  const phone = new FakeKernel("k-mobian" as KernelId)
  saveSelectedMachine(storage, "person-1", server.kernelId)
  configureMachineServices(server, { voiceCapable: false, smsCapable: false })
  const phoneCtl = configureMachineServices(phone, { voiceCapable: true, smsCapable: true })

  const entries = [
    { kernelId: "k-20a7" as KernelId, displayName: "ns3042610 (20A7)", issuer: "cloud" as const, presence: "online" as const },
    { kernelId: "k-mobian" as KernelId, displayName: "mobian", issuer: "cloud" as const, presence: "online" as const },
  ]

  const shell = await mount(t, { storage, kernels: [server, phone], entries })
  await act(async () => {
    server.setStatus(connected)
    phone.setStatus(connected)
  })
  await settle(80)

  // 1. With 20A7 selected (even though mobian is connected with voice+SMS!):
  //    Contacts is shown everywhere; Phone & Messages are hidden (not dimmed) in Dock, Desktop, Apps grid, and search.
  assert.equal(dockIds(shell.doc).includes("phone"), false, "20A7 selected: Phone is hidden in Dock")
  assert.equal(dockIds(shell.doc).includes("messages"), false, "20A7 selected: Messages is hidden in Dock")
  assert.equal(desktopIds(shell.doc).includes("contacts"), true, "20A7 selected: Contacts is always shown on Desktop")
  assert.equal(desktopIds(shell.doc).includes("phone"), false, "20A7 selected: Phone is hidden on Desktop")
  assert.equal(desktopIds(shell.doc).includes("messages"), false, "20A7 selected: Messages is hidden on Desktop")

  await shell.click("[data-dock-item='apps']")
  const search = await appears(() => shell.doc.querySelector<HTMLInputElement>("[aria-label='Search apps']"), "the Apps window is open")
  assert.equal(launcherIds(shell.doc).includes("contacts"), true, "20A7 selected: Contacts shown in Apps grid")
  assert.equal(launcherIds(shell.doc).includes("phone"), false, "20A7 selected: Phone hidden in Apps grid")
  assert.equal(launcherIds(shell.doc).includes("messages"), false, "20A7 selected: Messages hidden in Apps grid")

  const setSearch = async (val: string) => {
    await act(async () => {
      Object.getOwnPropertyDescriptor(shell.doc.defaultView!.HTMLInputElement.prototype, "value")!.set!.call(search, val)
      search.dispatchEvent(new shell.doc.defaultView!.Event("input", { bubbles: true }))
    })
  }
  await setSearch("phone")
  assert.deepEqual(launcherIds(shell.doc), [], "20A7 selected: searching 'phone' finds nothing")
  await setSearch("mess")
  assert.deepEqual(launcherIds(shell.doc), [], "20A7 selected: searching 'mess' finds nothing")
  await setSearch("cont")
  assert.deepEqual(launcherIds(shell.doc), ["contacts"], "20A7 selected: searching 'cont' finds Contacts")
  await shell.press({ key: "Escape" }, "[aria-label='Search apps']")
  await settle(20)

  // 2. Incoming call on mobian while 20A7 is selected STILL shows incoming call card/banner and answers cleanly.
  await act(async () => { await phoneCtl.pushIncomingCall("call-test-1480", "555-0199") })
  const answerBtn = await appears(() => [...shell.doc.querySelectorAll<HTMLButtonElement>("button")].find(
    btn => btn.textContent?.trim() === "Answer" || /Answer/i.test(btn.getAttribute("aria-label") ?? ""),
  ), "incoming call card/banner still appears while 20A7 is selected and Phone tile is hidden")
  await act(async () => { answerBtn.click() })
  await settle(40)
  const answeredInteraction = phone.requests.find(
    req => "RespondToInteraction" in req && (req.RespondToInteraction as { interaction_id?: string; choice_id?: string }).interaction_id === "call-ring-call-test-1480",
  )
  assert.ok(answeredInteraction, "answering incoming call dispatches RespondToInteraction(answer) to mobian")

  // 3. Switch top-bar machine chip to mobian -> Phone & Messages appear immediately with zero extra probes.
  phoneCtl.resetFeedWatchProbes()
  const phoneReqCountBefore = phone.requests.length
  await shell.click("[data-machine-chip]")
  await settle(20)
  const mobianOption = [...shell.doc.querySelectorAll<HTMLButtonElement>("[role='menuitemradio']")]
    .find(btn => btn.textContent?.includes("mobian"))
  assert.ok(mobianOption, "mobian appears in top-bar machine chip menu")
  await act(async () => { mobianOption!.click() })
  await settle(20)

  assert.equal(phoneCtl.getFeedWatchProbes(), 0, "switching machine chip uses already-advertised services with 0 feed re-probes")
  const newCallOrMsgReqs = phone.requests.slice(phoneReqCountBefore).filter(req => "Call" in req || "Messages" in req)
  assert.equal(newCallOrMsgReqs.length, 0, "switching machine chip sends 0 Call/Messages requests")
  assert.equal(dockIds(shell.doc).includes("phone"), true, "mobian selected: Phone appears in Dock immediately")
  assert.equal(dockIds(shell.doc).includes("messages"), true, "mobian selected: Messages appears in Dock immediately")
  assert.equal(desktopIds(shell.doc).includes("contacts"), true, "mobian selected: Contacts shown on Desktop")
  assert.equal(desktopIds(shell.doc).includes("phone"), true, "mobian selected: Phone shown on Desktop")
  assert.equal(desktopIds(shell.doc).includes("messages"), true, "mobian selected: Messages shown on Desktop")

  await shell.click("[data-dock-item='apps']")
  await settle(20)
  assert.equal(launcherIds(shell.doc).includes("contacts"), true, "mobian selected: Contacts shown in Apps grid")
  assert.equal(launcherIds(shell.doc).includes("phone"), true, "mobian selected: Phone shown in Apps grid")
  assert.equal(launcherIds(shell.doc).includes("messages"), true, "mobian selected: Messages shown in Apps grid")
  await shell.press({ key: "Escape" }, "[aria-label='Search apps']")

  // 4. Reload keeps mobian selection AND Contacts/Phone/Messages visibility immediately on remount (even before reconnect!).
  await shell.dispose()
  const server2 = new FakeKernel("k-20a7" as KernelId)
  const phone2 = new FakeKernel("k-mobian" as KernelId)
  configureMachineServices(server2, { voiceCapable: false, smsCapable: false })
  configureMachineServices(phone2, { voiceCapable: true, smsCapable: true })
  const reloaded = await mount(t, { storage, kernels: [server2, phone2], entries })
  // Before kernels even finish reconnecting, remembered capabilities prevent any flash!
  assert.equal(dockIds(reloaded.doc).includes("phone"), true, "reload keeps Phone visible before reconnect (zero flash)")
  assert.equal(dockIds(reloaded.doc).includes("messages"), true, "reload keeps Messages visible before reconnect (zero flash)")
  await act(async () => {
    server2.setStatus(connected)
    phone2.setStatus(connected)
  })
  await settle(80)
  assert.match(reloaded.doc.querySelector("[data-machine-chip]")?.textContent ?? "", /mobian/, "reload keeps mobian selected")
  assert.equal(dockIds(reloaded.doc).includes("phone"), true, "reload keeps Phone visible for mobian")
  assert.equal(dockIds(reloaded.doc).includes("messages"), true, "reload keeps Messages visible for mobian")
  assert.equal(desktopIds(reloaded.doc).includes("contacts"), true, "reload keeps Contacts visible for mobian")
})

test("Row 1480 (phone kiosk): mobian compact mode shows Contacts, Phone, and Messages across Dock, Desktop, Apps grid, and search", async t => {
  const phone = new FakeKernel("k-mobian" as KernelId)
  configureMachineServices(phone, { voiceCapable: true, smsCapable: true })
  const shell = await mount(t, {
    compact: true,
    kernels: [phone],
    entries: [{ kernelId: "k-mobian" as KernelId, displayName: "mobian", issuer: "cloud", presence: "online" }],
  })
  await act(async () => { phone.setStatus(connected) })
  await settle(80)
  assert.equal(dockIds(shell.doc).includes("phone"), true, "phone kiosk: Phone in Dock")
  assert.equal(dockIds(shell.doc).includes("messages"), true, "phone kiosk: Messages in Dock")
  assert.equal(desktopIds(shell.doc).includes("contacts"), true, "phone kiosk: Contacts on Desktop")
  assert.equal(desktopIds(shell.doc).includes("phone"), true, "phone kiosk: Phone on Desktop")
  assert.equal(desktopIds(shell.doc).includes("messages"), true, "phone kiosk: Messages on Desktop")
  await shell.click("[data-dock-item='apps']")
  await settle(20)
  assert.equal(launcherIds(shell.doc).includes("contacts"), true, "phone kiosk: Contacts in Apps grid")
  assert.equal(launcherIds(shell.doc).includes("phone"), true, "phone kiosk: Phone in Apps grid")
  assert.equal(launcherIds(shell.doc).includes("messages"), true, "phone kiosk: Messages in Apps grid")
})

test("Row 1480 P2: capability learned live (false -> true) survives disconnect/reconnect without reverting visibility or storage", async t => {
  const storage = memoryStorage()
  // Seed stale startup persisted record where mobian previously had messages: false.
  storage.values.set(`${machineServicesStoragePrefix}person-1`, JSON.stringify({ "k-mobian": { phone: true, messages: false } }))
  const phone = new FakeKernel("k-mobian" as KernelId)
  configureMachineServices(phone, { voiceCapable: true, smsCapable: true })
  const shell = await mount(t, {
    storage,
    kernels: [phone],
    entries: [{ kernelId: "k-mobian" as KernelId, displayName: "mobian", issuer: "cloud", presence: "online" }],
  })
  // Before live status arrives, remembered false hides Messages.
  assert.equal(dockIds(shell.doc).includes("messages"), false, "startup remembered false hides Messages before live feed")

  // Connect mobian with sms_capable: true -> Messages appears and persisted storage updates to true.
  await act(async () => { phone.setStatus(connected) })
  await settle(80)
  assert.equal(dockIds(shell.doc).includes("messages"), true, "live sms_capable=true shows Messages in Dock")
  assert.equal(desktopIds(shell.doc).includes("messages"), true, "live sms_capable=true shows Messages on Desktop")
  assert.equal(readRememberedMachineServices(storage, "person-1")["k-mobian"]?.messages, true, "persisted storage updated to messages: true")

  // Disconnect mobian -> useMessagesUnread drops mobian from both capable and nonSms sets;
  // latest learned true MUST stay visible and persisted storage MUST stay true (never revert to startup false!).
  await act(async () => { phone.setStatus({ state: "connecting" }) })
  await settle(80)
  assert.equal(dockIds(shell.doc).includes("messages"), true, "disconnect preserves learned Messages visibility in Dock")
  assert.equal(desktopIds(shell.doc).includes("messages"), true, "disconnect preserves learned Messages visibility on Desktop")
  assert.equal(readRememberedMachineServices(storage, "person-1")["k-mobian"]?.messages, true, "disconnect must not overwrite persisted messages: true back to false")

  // Reconnect -> still visible and persisted true.
  await act(async () => { phone.setStatus(connected) })
  await settle(80)
  assert.equal(dockIds(shell.doc).includes("messages"), true, "reconnect keeps Messages visible")
  assert.equal(readRememberedMachineServices(storage, "person-1")["k-mobian"]?.messages, true, "reconnect keeps persisted messages: true")
})
