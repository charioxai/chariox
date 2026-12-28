// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Row 1600 (Priority 3): every device/phone switch, tile, slider, and call-policy toggle shows its new state
// synchronously on press even when the machine is slow or silent, supports rapid consecutive toggles, and
// rolls back cleanly with a plain-language notice when the machine refuses.
import "../test-dom.js"
;(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true
import assert from "node:assert/strict"
import test from "node:test"
import { act, type ReactNode } from "react"
import { createRoot } from "react-dom/client"
import type {
  BluetoothState,
  DeviceCommand,
  DisplayState,
  LocationState,
  MobileState,
  PowerState,
  SoundState,
} from "@chariox/kernel-client/device"
import {
  createDataStore,
  decodeWindowResources,
  deviceAirplaneResource,
  deviceAreasResource,
  deviceBluetoothResource,
  deviceDisplayResource,
  deviceLocationResource,
  deviceMobileResource,
  deviceNotificationsResource,
  devicePowerResource,
  deviceSoundResource,
  deviceWifiResource,
  type KernelId,
  type KernelLink,
  type KernelRequest,
  type Navigator,
  type OutlineKernel,
  type Resource,
} from "@chariox/terminal-domain"
import { startKernelCalls } from "@chariox/terminal-domain/voice/kernel-calls"

import { ActionNoticeProvider, DataProvider } from "../data/data-context.js"
import { buttonStyles } from "../button-styles.js"
import { notificationStyles } from "../notification-styles.js"
import { usePhoneStatus } from "../data/use-phone-status.js"
import { QuickSettings } from "../phone-quick-settings.js"
import { PhoneModePage, phoneModes } from "../phone-settings-modes.js"
import { SelectedMachineContext } from "../selected-machine.js"
import { captureUiErrors } from "../test-ui-errors.js"
import { VoiceCallsSettings } from "../voice-calls-settings.js"
import { BluetoothPanel } from "./bluetooth-panel.js"
import { DisplayPanel } from "./display-panel.js"
import { LocationPanel } from "./location-panel.js"
import { MobilePanel } from "./mobile-panel.js"
import { PowerPanel } from "./power-panel.js"
import { SoundPanel } from "./sound-panel.js"

await decodeWindowResources()

const kernelId = "k-slow" as KernelId
const flush = () => act(async () => { await new Promise(done => setTimeout(done, 10)) })

type Deferred<T> = {
  readonly promise: Promise<T>
  readonly resolve: (value: T) => void
  readonly reject: (error: Error) => void
}

function deferred<T>(): Deferred<T> {
  let resolve!: (value: T) => void
  let reject!: (error: Error) => void
  const promise = new Promise<T>((res, rej) => { resolve = res; reject = rej })
  return { promise, resolve, reject }
}

const sampleBluetooth: BluetoothState = {
  enabled: true,
  discovering: false,
  devices: [{ address: "AA:00:00:00:00:01", name: "Headphones", kind: "audio", paired: true, connected: true }],
}
const sampleMobile: MobileState = {
  sim: { state: "ready" },
  operator: "o2",
  registration: "home",
  access_technology: "4g",
  signal_percent: 78,
  data_enabled: true,
  data_connected: true,
  data_roaming_allowed: false,
}
const samplePower: PowerState = {
  battery_percent: 64,
  state: "discharging",
  on_external_power: false,
  warning: "none",
  battery_saving: false,
}
const sampleSound: SoundState = {
  outputs: [{ id: 10, name: "Phone Speaker", default: true, volume_percent: 42, muted: false }],
  inputs: [{ id: 20, name: "Internal Mic", default: true, volume_percent: 75, muted: true }],
  ringer: { volume_percent: 30, muted: false },
}
const sampleDisplay: DisplayState = { brightness_percent: 50 }
const sampleLocation: LocationState = { enabled: false, allow_agents: false, in_use: false, tracking: false, actor: null, interval_s: null, issue: null }

function seedStore() {
  const store = createDataStore({ principal: "user-1", persistence: null })
  store.put(deviceAreasResource, kernelId, undefined, [
    { area: "network", availability: { state: "available", service: "Wi-Fi" } },
    { area: "bluetooth", availability: { state: "available", service: "BlueZ" } },
    { area: "modem", availability: { state: "available", service: "ModemManager" } },
    { area: "sound", availability: { state: "available", service: "PipeWire" } },
    { area: "display", availability: { state: "available", service: "Display" } },
    { area: "power", availability: { state: "available", service: "UPower" } },
    { area: "airplane", availability: { state: "available", service: "Airplane" } },
    { area: "notifications", availability: { state: "available", service: "Notifications" } },
    { area: "location", availability: { state: "available", service: "Location" } },
  ])
  store.put(deviceWifiResource, kernelId, undefined, { enabled: true, radio_available: true, networks: [] })
  store.put(deviceBluetoothResource, kernelId, undefined, sampleBluetooth)
  store.put(deviceMobileResource, kernelId, undefined, sampleMobile)
  store.put(devicePowerResource, kernelId, undefined, samplePower)
  store.put(deviceSoundResource, kernelId, undefined, sampleSound)
  store.put(deviceDisplayResource, kernelId, undefined, sampleDisplay)
  store.put(deviceAirplaneResource, kernelId, undefined, { enabled: false, wifi: true, mobile: true, bluetooth: true })
  store.put(deviceNotificationsResource, kernelId, undefined, { do_not_disturb: false })
  store.put(deviceLocationResource, kernelId, undefined, sampleLocation)
  return store
}

function makeSlowHarness(t: test.TestContext) {
  captureUiErrors(t)
  const store = seedStore()
  const pending: Array<{ readonly command: DeviceCommand; readonly deferred: Deferred<Record<string, unknown>> }> = []
  const notices: string[] = []
  const navigator = {
    kernels: {
      get: () => ({ byId: {}, order: [] }),
      subscribe: () => () => {},
    },
    watchKernelResource(_kernel: KernelId, _resource: Resource<unknown, unknown>, _params: unknown, _feedParams: unknown, _show: (value: unknown) => void) {
      return () => {}
    },
    requestKernel(_kernel: KernelId, request: KernelRequest): Promise<Record<string, unknown>> {
      const command = (request as { Device?: { command?: DeviceCommand } }).Device?.command
      assert.ok(command, "expected Device command")
      if (command.op === "bluetooth" && command.action === "set_discovering") {
        return Promise.resolve({ Device: { result: { op: "bluetooth", bluetooth: sampleBluetooth } } })
      }
      const d = deferred<Record<string, unknown>>()
      pending.push({ command, deferred: d })
      return d.promise
    },
  } as unknown as Navigator

  const mount = async (page: ReactNode) => {
    const host = document.createElement("div")
    document.body.append(host)
    const root = createRoot(host)
    t.after(async () => { await act(async () => root.unmount()); host.remove() })
    await act(async () => root.render(
      <DataProvider store={store}>
        <ActionNoticeProvider notify={text => { notices.push(text) }}>
          <SelectedMachineContext.Provider value={{ kernel: null, select: () => {} }}>{page}</SelectedMachineContext.Provider>
        </ActionNoticeProvider>
      </DataProvider>,
    ))
    await flush()
    return host
  }

  return { store, navigator, pending, notices, mount }
}

test("Device settings switches flip synchronously while the machine is silent and roll back cleanly on refusal", async t => {
  const h = makeSlowHarness(t)
  const host = await h.mount(
    <>
      <BluetoothPanel navigator={h.navigator} kernelId={kernelId} />
      <MobilePanel navigator={h.navigator} kernelId={kernelId} />
      <PowerPanel navigator={h.navigator} kernelId={kernelId} />
      <SoundPanel navigator={h.navigator} kernelId={kernelId} />
      <LocationPanel navigator={h.navigator} kernelId={kernelId} unavailableReason={null} />
    </>,
  )

  const bt = host.querySelector<HTMLInputElement>("#device-bluetooth-enabled")!
  assert.equal(bt.checked, true)
  await act(async () => bt.click())
  assert.equal(bt.checked, false, "Bluetooth switch must flip immediately before kernel replies")
  assert.equal(bt.disabled, false, "Bluetooth switch must stay interactive for rapid toggling")
  // Rapid second toggle while the first RPC is still pending.
  await act(async () => bt.click())
  assert.equal(bt.checked, true, "second rapid Bluetooth toggle must apply immediately")
  // First RPC fails -> must NOT clobber the newer pending toggle.
  await act(async () => { h.pending[0]!.deferred.reject(new Error("Timed out")) })
  await flush()
  assert.equal(bt.checked, true, "stale failure from superseded toggle must not clobber newer state")
  await act(async () => { h.pending[1]!.deferred.resolve({ Device: { result: { op: "bluetooth", bluetooth: { ...sampleBluetooth, enabled: true } } } }) })
  await flush()
  assert.equal(bt.checked, true)

  // Mobile data + roaming flip independently without waiting.
  const mobileData = host.querySelector<HTMLInputElement>("#device-mobile-data")!
  const mobileRoaming = host.querySelector<HTMLInputElement>("#device-mobile-roaming")!
  await act(async () => { mobileData.click(); mobileRoaming.click() })
  assert.equal(mobileData.checked, false, "Mobile data switch must flip immediately")
  assert.equal(mobileRoaming.checked, true, "Data roaming switch must flip immediately alongside pending mobile data toggle")
  // Rejecting mobile data rolls back only mobile data, keeping roaming optimistic.
  const mobileDataRpc = h.pending.find(p => p.command.op === "mobile" && p.command.action === "set_data_enabled")!
  await act(async () => { mobileDataRpc.deferred.reject(new Error("Modem busy")) })
  await flush()
  assert.equal(mobileData.checked, true, "refused mobile data toggle must roll back")
  assert.equal(mobileRoaming.checked, true, "independent pending roaming toggle must survive mobile data rollback")

  // Battery saving switch flips immediately.
  const batterySaving = host.querySelector<HTMLInputElement>('input[aria-label="Battery saving"]')!
  assert.equal(batterySaving.checked, false)
  await act(async () => batterySaving.click())
  assert.equal(batterySaving.checked, true, "Battery saving switch must flip immediately")
  assert.equal(batterySaving.disabled, false)

  // Sound mute switches flip immediately.
  const outMute = host.querySelector<HTMLInputElement>("#device-sound-output-mute")!
  await act(async () => outMute.click())
  assert.equal(outMute.checked, true, "Speaker mute switch must flip immediately")

  // Location switches flip independently and immediately.
  const loc = host.querySelector<HTMLInputElement>('input[aria-label="Location"]')!
  const locAgents = host.querySelector<HTMLInputElement>('input[aria-label="Allow agents to use location"]')!
  await act(async () => { loc.click(); locAgents.click() })
  assert.equal(loc.checked, true, "Location switch must flip immediately")
  assert.equal(locAgents.checked, true, "Allow agents switch must flip immediately")
})

test("Brightness and Volume sliders hold their released value instead of snapping back while the machine is slow", async t => {
  const h = makeSlowHarness(t)
  const host = await h.mount(
    <>
      <DisplayPanel navigator={h.navigator} kernelId={kernelId} />
      <SoundPanel navigator={h.navigator} kernelId={kernelId} />
    </>,
  )

  const dragAndRelease = async (selector: string, nextValue: string) => {
    const slider = host.querySelector<HTMLInputElement>(selector)!
    await act(async () => {
      slider.dispatchEvent(new window.Event("pointerdown", { bubbles: true }))
      Object.getOwnPropertyDescriptor(window.HTMLInputElement.prototype, "value")!.set!.call(slider, nextValue)
      slider.dispatchEvent(new window.Event("input", { bubbles: true }))
      slider.dispatchEvent(new window.Event("change", { bubbles: true }))
      slider.dispatchEvent(new window.Event("pointerup", { bubbles: true }))
    })
    return slider
  }

  const brightness = await dragAndRelease("#device-display-brightness", "82")
  assert.equal(brightness.value, "82", "Brightness slider must stay at 82% after pointerup instead of snapping back to 50%")
  assert.equal(brightness.disabled, false, "Brightness slider must stay interactive while saving")
  const brightnessRpc = h.pending.find(p => p.command.op === "display" && p.command.action === "set_brightness")!
  await act(async () => { brightnessRpc.deferred.reject(new Error("Could not write brightness")) })
  await flush()
  assert.equal(brightness.value, "50", "Brightness slider must roll back to 50% if the kernel refuses")

  const volume = await dragAndRelease("#device-sound-output-volume", "76")
  assert.equal(volume.value, "76", "Volume slider must stay at 76% after pointerup instead of snapping back to 42%")
  assert.equal(volume.disabled, false)
})

test("QuickSettings tiles and PhoneModePage flip immediately against a silent machine", async t => {
  const h = makeSlowHarness(t)
  const prevShowModal = window.HTMLDialogElement.prototype.showModal
  const prevClose = window.HTMLDialogElement.prototype.close
  window.HTMLDialogElement.prototype.showModal = function () { this.setAttribute("open", "") }
  window.HTMLDialogElement.prototype.close = function () { this.removeAttribute("open") }

  function QuickHost() {
    const status = usePhoneStatus(h.navigator, kernelId)
    return (
      <>
        <QuickSettings navigator={h.navigator} kernel={kernelId} status={status} close={() => {}} onSettings={() => {}} />
        <PhoneModePage mode={phoneModes[0]} enabled={status.airplane?.enabled ?? false} navigator={h.navigator} kernel={kernelId} />
      </>
    )
  }

  const host = await h.mount(<QuickHost />)
  t.after(() => {
    window.HTMLDialogElement.prototype.showModal = prevShowModal
    window.HTMLDialogElement.prototype.close = prevClose
  })
  const dndTile = host.querySelector<HTMLButtonElement>('button.quick-tile[aria-label="Do not disturb"]')!
  assert.equal(dndTile.getAttribute("aria-checked"), "false")
  await act(async () => { dndTile.click() })
  assert.equal(dndTile.getAttribute("aria-checked"), "true", "Do not disturb tile must flip immediately")
  assert.equal(dndTile.disabled, false)
  assert.equal(dndTile.querySelector("small")?.textContent, "On")
  // Refusal on QuickSettings tile rolls back and notifies the owner in plain words.
  const dndRpc = h.pending.find(p => p.command.op === "notifications")!
  await act(async () => { dndRpc.deferred.reject(new Error("Service unavailable")) })
  await flush()
  assert.equal(dndTile.getAttribute("aria-checked"), "false", "refused QuickSettings tile must roll back")
  assert.equal(dndTile.querySelector("small")?.textContent, "Off")
  assert.match(h.notices.at(-1) ?? "", /Couldn’t turn on Do not disturb/)

  const airplaneSwitch = host.querySelector<HTMLInputElement>('[data-device-panel="airplane"] input[type="checkbox"]')!
  assert.equal(airplaneSwitch.checked, false)
  await act(async () => airplaneSwitch.click())
  assert.equal(airplaneSwitch.checked, true, "Airplane mode switch must flip immediately")
  assert.equal(airplaneSwitch.disabled, false)
  // Shared DataStore controller keeps QuickSettings Airplane tile in sync immediately too!
  const airplaneTile = host.querySelector<HTMLButtonElement>('button.quick-tile[aria-label="Airplane mode"]')!
  assert.equal(airplaneTile.getAttribute("aria-checked"), "true", "QuickSettings Airplane tile must reflect optimistic state immediately")
})

test("VoiceCallsSettings Quiet hours switch flips immediately against a slow kernel and rolls back on refusal", async t => {
  captureUiErrors(t)
  const kernel = {
    id: kernelId,
    name: "Show phone",
    machineName: "Show phone",
    lastSeenAt: null,
    connectivity: { state: "connected", protocol: 1100 },
    connectivityLabel: "Connected",
    machinePresence: "online",
    availability: { listed: true, shown: true },
    roomList: { state: "ready" },
    unreadAgentCount: 0,
    projects: [],
  } as unknown as OutlineKernel

  const initialPolicy = {
    inbound_mode: "ask_owner",
    allowed_numbers: ["+14155550101"],
    blocked_numbers: [],
    max_call_duration_secs: 600,
    quiet_hours: null,
  }
  const setPolicyDeferred: Array<Deferred<Record<string, unknown>>> = []
  const link: KernelLink = {
    kernelId,
    send<T>(request: KernelRequest) {
      const command = (request.Call as { command: Record<string, unknown> } | undefined)?.command ?? {}
      if (command.op === "set_policy") {
        const d = deferred<Record<string, unknown>>()
        setPolicyDeferred.push(d)
        return d.promise as Promise<T>
      }
      return Promise.resolve({
        Call: {
          result: {
            event: "status",
            status: {
              modem: { state: "watching", modem_id: "0", model: "EG25-G" },
              policy: initialPolicy,
              open_calls: [],
            },
          },
        },
      } as T)
    },
    onEvent: () => () => {},
    async watchRoomList() {},
    async watchResources() { return [] },
    async watchSession() {},
    async unwatchSession() {},
    status: () => ({ state: "ready", protocol: 1100 }),
    onStatus: () => () => {},
    async close() {},
  }
  const calls = startKernelCalls(() => link)
  const host = document.body.appendChild(document.createElement("div"))
  const root = createRoot(host)
  t.after(async () => {
    await act(async () => root.unmount())
    host.remove()
    await calls.close()
  })
  await act(async () => root.render(<VoiceCallsSettings calls={calls} kernel={kernel} />))
  await flush()

  const toggle = host.querySelector<HTMLButtonElement>("[data-calls-quiet-hours-toggle]")!
  assert.equal(toggle.getAttribute("aria-checked"), "false")
  await act(async () => toggle.click())
  assert.equal(toggle.getAttribute("aria-checked"), "true", "Quiet hours switch must flip immediately before kernel replies")
  assert.equal(toggle.disabled, false, "Quiet hours switch must stay interactive")

  await act(async () => { setPolicyDeferred[0]!.reject(new Error("Modem busy")) })
  await flush()
  assert.equal(toggle.getAttribute("aria-checked"), "false", "Quiet hours switch must roll back on refusal")
  assert.ok(host.querySelector("[data-calls-save-error]"), "error message must show on rollback")

  // Concurrent saves: turn Quiet hours on (save A), then change Max call duration (save B);
  // B rejects before A resolves -> A must stay visible and reconcile cleanly once A resolves.
  const startCount = setPolicyDeferred.length
  await act(async () => toggle.click())
  assert.equal(toggle.getAttribute("aria-checked"), "true", "save A flips Quiet hours on immediately")

  // Trigger save B (Max call duration -> 30 min = 1800s) via the ChoiceRow menu.
  const durationBtn = [...host.querySelectorAll<HTMLButtonElement>("button")].find(btn => btn.textContent?.includes("10 min"))!
  assert.ok(durationBtn, "Max call duration button should be present")
  await act(async () => durationBtn.click())
  const thirtyMin = [...document.querySelectorAll<HTMLButtonElement>('[role="menuitemradio"], [role="option"], button')].find(btn => btn.textContent?.trim() === "30 min")!
  assert.ok(thirtyMin, "30 min option should appear in menu")
  await act(async () => thirtyMin.click())
  assert.equal(setPolicyDeferred.length, startCount + 2, "both save A and save B should be in flight")
  assert.equal(toggle.getAttribute("aria-checked"), "true", "Quiet hours stays on while save B is pending")
  assert.ok(host.textContent?.includes("30 min"), "Max call duration updates optimistically to 30 min")

  // Save B fails first -> only B rolls back to 10 min; A stays pending (Quiet hours still on).
  await act(async () => { setPolicyDeferred[startCount + 1]!.reject(new Error("Policy refused")) })
  await flush()
  assert.equal(toggle.getAttribute("aria-checked"), "true", "failing save B must not wipe still-pending save A")
  assert.ok(host.textContent?.includes("10 min"), "failed save B rolls Max call duration back to 10 min")

  // Save A later resolves with Quiet hours enabled -> visible state must retain A's accepted policy.
  await act(async () => {
    setPolicyDeferred[startCount]!.resolve({
      Call: {
        result: {
          event: "status",
          status: {
            modem: { state: "watching", modem_id: "0", model: "EG25-G" },
            policy: { ...initialPolicy, quiet_hours: { start_minute: 22 * 60, end_minute: 7 * 60 } },
            open_calls: [],
          },
        },
      },
    })
  })
  await flush()
  assert.equal(toggle.getAttribute("aria-checked"), "true", "resolving save A after save B failed must keep Quiet hours on")
  assert.ok(host.textContent?.includes("22:00–07:00"), "accepted Quiet hours schedule must stay displayed")
  assert.ok(host.textContent?.includes("10 min"), "Max call duration remains confirmed 10 min")
})

test("row 1600: Bluetooth, Battery, and PhoneMode share the canonical SettingsRow pattern and aligned switch/action insets", async t => {
  const h = makeSlowHarness(t)
  const host = await h.mount(
    <>
      <BluetoothPanel navigator={h.navigator} kernelId={kernelId} />
      <PowerPanel navigator={h.navigator} kernelId={kernelId} />
      <PhoneModePage mode={phoneModes[0]} enabled={false} navigator={h.navigator} kernel={kernelId} />
    </>,
  )

  for (const [panel, label] of [
    ["bluetooth", "Bluetooth"],
    ["power", "Battery saving"],
    ["airplane", "Airplane mode"],
  ] as const) {
    const row = host.querySelector(`[data-device-panel="${panel}"] [data-settings-row="${label}"]`)
    assert.ok(row, `${panel} must render a canonical SettingsRow for ${label}`)
    assert.ok(row.classList.contains("status-row") && row.classList.contains("settings-kernel"), `${panel} row must use .status-row.settings-kernel`)
    const detail = row.querySelector(".kernel-choice-name > small")
    assert.ok(detail && (detail.textContent?.trim().length ?? 0) > 0, `${panel} explanation must render inside .kernel-choice-name > small`)
    const sw = row.querySelector<HTMLInputElement>('input.device-switch[role="switch"]')
    assert.ok(sw, `${panel} switch must sit in the SettingsRow action slot`)
  }

  assert.match(
    notificationStyles,
    /\.terminal-os \.notification-exit-switch\.device-switch-row\s*\{\s*padding:\s*0 var\(--density-pad-inline\);\s*\}/,
    "device-switch-row must win the right-padding cascade over notification-exit-switch so all switches share one right edge",
  )
  assert.match(
    buttonStyles,
    /\.terminal-os \.device-setting-row > \.apply-to-all-machines-row\s*\{\s*padding:\s*0 var\(--density-pad-inline\) var\(--density-gap\);\s*\}/,
    "Apply-to-all under a switch row must align right with the switch and group visually with its own row",
  )
})
