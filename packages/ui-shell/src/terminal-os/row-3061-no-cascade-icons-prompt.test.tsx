// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Row 3061: (B) Desktop & Dock icons never shift after first paint (ModemManager without voice_capable never
// flashes Phone; late-discovered machine services append at the end on first load and paint in canonical order
// at frame 1 on second load); (C) Prompt bar sound buttons stand in place from frame 1 without shifting text/mic.
import "./test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import {
  deviceAreasResource,
  saveSelectedMachine,
  type KernelEventRecord,
  type KernelId,
  type KernelResourceWatch,
} from "@chariox/terminal-domain"

import { machineServicesStoragePrefix } from "./data/use-machine-services.js"
import { FakeKernel, memoryStorage, mount } from "./shell-test-support.js"

const connected = { state: "ready", protocol: 1041 } as const
const settle = (ms = 40) => act(async () => { await new Promise(resolve => setTimeout(resolve, ms)) })
const desktopIds = (doc: Document) => [...doc.querySelectorAll<HTMLElement>("[data-desktop-builtin]")].map(el => el.dataset.desktopBuiltin!)
const dockIds = (doc: Document) => [...doc.querySelectorAll<HTMLElement>("[data-dock-kept] [data-dock-item]")].map(el => el.dataset.dockItem!)

test("Row 3061 (B1): Linux ModemManager DeviceArea::Modem available without voice_capable NEVER flashes Phone icon", async t => {
  const storage = memoryStorage()
  const linux = new FakeKernel("k-linux" as KernelId)
  saveSelectedMachine(storage, "person-1", linux.kernelId)
  const shell = await mount(t, {
    compact: true,
    storage,
    kernels: [linux],
    entries: [{ kernelId: linux.kernelId, displayName: "linux-box", issuer: "cloud", presence: "online" }],
  })

  // Device areas arrive BEFORE phone status and report ModemManager running (`modem: available`).
  await act(async () => {
    shell.data.put(deviceAreasResource, linux.kernelId, undefined, [
      { area: "modem", availability: { state: "available", service: "ModemManager" } },
    ] as never)
  })
  await settle(20)

  assert.equal(desktopIds(shell.doc).includes("phone"), false, "ModemManager area alone must NOT flash Phone on Desktop")
  assert.equal(dockIds(shell.doc).includes("phone"), false, "ModemManager area alone must NOT flash Phone in Dock")
})

test("Row 3061 (B2): first load appends late-discovered Phone/Messages at the end without shifting existing icons; second load draws them in canonical slots on frame 1", async t => {
  const storage = memoryStorage()
  const mobian = new FakeKernel("k-mobian" as KernelId)
  saveSelectedMachine(storage, "person-1", mobian.kernelId)

  const emitServices = (kernel: FakeKernel) => {
    const origPush = kernel.pushResources.bind(kernel)
    kernel.pushResources = async (watches: readonly KernelResourceWatch[] = kernel.resourceWatches) => {
      await origPush(watches)
      for (const watch of watches) {
        if (watch.resource === "calls") {
          kernel.emit({
            event: "kernel_resource_changed", resource: "calls", params: {}, revision: "v1",
            body: { snapshot: { data: { result: { status: { voice_capable: true, modem_name: "OnePlus 6", open_calls: [], missed_count: 0 } } } } },
          } as unknown as KernelEventRecord)
        } else if (watch.resource === "messages") {
          kernel.emit({
            event: "kernel_resource_changed", resource: "messages", params: {}, revision: "m1",
            body: { snapshot: { data: { result: { status: { sms_capable: true, modem_name: "OnePlus 6", unread_count: 0, threads_revision: 1, rules: { default_rule: { mode: "off", instruction: "" }, contact_rules: [] } } } } } },
          } as unknown as KernelEventRecord)
        }
      }
    }
  }
  emitServices(mobian)

  // First load (empty remembered machine services):
  await t.test("first load keeps every initially painted icon at its exact index", async sub => {
    const shell = await mount(sub, {
      compact: true,
      storage,
      kernels: [mobian],
      entries: [{ kernelId: mobian.kernelId, displayName: "mobian", issuer: "cloud", presence: "online" }],
    })
    const initialDesktop = desktopIds(shell.doc)
    const initialDock = dockIds(shell.doc)
    assert.equal(initialDesktop.includes("phone"), false, "first load starts without unremembered Phone")

    // Kernel connects and advertises voice_capable + sms_capable:
    await act(async () => { mobian.setStatus(connected) })
    await settle(80)

    const afterDesktop = desktopIds(shell.doc)
    const afterDock = dockIds(shell.doc)
    assert.equal(afterDesktop.includes("phone"), true, "Phone becomes visible once advertised")
    assert.equal(afterDesktop.includes("messages"), true, "Messages becomes visible once advertised")
    assert.deepEqual(afterDesktop.slice(0, initialDesktop.length), initialDesktop, "no already-painted Desktop icon may shift index when late services arrive")
    assert.deepEqual(afterDock.slice(0, initialDock.length), initialDock, "no already-painted Dock icon may shift index when late services arrive")
    // Capabilities must now be remembered for the second load.
    const stored = JSON.parse(storage.values.get(`${machineServicesStoragePrefix}person-1`) ?? "{}") as Record<string, { phone?: boolean; messages?: boolean }>
    assert.equal(stored["k-mobian"]?.phone, true)
    assert.equal(stored["k-mobian"]?.messages, true)
  })

  // Second load (remembered capabilities in storage): Phone & Messages paint immediately in canonical slots on frame 1!
  await t.test("second load draws remembered Phone and Messages in canonical slots on frame 1", async sub => {
    const mobian2 = new FakeKernel("k-mobian" as KernelId)
    emitServices(mobian2)
    const shell2 = await mount(sub, {
      compact: true,
      storage,
      kernels: [mobian2],
      entries: [{ kernelId: mobian2.kernelId, displayName: "mobian", issuer: "cloud", presence: "online" }],
    })
    const frame1Desktop = desktopIds(shell2.doc)
    const frame1Dock = dockIds(shell2.doc)
    assert.equal(frame1Desktop[1], "phone", "second load paints Phone in canonical 2nd Desktop slot on frame 1")
    assert.equal(frame1Desktop[2], "messages", "second load paints Messages in canonical 3rd Desktop slot on frame 1")
    assert.equal(frame1Dock[3], "phone", "second load paints Phone in canonical 4th Dock slot on frame 1")
    assert.equal(frame1Dock[4], "messages", "second load paints Messages in canonical 5th Dock slot on frame 1")
  })
})

test("Row 3061 (B2b): out-of-order late arrivals (messages then phone) preserve arrival order without shifting each other, and user Dock reorder wins immediately", async t => {
  const { createRoot } = await import("react-dom/client")
  const { SelectedMachineContext } = await import("./selected-machine.js")
  const { useStableVisibleOrder } = await import("./data/use-machine-services.js")
  const { createElement } = await import("react")
  const container = document.createElement("div")
  document.body.append(container)
  const root = createRoot(container)
  t.after(() => { act(() => root.unmount()); container.remove() })

  let latest: readonly string[] = []
  function Harness({ items, orderKey }: { readonly items: readonly string[]; readonly orderKey: string }) {
    latest = useStableVisibleOrder(items, id => id, orderKey)
    return null
  }
  const machine = { kernel: { id: "k-1" as KernelId } as never, select: () => {} }
  const render = (items: readonly string[], orderKey: string) => act(() => {
    root.render(createElement(SelectedMachineContext.Provider, { value: machine }, createElement(Harness, { items, orderKey })))
  })

  // Frame 1: neither messages nor phone yet.
  render(["desktop", "apps", "room", "workflows", "files"], "desktop\0apps\0room\0phone\0messages\0workflows\0files")
  assert.deepEqual(latest, ["desktop", "apps", "room", "workflows", "files"])

  // 300ms: messages arrives first -> appends at end.
  render(["desktop", "apps", "room", "messages", "workflows", "files"], "desktop\0apps\0room\0phone\0messages\0workflows\0files")
  assert.deepEqual(latest, ["desktop", "apps", "room", "workflows", "files", "messages"])

  // 400ms: phone arrives second (canonically before messages!) -> MUST append AFTER messages so messages does not shift!
  render(["desktop", "apps", "room", "phone", "messages", "workflows", "files"], "desktop\0apps\0room\0phone\0messages\0workflows\0files")
  assert.deepEqual(latest, ["desktop", "apps", "room", "workflows", "files", "messages", "phone"])

  // User drags phone to slot 1 (explicit Dock reorder changes userOrderKey) -> user's order wins immediately!
  render(["desktop", "phone", "apps", "room", "messages", "workflows", "files"], "desktop\0phone\0apps\0room\0messages\0workflows\0files")
  assert.deepEqual(latest, ["desktop", "phone", "apps", "room", "messages", "workflows", "files"])
})

test("Row 3061 (C1): PromptSound and PromptVoiceConversation render full-size buttons in pending fallback before chunks load", async () => {
  const { readFileSync } = await import("node:fs")
  const lazySrc = readFileSync(new URL("../../src/terminal-os/lazy-surfaces.tsx", import.meta.url), "utf8")
  const soundLine = lazySrc.split("\n").find(l => l.includes('openedSurface("prompt-sound.load"')) ?? ""
  const voiceLine = lazySrc.split("\n").find(l => l.includes('openedSurface("prompt-voice-conversation.load"')) ?? ""
  assert.ok(soundLine.length > 0 && voiceLine.length > 0)
  // Both openedSurface definitions must supply a 5th `pending` fallback rendering the button (not defaulting to `() => null`).
  assert.match(soundLine, /PendingPromptSound/, "promptSound must supply a PendingPromptSound fallback so mute button never pops in late")
  assert.match(voiceLine, /PendingPromptVoiceConversation/, "promptVoiceConversation must supply a PendingPromptVoiceConversation fallback so talk button never pops in late")
})
