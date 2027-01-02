// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "../test-dom.js"
;(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"
import { loaderDelayMs } from "../programs/files/delayed-loading-mark.js"
import type {
  BluetoothState,
  DeviceAreaStatus,
  DeviceCommand,
  DisplayState,
  MobileState,
  PowerState,
  SoundState,
} from "@chariox/kernel-client/device"
import {
  createDataStore,
  decodeWindowResources,
  deviceAreasResource,
  personDocResource,
  createStore,
  type ClientStorage,
  type KernelId,
  type KernelRequest,
  type Navigator,
  type OutlineKernel,
  type ProviderAccountsRegistry,
  type Resource,
} from "@chariox/terminal-domain"
import { phoneSettingsSections, settingsSections, type ShellState } from "@chariox/terminal-os-model"

import { ActionNoticeProvider, DataProvider } from "../data/data-context.js"
import type { LookHost } from "@chariox/ui-web-platform/look-host"
import { SelectedMachineContext, type SelectedMachine } from "../selected-machine.js"
import { customizeChunk, deviceSettingsChunk, SettingsWindow, type SettingsServices } from "../settings-window.js"
import { terminalOsStyles } from "../styles.js"
import { captureUiErrors } from "../test-ui-errors.js"

// Settings draws here without its chunk, which loads the window resources' decoders before the window's first read.
await decodeWindowResources()

const flush = () => act(async () => { await new Promise(done => setTimeout(done, 30)) })

// With no connected or previously known lock-capable machine, Settings omits Lock screen.
// Settings lists Archived Rooms and Addresses after Dictation; neither is a stored section.
const shownSettingsSections = settingsSections.flatMap(id => id === "dictation" ? [id, "archived", "addresses"] : [id])
const sectionsBeforeLock = shownSettingsSections.filter(id => id !== "lock")

const laptopAreas: readonly DeviceAreaStatus[] = [
  { area: "network", availability: { state: "available", service: "Wi-Fi" } },
  { area: "bluetooth", availability: { state: "available", service: "Bluetooth" } },
  { area: "modem", availability: { state: "absent", reason: "No cellular modem" } },
  { area: "sound", availability: { state: "available", service: "CoreAudio" } },
  { area: "display", availability: { state: "available", service: "Display" } },
  { area: "power", availability: { state: "available", service: "Battery" } },
]

const fullAreas: readonly DeviceAreaStatus[] = [
  { area: "network", availability: { state: "available", service: "NetworkManager" } },
  { area: "bluetooth", availability: { state: "available", service: "BlueZ" } },
  { area: "modem", availability: { state: "available", service: "ModemManager" } },
  { area: "sound", availability: { state: "available", service: "PipeWire" } },
  { area: "display", availability: { state: "available", service: "GNOME DisplayConfig" } },
  { area: "power", availability: { state: "available", service: "UPower" } },
  { area: "location", availability: { state: "available", service: "Location" } },
]

const absentAreas: readonly DeviceAreaStatus[] = [
  { area: "network", availability: { state: "absent", reason: "No NetworkManager" } },
  { area: "bluetooth", availability: { state: "absent", reason: "No BlueZ" } },
  { area: "modem", availability: { state: "absent", reason: "No ModemManager" } },
  { area: "sound", availability: { state: "absent", reason: "No PipeWire" } },
  { area: "display", availability: { state: "absent", reason: "No display service" } },
  { area: "power", availability: { state: "absent", reason: "No battery" } },
]

const sampleMobileLocked: MobileState = {
  sim: { state: "pin_required", retries_left: 3 },
  operator: "Vodafone.de",
  registration: "home",
  access_technology: "4g",
  signal_percent: 78,
  data_enabled: true,
  data_connected: false,
  data_roaming_allowed: false,
}

const sampleBluetooth: BluetoothState = {
  enabled: true,
  discovering: false,
  devices: [
    { address: "AA:00:00:00:00:01", name: "Headphones", kind: "audio", paired: true, connected: true, battery_percent: 80 },
    { address: "AA:00:00:00:00:02", name: "Speaker", kind: "audio", paired: false, connected: false },
  ],
}

const sampleSound: SoundState = {
  outputs: [
    { id: 10, name: "Phone Speaker", default: true, volume_percent: 42, muted: false },
    { id: 11, name: "Headphones", default: false, volume_percent: 55, muted: false },
  ],
  inputs: [{ id: 20, name: "Internal Mic", default: true, volume_percent: 75, muted: false }],
}

const sampleDisplay: DisplayState = { brightness_percent: 62 }

const samplePower: PowerState = {
  battery_percent: 14,
  state: "discharging",
  seconds_to_empty: 3600,
  on_external_power: false,
  warning: "low",
}

function makeKernel(
  id: string,
  name: string,
  protocol: number,
  options?: { readonly machineName?: string | null; readonly hardwareModel?: string | null },
): OutlineKernel {
  return {
    id: id as KernelId,
    name,
    machineName: options?.machineName ?? null,
    hardwareModel: options?.hardwareModel ?? null,
    shared: false,
    connectivity: { state: "connected", protocol },
    availability: { listed: true, shown: true },
    roomList: { state: "ready" },
    projects: [],
    heartbeatAt: Date.now(),
    lastSeenAt: Date.now(),
  } as unknown as OutlineKernel
}

function makeMemoryStorage(): ClientStorage {
  const map = new Map<string, string>()
  return {
    read: key => {
      const raw = map.get(key.name)
      return raw === undefined ? undefined : key.parse(raw)
    },
    write: (key, value) => {
      map.set(key.name, key.serialize(value))
      return { saved: true }
    },
  }
}

type WatcherEntry = {
  readonly kernelId: KernelId
  readonly resource: Resource<unknown, unknown>
  readonly feedParams: Record<string, unknown>
  readonly show: (value: unknown) => void
}

function makeHarness(t: test.TestContext, options: {
  readonly kernels: readonly OutlineKernel[]
  readonly areasByKernel: Readonly<Record<string, readonly DeviceAreaStatus[]>>
  readonly selectedKernelId?: KernelId | null
  readonly onSelectKernel?: (id: KernelId) => void
  readonly onDeviceCommand?: (kernelId: KernelId, command: DeviceCommand) => Promise<Record<string, unknown>>
  readonly compact?: boolean
  readonly renderWifi?: SettingsServices["renderWifi"]
  /** What an earlier page remembered of each machine's device areas: in the store before anything connects. */
  readonly noInitialModemData?: boolean
  readonly rememberedAreas?: Readonly<Record<string, readonly DeviceAreaStatus[]>>
}) {
  const prevMatchMedia = window.matchMedia
  if (options.compact) {
    window.matchMedia = ((query: string) => ({
      matches: query.includes("max-width"),
      media: query,
      onchange: null,
      addEventListener: () => {},
      removeEventListener: () => {},
      addListener: () => {},
      removeListener: () => {},
      dispatchEvent: () => false,
    })) as typeof window.matchMedia
    t.after(() => { window.matchMedia = prevMatchMedia })
  }

  const outer = document.createElement("div")
  outer.className = "terminal-os"
  const shell = document.createElement("div")
  shell.className = "shell"
  const mountNode = document.createElement("div")
  shell.append(mountNode)
  outer.append(shell)
  document.body.append(outer)
  const root = createRoot(mountNode)
  t.after(async () => { await act(async () => root.unmount()); outer.remove() })

  const watchers: WatcherEntry[] = []
  const sent: { readonly kernelId: KernelId; readonly command: DeviceCommand }[] = []
  const data = createDataStore({ principal: "user-1", persistence: null })
  const storage = makeMemoryStorage()
  for (const [kernelId, areas] of Object.entries(options.rememberedAreas ?? {})) data.put(deviceAreasResource, kernelId as KernelId, undefined, areas)

  const initialByFeed: Record<string, Record<string, unknown>> = {
    modem: { result: { op: "mobile", mobile: sampleMobileLocked } },
    bluetooth: { result: { op: "bluetooth", bluetooth: sampleBluetooth } },
    sound: { result: { op: "sound", sound: sampleSound } },
    display: { result: { op: "display", display: sampleDisplay } },
    power: { result: { op: "power", power: samplePower } },
  }

  if (options.noInitialModemData) delete initialByFeed["modem"]

  const reports = new Map<KernelId, Record<string, unknown>>()
  const pushSnapshot = (kernelId: KernelId, feed: string, area: string | undefined, value: unknown) => {
    if (feed === "device_area" && area !== undefined && value && typeof value === "object") {
      reports.set(kernelId, { ...reports.get(kernelId), [area]: value })
    }
    for (const entry of watchers) {
      if (entry.kernelId !== kernelId) continue
      if (entry.resource.feed !== feed) continue
      if (area !== undefined && entry.feedParams.area !== area) continue
      const sanitized = entry.resource.sanitize(value)
      if (sanitized !== undefined) {
        data.put(entry.resource as Resource<unknown, undefined>, kernelId, undefined, sanitized)
        entry.show(sanitized)
      }
    }
  }

  const navigator = {
    watchKernelResource(kernelId: KernelId, resource: Resource<unknown, unknown>, _params: unknown, feedParams: Record<string, unknown>, show: (value: unknown) => void) {
      const entry: WatcherEntry = { kernelId, resource, feedParams, show }
      watchers.push(entry)
      if (resource.feed === "device_areas") {
        const areas = options.areasByKernel[kernelId]
        if (areas) {
          const sanitized = resource.sanitize({ result: { op: "areas", areas } })
          if (sanitized !== undefined) {
            data.put(resource as Resource<unknown, undefined>, kernelId, undefined, sanitized)
            queueMicrotask(() => show(sanitized))
          }
        }
      } else if (resource.feed === "device_area" && typeof feedParams.area === "string") {
        const payload = reports.get(kernelId)?.[feedParams.area] ?? initialByFeed[feedParams.area]
        if (payload) {
          const sanitized = resource.sanitize(payload)
          if (sanitized !== undefined) {
            data.put(resource as Resource<unknown, undefined>, kernelId, undefined, sanitized)
            queueMicrotask(() => show(sanitized))
          }
        }
      }
      return () => {
        const idx = watchers.indexOf(entry)
        if (idx >= 0) watchers.splice(idx, 1)
      }
    },
    async requestKernel(kernelId: KernelId, request: KernelRequest): Promise<Record<string, unknown>> {
      const deviceReq = (request as { Device?: { command?: DeviceCommand } }).Device?.command
      if (!deviceReq) return {}
      sent.push({ kernelId, command: deviceReq })
      if (options.onDeviceCommand) return options.onDeviceCommand(kernelId, deviceReq)
      if (deviceReq.op === "areas") return { Device: { result: { op: "areas", areas: options.areasByKernel[kernelId] ?? [] } } }
      if (deviceReq.op === "mobile") return { Device: { result: { op: "mobile", mobile: sampleMobileLocked } } }
      if (deviceReq.op === "bluetooth") {
        const discovering = deviceReq.action === "set_discovering" ? deviceReq.on : sampleBluetooth.discovering
        return { Device: { result: { op: "bluetooth", bluetooth: { ...sampleBluetooth, discovering } } } }
      }
      if (deviceReq.op === "sound") return { Device: { result: { op: "sound", sound: sampleSound } } }
      if (deviceReq.op === "display") return { Device: { result: { op: "display", display: sampleDisplay } } }
      if (deviceReq.op === "power" && refusal.power) throw new Error(refusal.power)
      if (deviceReq.op === "power") return { Device: { result: { op: "power", power: samplePower } } }
      return {}
    },
  } as unknown as Navigator

  const look = {
    document: createStore({ activeThemeId: "original", ownThemes: [], overrides: {}, layout: { desktop: {}, phone: {} } }),
    save: async () => {},
    reset: async () => {},
  } as unknown as LookHost

  const refusal: { power: string | null } = { power: null }
  let currentSelected: KernelId | null | undefined = options.selectedKernelId
  let currentKernels: readonly OutlineKernel[] = options.kernels
  // The shell's one selected machine (the top-bar chip): Settings reads it and has no picker of its own.
  const selectedMachine = (): SelectedMachine => ({
    // Without a pick the shell resolves to the first machine, as `resolveSelectedMachine` does.
    kernel: currentSelected === null ? null : currentKernels.find(kernel => kernel.id === currentSelected) ?? currentKernels[0] ?? null,
    select: id => {
      currentSelected = id
      options.onSelectKernel?.(id)
    },
  })
  const servicesFor = (): SettingsServices => ({
    storage,
    principal: "user-1",
    look,
    device: options.compact ? "phone" : "desktop",
    kernels: currentKernels,
    onShortcuts: () => {},
    dictation: {} as SettingsServices["dictation"],
    dictationKernel: null,
    renderWifi: options.renderWifi,
    request: null,
    acknowledgeRequest: () => {},
    updates: {
      view: { count: 0, lines: [], machines: [] },
      reported: true,
      ownMachinesCount: options.kernels.filter(k => !k.shared).length,
      machineIdForKernel: () => null,
      reportedForMachine: () => true,
      pendingForMachine: () => false,
      countForKernel: () => 0,
      outcomes: new Map(),
      check: () => {},
      apply: () => {},
      skip: () => {},
    },
    accounts: {
      registry: { forKernel: () => null } as unknown as ProviderAccountsRegistry,
      notify: () => {},
      openVault: () => {},
      usageSummaries: {},
      usageAlerts: {},
      refreshUsageKernel: async () => {},
      navigator,
      setUsageViewerOpen: () => {},
    },
  })

  const notices: string[] = []
  const note = (text: string) => { notices.push(text) }
  const render = async (nextSelected?: KernelId | null, nextKernels?: readonly OutlineKernel[]) => {
    if (nextSelected !== undefined) currentSelected = nextSelected
    if (nextKernels !== undefined) currentKernels = nextKernels
    await act(async () => root.render(
      <DataProvider store={data}>
        <ActionNoticeProvider notify={note}>
          <SelectedMachineContext.Provider value={selectedMachine()}>
            <SettingsWindow
              services={servicesFor()}
              programs={{ navigator, shell: {} as ShellState, current: true, openApp: () => {} }}
              request={null}
              section="appearance"
            />
          </SelectedMachineContext.Provider>
        </ActionNoticeProvider>
      </DataProvider>,
    ))
    await flush()
  }

  return { shell, data, storage, sent, notices, refusal, pushSnapshot, render, unmount: () => act(async () => root.unmount()) }
}

test("C1041-1: desktop top-bar selection Mac -> Linux laptop -> phone -> b3 drives real capabilities with NO machine name/label in Settings, clean About, and silent Apply-to-all", async t => {
  const errors = captureUiErrors(t)
  const mac = makeKernel("k-mac", "Mac", 1040, { machineName: "Alexs-MacBook-Pro", hardwareModel: "MacBook Pro" })
  const linuxLaptop = makeKernel("k-laptop", "Work laptop", 1040, { machineName: "thinkpad", hardwareModel: "ThinkPad X1" })
  const phone = makeKernel("k-phone", "Personal phone", 1040, { machineName: "oneplus-enchilada", hardwareModel: "OnePlus 6" })
  const b3 = makeKernel("k-b3", "b3", 1040, { machineName: "b3.internal", hardwareModel: null })
  const harness = makeHarness(t, {
    kernels: [mac, linuxLaptop, phone, b3],
    selectedKernelId: mac.id,
    areasByKernel: { "k-mac": absentAreas, "k-laptop": laptopAreas, "k-phone": fullAreas, "k-b3": absentAreas },
  })
  await harness.render()

  const sectionIds = () => [...harness.shell.querySelectorAll<HTMLElement>("[data-settings-section]")].map(el => el.dataset.settingsSection)
  const sidebarText = () => harness.shell.querySelector<HTMLElement>("nav[aria-label='Settings sections']")?.textContent ?? ""

  // NO machine picker and NO machine name/label heading anywhere in Settings sidebar
  assert.ok(harness.shell.querySelector("[data-settings-group='device']") === null, "no machine name/label heading inside Settings")
  assert.ok(harness.shell.querySelector("[data-settings-machine-picker]") === null, "no machine picker inside Settings")
  assert.equal(harness.shell.querySelector("[data-settings-group='chariox']")?.textContent, "Chariox")

  // 1. Mac (macOS unsupported.rs: all hardware areas absent) -> About only; sidebar never prints "Mac"; About shows Name + Model
  assert.equal(sidebarText().includes("MacBook"), false)
  assert.deepEqual(sectionIds(), ["about", ...shownSettingsSections])
  await act(async () => harness.shell.querySelector<HTMLButtonElement>("[data-settings-section='about']")!.click())
  await flush()
  const macAboutRows = [...harness.shell.querySelectorAll<HTMLElement>("[data-device-panel='about'] [data-settings-row]")].map(el => el.dataset.settingsRow)
  assert.deepEqual(macAboutRows, ["Name", "Model"])
  assert.ok(harness.shell.querySelector("[data-action='apply-to-all-machines']") === null, "About never offers Apply to all machines")
  const macAboutText = harness.shell.querySelector("[data-device-panel='about']")!.textContent ?? ""
  assert.match(macAboutText, /MacBook Pro/)
  assert.equal(/Kernel ID|Protocol|Hardware services|No manageable/i.test(macAboutText), false)

  // 2. Linux laptop -> 5 real areas + About (no Mobile, no unbacked Lock/Notifications, no "Work laptop" in sidebar)
  await harness.render(linuxLaptop.id)
  assert.equal(sidebarText().includes("Work laptop"), false, "Settings sidebar never prints machine name")
  assert.deepEqual(sectionIds(), ["wifi", "bluetooth", "sound", "display", "power", "about", ...shownSettingsSections])

  // 3. Personal phone -> 6 real areas + About; sidebar & Sound/Display never print "Personal phone"
  await harness.render(phone.id)
  assert.equal(sidebarText().includes("Personal phone"), false, "Settings sidebar never prints machine name")
  assert.deepEqual(sectionIds(), [...phoneSettingsSections, ...shownSettingsSections])

  // Display shows NO Apply-to-all before changing a value; after changing brightness, ONLY that row shows it,
  // applies ONLY to Work laptop (silently skipping Mac and b3 with zero errors), and clears after one-time apply.
  await act(async () => harness.shell.querySelector<HTMLButtonElement>("[data-settings-section='display']")!.click())
  await flush()
  assert.equal((harness.shell.textContent ?? "").includes("Personal phone"), false, "Settings Display page never prints machine name")
  assert.ok(harness.shell.querySelector("[data-action='apply-to-all-machines']") === null, "no page-level Apply to all machines before a value changes")
  const displaySlider = harness.shell.querySelector<HTMLInputElement>("#device-display-brightness")!
  await act(async () => {
    const setter = Object.getOwnPropertyDescriptor(window.HTMLInputElement.prototype, "value")!.set!
    setter.call(displaySlider, "74")
    displaySlider.dispatchEvent(new window.Event("input", { bubbles: true }))
    displaySlider.dispatchEvent(new window.Event("change", { bubbles: true }))
  })
  await flush()
  const applyBtn = harness.shell.querySelector<HTMLButtonElement>("[data-action='apply-to-all-machines']")!
  assert.ok(applyBtn, "Display brightness row offers Apply to all machines right after changing it")
  assert.equal(applyBtn.textContent, "Apply brightness to all machines")
  assert.ok(applyBtn.classList.contains("apply-to-all-machines") && applyBtn.classList.contains("button-secondary"), "uses the shared secondary Apply to all machines button")
  assert.ok(applyBtn.closest(".apply-to-all-machines-row")?.closest(".device-slider-row"), "right-aligned under the changed setting row")
  harness.sent.length = 0
  await act(async () => applyBtn.click())
  await flush()
  const brightnessTargets = harness.sent
    .filter(entry => entry.command.op === "display" && entry.command.action === "set_brightness")
    .map(entry => ({ kernelId: entry.kernelId, percent: entry.command.op === "display" && entry.command.action === "set_brightness" ? entry.command.percent : -1 }))
  assert.deepEqual(brightnessTargets, [{ kernelId: linuxLaptop.id, percent: 74 }], "applies only to machines with Display, skipping Mac and b3 silently")
  assert.deepEqual(errors.scopes(), [], "skipping machines without Display emits zero UI errors")
  assert.ok(harness.shell.querySelector("[data-action='apply-to-all-machines']") === null, "one-time Apply to all machines hides after applying")

  // Sound: NO page-level Apply to all machines; toggling Output Mute shows it ONLY on that row and copies ONLY output mute
  await act(async () => harness.shell.querySelector<HTMLButtonElement>("[data-settings-section='sound']")!.click())
  await flush()
  assert.ok(harness.shell.querySelector("[data-action='apply-to-all-machines']") === null, "Sound has no page-level Apply to all machines button")
  await act(async () => harness.shell.querySelector<HTMLInputElement>("#device-sound-output-mute")!.click())
  await flush()
  const muteApply = harness.shell.querySelector<HTMLButtonElement>("[data-sound-mute-row='output'] [data-action='apply-to-all-machines']")!
  assert.ok(muteApply, "Output Mute row shows per-setting Apply to all machines after toggling")
  assert.equal(muteApply.textContent, "Apply mute to all machines")
  assert.equal(harness.shell.querySelectorAll("[data-action='apply-to-all-machines']").length, 1, "only the changed row shows Apply to all machines")
  harness.sent.length = 0
  await act(async () => muteApply.click())
  await flush()
  const soundTargets = harness.sent.filter(entry => entry.command.op === "sound")
  assert.deepEqual(
    soundTargets.map(entry => ({ kernelId: entry.kernelId, command: entry.command })),
    [{ kernelId: linuxLaptop.id, command: { op: "sound", action: "set_muted", target: "output", muted: true } }],
    "applies ONLY the changed Output Mute setting to machines with Sound (not output device or volume)",
  )
  assert.deepEqual(errors.scopes(), [], "skipping machines without Sound emits zero UI errors")

  // Mobile with SIM PIN required does NOT offer Apply to all machines
  await act(async () => harness.shell.querySelector<HTMLButtonElement>("[data-settings-section='mobile']")!.click())
  await flush()
  assert.ok(harness.shell.querySelector("[data-action='apply-to-all-machines']") === null, "SIM-locked Mobile never offers Apply to all machines")

  // 4. Desktop chip switches to b3 -> About only, falls back cleanly, omits unknown Model (never shows hostname b3.internal)
  await harness.render(b3.id)
  assert.equal(sidebarText().includes("b3"), false, "Settings sidebar never prints machine name")
  assert.deepEqual(sectionIds(), ["about", ...shownSettingsSections])
  const b3AboutRows = [...harness.shell.querySelectorAll<HTMLElement>("[data-device-panel='about'] [data-settings-row]")].map(el => el.dataset.settingsRow)
  assert.deepEqual(b3AboutRows, ["Name"], "unknown hardware model leaves Model row out (never shows hostname)")
  const b3AboutText = harness.shell.querySelector("[data-device-panel='about']")!.textContent ?? ""
  assert.equal(/b3\.internal|Kernel ID|Protocol|Hardware services|No manageable/i.test(b3AboutText), false)
})

test("C1041-1: zero machines linked shows only Chariox sections ('Machines', no device group)", async t => {
  captureUiErrors(t)
  const harness = makeHarness(t, {
    kernels: [],
    areasByKernel: {},
  })
  await harness.render()
  const ids = [...harness.shell.querySelectorAll<HTMLElement>("[data-settings-section]")].map(el => el.dataset.settingsSection)
  assert.deepEqual(ids, [...sectionsBeforeLock])
  assert.equal(harness.shell.querySelector("[data-settings-section='machines']")!.textContent, "Machines")
  assert.ok(harness.shell.querySelector("[data-settings-group]") === null)
})

test("the code of Customize comes with the Appearance section, before the first press on it", async t => {
  captureUiErrors(t)
  const harness = makeHarness(t, { kernels: [], areasByKernel: {} })
  // The module puts its styles in the page as it loads. No test of this file presses Customize, so only the section itself can have loaded it.
  const loaded = () => document.head.querySelector("[data-chariox-sheet='appearance-customize']") !== null
  await harness.render()
  for (let i = 0; i < 100 && !loaded(); i++) await flush()
  assert.equal(loaded(), true)
})

test("Customize whose code did not load says so and offers the reload, instead of a press that does nothing", async t => {
  captureUiErrors(t)
  const harness = makeHarness(t, { kernels: [], areasByKernel: {} })
  harness.data.put(personDocResource, null, undefined, { themes: {}, appearance: { overrides: {} }, layout: { desktop: { dock: { apps: {} } }, phone: { dock: { apps: {} } } }, deviceOnly: [] })
  await harness.render()
  for (let i = 0; i < 100 && !harness.shell.querySelector("[data-action='customize']:enabled"); i++) await flush()
  t.mock.method(customizeChunk, "state", () => "failed")
  t.mock.method(customizeChunk, "load", () => Promise.reject(new Error("Failed to fetch dynamically imported module")))
  await act(async () => { harness.shell.querySelector<HTMLElement>("[data-action='customize']")!.click() })
  assert.equal(harness.shell.querySelector("[data-chunk-load-failed]")?.textContent, "Customize did not load.")
  assert.ok(harness.shell.querySelector("[data-action='reload-after-failed-chunk']"))
  await act(async () => { harness.shell.querySelector<HTMLElement>("[data-settings-section='appearance']")!.click() })
  await flush()
  assert.ok(harness.shell.querySelector("[data-action='customize']"), "Appearance itself is one press away")
})

test("C1041-1 & C1041-2: sidebar shows no machine name/label + names-only rows, Back reads 'Settings', Wi-Fi delegates to row 1040 slot", async t => {
  captureUiErrors(t)
  const phone = makeKernel("k-phone", "Personal phone", 1040, { hardwareModel: "OnePlus 6" })
  let wifiSlotKernel = ""
  const harness = makeHarness(t, {
    kernels: [phone],
    areasByKernel: { "k-phone": fullAreas },
    compact: true,
    renderWifi: ctx => {
      wifiSlotKernel = ctx.kernelName
      return <div data-row1040-wifi-mount>Wi-Fi page for {ctx.kernelName}</div>
    },
  })
  await harness.render()

  // Grouped sidebar with NO machine name/label above device sections, and Chariox heading below divider
  assert.ok(harness.shell.querySelector("[data-settings-group='device']") === null)
  assert.equal((harness.shell.querySelector("nav[aria-label='Settings sections']")?.textContent ?? "").includes("Personal phone"), false)
  assert.equal(harness.shell.querySelector("[data-settings-group='chariox']")!.textContent, "Chariox")

  // Names only in sidebar: no value captions (.nav-row-count) inside any section button
  const sectionButtons = [...harness.shell.querySelectorAll<HTMLElement>("[data-settings-section]")]
  assert.deepEqual(sectionButtons.map(el => el.dataset.settingsSection), [...phoneSettingsSections, ...shownSettingsSections])
  assert.equal(sectionButtons.some(el => el.querySelector(".nav-row-count") !== null), false, "sidebar rows carry names only, never inline values")
  assert.deepEqual(
    sectionButtons.map(el => el.textContent),
    ["Wi-Fi", "Mobile", "Bluetooth", "Sound", "Display", "Battery", "Location", "About", "Appearance", "Notifications", "Machines", "Lock screen", "Software Update", "Apps", "Accounts", "Voice", "Archived Rooms", "Addresses", "Extensions", "Skills", "Slices"],
  )

  // Wi-Fi links cleanly into row 1040 slot
  await act(async () => harness.shell.querySelector<HTMLButtonElement>("[data-settings-section='wifi']")!.click())
  await flush()
  assert.equal(wifiSlotKernel, "Personal phone")
  assert.ok(harness.shell.querySelector("[data-row1040-wifi-mount]"))

  // Back control reads "Settings" (not "Settings sections") and restores focus
  const backBtn = harness.shell.querySelector<HTMLButtonElement>("[data-phone-page-back]")!
  assert.equal(backBtn.textContent, "Settings")
  await act(async () => backBtn.click())
  await flush()
  assert.ok(document.activeElement === harness.shell.querySelector("[data-settings-section='wifi']"))

  // Power live feed push paints immediately
  await act(async () => harness.shell.querySelector<HTMLButtonElement>("[data-settings-section='power']")!.click())
  await flush()
  await act(async () => {
    harness.pushSnapshot("k-phone" as KernelId, "device_area", "power", {
      result: { op: "power", power: { ...samplePower, battery_percent: 87, state: "charging", warning: "none", on_external_power: true } },
    })
  })
  assert.match(harness.shell.querySelector("[data-device-panel='power']")!.textContent ?? "", /87%/)
  const savingSwitch = () => harness.shell.querySelector<HTMLInputElement>("[data-device-panel='power'] input[role='switch']")
  assert.ok(savingSwitch() === null, "a machine that does not know battery saving has no switch")
  const powered = (battery_saving: boolean) => act(async () => {
    harness.pushSnapshot("k-phone" as KernelId, "device_area", "power", { result: { op: "power", power: { ...samplePower, battery_saving } } })
  })
  await powered(false)
  assert.equal(savingSwitch()!.getAttribute("aria-label"), "Battery saving")
  assert.equal(savingSwitch()!.checked, false)
  await act(async () => savingSwitch()!.click())
  assert.deepEqual(harness.sent.at(-1), { kernelId: "k-phone", command: { op: "power", action: "set_battery_saving", enabled: true } })
  await powered(true)
  assert.equal(savingSwitch()!.checked, true)
  assert.deepEqual(harness.notices, [])
  harness.refusal.power = "Could not read or save device settings. Check the kernel's storage and try again. (code=device_settings_unavailable)"
  await act(async () => savingSwitch()!.click())
  await flush()
  assert.deepEqual(harness.notices, ["Couldn’t turn off battery saving: Could not read or save device settings. Check the machine's storage and try again."])
  assert.equal(savingSwitch()!.checked, true, "a refused change leaves the switch as the machine has it")

  // About shows Name + Model only (shared SettingsRow, no Kernel ID, Protocol, or Hardware services)
  await act(async () => harness.shell.querySelector<HTMLButtonElement>("[data-phone-page-back]")!.click())
  await act(async () => harness.shell.querySelector<HTMLButtonElement>("[data-settings-section='about']")!.click())
  await flush()
  assert.deepEqual(
    [...harness.shell.querySelectorAll<HTMLElement>("[data-device-panel='about'] [data-settings-row]")].map(el => el.dataset.settingsRow),
    ["Name", "Model"],
  )
})

// Security/credential hygiene note: Wi-Fi password sheet tests moved to row 1040 (c#1051) when
// Wi-Fi panel ownership was delegated out of row 1041 (commit 92821a855a); SIM PIN secret hygiene
// (no persistence in storage/DOM/errors, 4-8 digit gate, immediate input clearing) stays verified here.
test("C1041-2: Mobile SIM PIN sheet has no redundant Back, gates 4-8 digits, never persists PIN, and unavailable data explains why in one muted line", async t => {
  const errors = captureUiErrors(t)
  const phone = makeKernel("k-phone", "OnePlus 6", 1040)
  const simSecret = "4321"

  const harness = makeHarness(t, {
    kernels: [phone],
    areasByKernel: { "k-phone": fullAreas },
    compact: true,
    onDeviceCommand: async (_kernelId, command) => {
      if (command.op === "mobile" && command.action === "unlock_sim") {
        throw new Error("Wrong SIM PIN. 2 tries left. (code=sim_pin_wrong)")
      }
      return {}
    },
  })
  await harness.render()

  await act(async () => harness.shell.querySelector<HTMLButtonElement>("[data-settings-section='mobile']")!.click())
  await flush()
  // When SIM is locked, Mobile explains why data/roaming are unavailable in one muted line instead of greyed-out controls
  // and omits the redundant SIM row from the status list because the banner already reports it.
  assert.ok(harness.shell.querySelector("[data-mobile-data-unavailable]"), "explains why mobile data is unavailable")
  assert.ok(harness.shell.querySelector("#device-mobile-data") === null)
  const mobileRows = [...harness.shell.querySelectorAll<HTMLElement>("[data-device-panel='mobile'] [data-settings-row]")].map(el => el.dataset.settingsRow)
  assert.deepEqual(mobileRows, ["SIM PIN required", "Carrier", "Network", "Signal"], "shared SettingsRow without redundant SIM row while banner is shown")
  const unlockBtn = harness.shell.querySelector<HTMLButtonElement>("[data-action='mobile-unlock-sim']")!
  assert.ok(unlockBtn.classList.contains("button-inverted"), "Unlock SIM uses shared primary button (.button-inverted) matching Update all and Join")

  await act(async () => unlockBtn.click())
  await flush()
  const sheet = harness.shell.querySelector<HTMLFormElement>("[data-sim-pin-sheet]")!
  const overlayDialog = sheet.closest("[role='dialog']")!
  assert.ok(overlayDialog.querySelector(".phone-sheet-back") === null, "no redundant Back button when Cancel exists")

  const pinInput = harness.shell.querySelector<HTMLInputElement>("[data-sim-pin-input]")!
  const submitPin = harness.shell.querySelector<HTMLButtonElement>("[data-action='sim-submit-pin']")!
  assert.equal(submitPin.disabled, true)

  await act(async () => {
    pinInput.value = "123"
    pinInput.dispatchEvent(new window.Event("input", { bubbles: true }))
  })
  assert.equal(submitPin.disabled, true)
  // pinPattern (sim-unlock-sheet.tsx:13) bounds a SIM PIN at 8 digits too; c#1052 had dropped this case.
  await act(async () => {
    pinInput.value = "123456789"
    pinInput.dispatchEvent(new window.Event("input", { bubbles: true }))
  })
  assert.equal(submitPin.disabled, true, "9-digit PIN disabled")

  await act(async () => {
    pinInput.value = simSecret
    pinInput.dispatchEvent(new window.Event("input", { bubbles: true }))
  })
  assert.equal(submitPin.disabled, false)
  await act(async () => {
    sheet.dispatchEvent(new window.Event("submit", { bubbles: true, cancelable: true }))
  })
  await flush()
  assert.ok(harness.shell.querySelector("[data-sim-pin-sheet]"), "SIM PIN sheet stays open on sim_pin_wrong")
  assert.equal(pinInput.value, "", "SIM PIN cleared immediately on submit")
  assert.match(harness.shell.querySelector("[data-sim-pin-error]")!.textContent ?? "", /Wrong SIM PIN/)
  assert.equal(harness.shell.innerHTML.includes(simSecret), false)
  assert.equal(errors.text().includes(simSecret), false)
})

test("row 1105: MobilePanel lets the owner enter a SIM PUK and new PIN with tries left and keeps secrets out of DOM/logs", async t => {
  const errors = captureUiErrors(t)
  const phone = makeKernel("k-phone", "OnePlus 6", 1041)
  const pukSecret = "87654321"
  const newPinSecret = "2468"
  let mobileState: MobileState = {
    sim: { state: "puk_required", retries_left: 10 },
    registration: "none",
    signal_percent: 0,
    data_enabled: false,
    data_connected: false,
    data_roaming_allowed: false,
  }
  const harness = makeHarness(t, {
    kernels: [phone],
    areasByKernel: { "k-phone": fullAreas },
    compact: true,
    onDeviceCommand: async (_kernelId, command) => {
      if (command.op === "mobile" && command.action === "status") {
        return { Device: { result: { op: "mobile", mobile: mobileState } } }
      }
      if (command.op === "mobile" && command.action === "unlock_sim_puk") {
        if (command.puk !== pukSecret) {
          mobileState = { ...mobileState, sim: { state: "puk_required", retries_left: 9 } }
          throw new Error("That SIM PUK is wrong. 9 tries are left before the SIM is permanently blocked. (code=sim_puk_wrong)")
        }
        mobileState = {
          sim: { state: "ready" },
          operator: "o2 - de",
          registration: "home",
          access_technology: "4g",
          signal_percent: 75,
          data_enabled: false,
          data_connected: false,
          data_roaming_allowed: false,
        }
        return { Device: { result: { op: "mobile", mobile: mobileState } } }
      }
      return {}
    },
  })
  await harness.render()

  await act(async () => harness.shell.querySelector<HTMLButtonElement>("[data-settings-section='mobile']")!.click())
  await flush()
  await act(async () => harness.pushSnapshot(phone.id, "device_area", "modem", { result: { op: "mobile", mobile: mobileState } }))
  await flush()
  const unlockPukBtn = harness.shell.querySelector<HTMLButtonElement>("[data-action='mobile-unlock-puk']")!
  assert.ok(unlockPukBtn, "Unlock with PUK button shown for puk_required")
  await act(async () => unlockPukBtn.click())
  await flush()

  const sheet = harness.shell.querySelector<HTMLFormElement>("[data-sim-pin-sheet][data-sim-unlock-mode='puk']")!
  const pukInput = sheet.querySelector<HTMLInputElement>("[data-sim-puk-input]")!
  const newPinInput = sheet.querySelector<HTMLInputElement>("[data-sim-new-pin-input]")!
  const confirmPinInput = sheet.querySelector<HTMLInputElement>("[data-sim-confirm-pin-input]")!

  // Wrong PUK stays open and updates tries left to 9.
  await act(async () => {
    pukInput.value = "11111111"; pukInput.dispatchEvent(new window.Event("input", { bubbles: true }))
    newPinInput.value = newPinSecret; newPinInput.dispatchEvent(new window.Event("input", { bubbles: true }))
    confirmPinInput.value = newPinSecret; confirmPinInput.dispatchEvent(new window.Event("input", { bubbles: true }))
  })
  await act(async () => { sheet.dispatchEvent(new window.Event("submit", { bubbles: true, cancelable: true })) })
  await flush()
  assert.match(harness.shell.querySelector("[data-sim-pin-error]")!.textContent ?? "", /9 tries are left/)
  assert.match(harness.shell.querySelector("[data-sim-tries-left='9']")!.textContent ?? "", /9 tries left/)

  // Correct PUK + new PIN unlocks SIM to Ready and shows Mobile data switch.
  await act(async () => {
    pukInput.value = pukSecret; pukInput.dispatchEvent(new window.Event("input", { bubbles: true }))
    newPinInput.value = newPinSecret; newPinInput.dispatchEvent(new window.Event("input", { bubbles: true }))
    confirmPinInput.value = newPinSecret; confirmPinInput.dispatchEvent(new window.Event("input", { bubbles: true }))
  })
  await act(async () => { sheet.dispatchEvent(new window.Event("submit", { bubbles: true, cancelable: true })) })
  await flush()
  assert.ok(!harness.shell.querySelector("[data-sim-pin-sheet]"))
  assert.ok(harness.shell.querySelector("#device-mobile-data"), "Mobile data switch appears once unlocked")
  assert.equal(harness.shell.innerHTML.includes(pukSecret), false)
  assert.equal(harness.shell.innerHTML.includes(newPinSecret), false)
  assert.equal(errors.text().includes(pukSecret), false)
  assert.equal(errors.text().includes(newPinSecret), false)
})

test("C1041-2: Sound uses inline slider, 'Mute' switch, and muted single-device reason; Bluetooth discovers on open and stops on leave", async t => {
  captureUiErrors(t)
  const phone = makeKernel("k-phone", "OnePlus 6", 1040)
  const harness = makeHarness(t, {
    kernels: [phone],
    areasByKernel: { "k-phone": fullAreas },
  })
  await harness.render()

  // Bluetooth auto-discovery lifecycle
  await act(async () => harness.shell.querySelector<HTMLButtonElement>("[data-settings-section='bluetooth']")!.click())
  await flush()
  assert.ok(harness.sent.some(entry => entry.command.op === "bluetooth" && entry.command.action === "set_discovering" && entry.command.on === true))

  // Sound: inline sliders, "Mute" switches, single-device muted line for Input
  await act(async () => harness.shell.querySelector<HTMLButtonElement>("[data-settings-section='sound']")!.click())
  await flush()
  assert.ok(harness.sent.some(entry => entry.command.op === "bluetooth" && entry.command.action === "set_discovering" && entry.command.on === false))

  const outputSlider = harness.shell.querySelector<HTMLInputElement>("#device-sound-output-volume")!
  assert.equal(outputSlider.type, "range")
  assert.equal(outputSlider.value, "42")

  const outputMute = harness.shell.querySelector<HTMLInputElement>("#device-sound-output-mute")!
  assert.equal(outputMute.getAttribute("role"), "switch")
  assert.equal(outputMute.checked, false)
  await act(async () => outputMute.click())
  await flush()
  assert.ok(harness.sent.some(entry => entry.command.op === "sound" && entry.command.action === "set_muted" && entry.command.target === "output" && entry.command.muted === true))

  assert.ok(harness.shell.querySelector("[data-sound-single-device='input']"), "single input device states why plainly instead of greying out a dropdown")
  assert.match(harness.shell.querySelector("[data-sound-single-device='input']")!.textContent ?? "", /Only one input device is available/)

  // Display: inline brightness slider
  await act(async () => harness.shell.querySelector<HTMLButtonElement>("[data-settings-section='display']")!.click())
  await flush()
  const brightnessSlider = harness.shell.querySelector<HTMLInputElement>("#device-display-brightness")!
  assert.equal(brightnessSlider.type, "range")
  assert.equal(brightnessSlider.value, "62")
})

test("C1041-1: reconnecting a machine preserves its remembered device sections instead of collapsing to About", async t => {
  captureUiErrors(t)
  const phoneConnected = makeKernel("k-phone", "Personal phone", 1040, { hardwareModel: "OnePlus 6" })
  const phoneReconnecting: OutlineKernel = {
    ...phoneConnected,
    connectivity: { state: "reconnecting", since: Date.now() },
  } as unknown as OutlineKernel
  const oldKernel = makeKernel("k-old", "Legacy box", 1039)

  let activeKernels: readonly OutlineKernel[] = [phoneConnected, oldKernel]
  let selectedId: KernelId = phoneConnected.id
  const harness = makeHarness(t, {
    kernels: activeKernels,
    selectedKernelId: selectedId,
    areasByKernel: { "k-phone": fullAreas },
  })
  const sectionIds = () => [...harness.shell.querySelectorAll<HTMLElement>("[data-settings-section]")].map(el => el.dataset.settingsSection)
  await harness.render()
  assert.deepEqual(sectionIds(), [...phoneSettingsSections, ...shownSettingsSections])

  // Drop connection to reconnecting -> remembered areas remain intact (no collapse to About-only).
  activeKernels = [phoneReconnecting, oldKernel]
  await harness.render(selectedId, activeKernels)
  assert.deepEqual(
    sectionIds(),
    [...phoneSettingsSections, ...shownSettingsSections],
    "remembered areas must stay visible while the machine reconnects",
  )

  // Selecting a connected < 1040 kernel still shows About only.
  selectedId = oldKernel.id
  await harness.render(selectedId, activeKernels)
  assert.deepEqual(
    sectionIds(),
    ["about", ...sectionsBeforeLock],
    "connected kernel below protocol 1040 shows About only",
  )
})

test("C1041-2: Apply to all machines counts missed machines, logs the detail and lets the person retry", async t => {
  const errors = captureUiErrors(t)
  const phone = makeKernel("k-phone", "Personal phone", 1040, { hardwareModel: "OnePlus 6" })
  const laptop = makeKernel("k-laptop", "Work laptop", 1040, { hardwareModel: "ThinkPad X1" })
  const tablet = makeKernel("k-tablet", "Tablet", 1040)
  const server = makeKernel("k-b3", "b3", 1040)

  const failing = new Set([laptop.id, tablet.id])
  const harness = makeHarness(t, {
    kernels: [phone, laptop, tablet, server],
    selectedKernelId: phone.id,
    areasByKernel: {
      "k-phone": fullAreas,
      "k-laptop": laptopAreas,
      "k-tablet": fullAreas,
      "k-b3": absentAreas,
    },
    onDeviceCommand: async (kernelId, command) => {
      if (command.op === "areas") {
        const map: Record<string, readonly DeviceAreaStatus[]> = {
          "k-phone": fullAreas,
          "k-laptop": laptopAreas,
          "k-tablet": fullAreas,
          "k-b3": absentAreas,
        }
        return { Device: { result: { op: "areas", areas: map[kernelId] ?? [] } } }
      }
      if (failing.has(kernelId) && command.op === "sound" && command.action === "set_muted") {
        throw new Error("Audio service busy")
      }
      if (command.op === "sound" && command.action === "set_muted") {
        return {
          Device: {
            result: {
              op: "sound",
              sound: {
                ...sampleSound,
                outputs: sampleSound.outputs.map(o => o.default ? { ...o, muted: command.muted } : o),
              },
            },
          },
        }
      }
      return {}
    },
  })
  await harness.render()

  await act(async () => harness.shell.querySelector<HTMLButtonElement>("[data-settings-section='sound']")!.click())
  await flush()

  const outputMute = harness.shell.querySelector<HTMLInputElement>("#device-sound-output-mute")!
  await act(async () => outputMute.click())
  await flush()

  const muteApply = harness.shell.querySelector<HTMLButtonElement>("[data-sound-mute-row='output'] [data-action='apply-to-all-machines']")!
  assert.ok(muteApply, "Mute row shows Apply mute to all machines after change")
  await act(async () => muteApply.click())
  await flush()

  // b3 lacks sound so it is never sent set_muted; laptop supports sound so its mutation failure MUST surface.
  assert.equal(harness.sent.some(entry => entry.kernelId === server.id && entry.command.op === "sound"), false, "unsupported server is skipped silently")
  assert.equal(harness.sent.some(entry => entry.kernelId === laptop.id && entry.command.op === "sound" && entry.command.action === "set_muted"), true, "supported laptop receives mutation")
  assert.match(errors.text(), /Work laptop: Audio service busy/, "the log names the machine and its refusal")
  assert.doesNotMatch(errors.text(), /\bb3\b/, "unsupported target produces no error")
  const slot = () => harness.shell.querySelector("[data-sound-mute-row='output'] [data-apply-to-all-slot]")
  assert.equal(slot()?.querySelector("[role=status]")?.textContent, "Not applied to 2 machines")
  assert.equal(muteApply.textContent, "Try again")
  assert.doesNotMatch(harness.shell.textContent ?? "", /Audio service busy|Work laptop:|Tablet:/)

  failing.delete(tablet.id)
  await act(async () => muteApply.click())
  await flush()
  assert.equal(slot()?.querySelector("[role=status]")?.textContent, "Not applied to 1 machine")
  failing.clear()
  await act(async () => muteApply.click())
  await flush()
  assert.equal(harness.sent.filter(entry => entry.kernelId === tablet.id && entry.command.op === "sound" && entry.command.action === "set_muted").length, 2, "a successful machine is not retried")
  assert.ok(!slot(), "a successful retry clears the state and the one-time apply action")
  assert.equal(harness.sent.filter(entry => entry.kernelId === laptop.id && entry.command.op === "sound" && entry.command.action === "set_muted").length, 3)
})

test("C1041-3: temporary kernel reconnect keeps remembered device sections and active device panel visible", async t => {
  captureUiErrors(t)
  const phoneConnected = makeKernel("k-phone", "OnePlus 6", 1040)
  const phoneReconnecting: OutlineKernel = {
    ...phoneConnected,
    connectivity: { state: "reconnecting", reason: "network switch" },
  }
  const harness = makeHarness(t, {
    kernels: [phoneConnected],
    areasByKernel: { "k-phone": fullAreas },
  })
  await harness.render()
  await flush()

  await act(async () => harness.shell.querySelector<HTMLButtonElement>("[data-settings-section='sound']")!.click())
  await flush()
  assert.ok(harness.shell.querySelector("[data-device-panel='sound']"), "Sound panel open before reconnect")

  // Drop connectivity to reconnecting: remembered device sections and Sound panel must stay mounted.
  await harness.render(undefined, [phoneReconnecting])
  await flush()
  const sectionsWhileReconnecting = [...harness.shell.querySelectorAll<HTMLElement>("[data-settings-section]")].map(el => el.dataset.settingsSection)
  assert.ok(sectionsWhileReconnecting.includes("sound"), "Sound section stays visible while reconnecting")
  assert.ok(sectionsWhileReconnecting.includes("mobile"), "Mobile section stays visible while reconnecting")
  assert.ok(harness.shell.querySelector("[data-device-panel='sound']"), "Sound panel stays mounted instead of kicking to About")

  // Reconnect back: still on Sound with controls intact.
  await harness.render(undefined, [phoneConnected])
  await flush()
  assert.ok(harness.shell.querySelector("[data-device-panel='sound']"), "Sound panel stays mounted after reconnect")
  assert.ok(harness.shell.querySelector("#device-sound-output-volume"), "Sound volume slider stays usable after reconnect")
})

// Alex's rule (row 1026): the word "kernel" never appears in the UI. Every Settings section of a machine with every device area, text and
// aria-label/title/placeholder/tooltip alike, desktop and phone; About keeps the machine's own name and model.
for (const compact of [false, true]) test(`the word kernel appears in no Settings section or device page, ${compact ? "phone" : "desktop"}`, async t => {
  captureUiErrors(t)
  const laptop = makeKernel("k-lap", "Studio laptop", 1040, { machineName: "Alexs-MacBook-Pro", hardwareModel: "MacBook Pro" })
  const harness = makeHarness(t, {
    kernels: [laptop],
    areasByKernel: { "k-lap": fullAreas },
    compact,
    renderWifi: ctx => <div data-row1040-wifi-mount>Wi-Fi page for {ctx.kernelName}</div>,
  })
  await harness.render()
  const wording = (root: Element) => [root, ...root.querySelectorAll("*")].filter(node => node.tagName !== "STYLE").flatMap(node => [
    ...["aria-label", "title", "placeholder", "data-tooltip", "alt"].flatMap(name => node.getAttribute(name) ?? []),
    ...[...node.childNodes].flatMap(child => child.nodeType === 3 ? child.textContent ?? [] : []),
  ]).filter(text => /kernel/i.test(text))
  const ids = [...harness.shell.querySelectorAll<HTMLElement>("[data-settings-section]")].map(el => el.dataset.settingsSection!)
  assert.ok(ids.includes("about") && ids.includes("wifi") && ids.includes("mobile") && ids.includes("sound"), `the device sections are listed (${ids.join(", ")})`)
  assert.deepEqual(wording(harness.shell), [], "the Settings sidebar")
  // The Chariox sections that need a provider registry (Accounts, Voice, Extensions, Skills) are read in machine-word.test.tsx, with the real shell.
  for (const id of ids.filter(id => ["wifi", "mobile", "bluetooth", "sound", "display", "power", "about", "appearance", "machines", "updates"].includes(id))) {
    await act(async () => harness.shell.querySelector<HTMLButtonElement>(`[data-settings-section='${id}']`)!.click())
    await flush()
    assert.deepEqual(wording(harness.shell), [], `Settings > ${id}`)
  }
})

// Cloud UI rule 6: a connection that is only reconnecting changes nothing on screen. The device sections come from what the machine reported,
// remembered across the reconnect and across a reload; an open page keeps its controls.
const reconnecting = (kernel: OutlineKernel): OutlineKernel => ({ ...kernel, connectivity: { state: "reconnecting", reason: "The machine is not answering." } as OutlineKernel["connectivity"] })

test("an open device page stays mounted, with its controls, while its machine is reconnecting, and again when it is back", async t => {
  captureUiErrors(t)
  const phone = makeKernel("k-phone", "Personal phone", 1040, { hardwareModel: "OnePlus 6" })
  const kernels = [phone]
  const harness = makeHarness(t, { kernels, areasByKernel: { "k-phone": fullAreas } })
  await harness.render(phone.id)
  const sectionIds = () => [...harness.shell.querySelectorAll<HTMLElement>("[data-settings-section]")].map(el => el.dataset.settingsSection)
  await act(async () => harness.shell.querySelector<HTMLButtonElement>("[data-settings-section='display']")!.click())
  await flush()
  const slider = harness.shell.querySelector<HTMLInputElement>("#device-display-brightness")!
  assert.ok(slider, "the Display page is open")
  const sections = sectionIds()
  kernels[0] = reconnecting(phone)
  await harness.render()
  assert.deepEqual(sectionIds(), sections, "the remembered sections stay while reconnecting")
  assert.ok(harness.shell.querySelector("#device-display-brightness") === slider, "the open Display page and its slider are the same nodes, not remounted as About")
  assert.ok(harness.shell.querySelector("[data-device-panel='about']") === null, "the page did not fall back to About")
  kernels[0] = phone
  await harness.render()
  assert.deepEqual(sectionIds(), sections)
  assert.ok(harness.shell.querySelector("#device-display-brightness") === slider, "and it is still the same page when the machine is back")
})

test("a reload while the machine is still connecting shows its remembered device sections", async t => {
  captureUiErrors(t)
  const phone = makeKernel("k-phone", "Personal phone", 1040, { hardwareModel: "OnePlus 6" })
  const harness = makeHarness(t, { kernels: [reconnecting(phone)], areasByKernel: {}, rememberedAreas: { "k-phone": fullAreas } })
  await harness.render("k-phone" as KernelId)
  const ids = [...harness.shell.querySelectorAll<HTMLElement>("[data-settings-section]")].map(el => el.dataset.settingsSection)
  assert.deepEqual(ids, [...phoneSettingsSections, ...sectionsBeforeLock], "the sections come from what an earlier page remembered, before the machine answers")
})

test("a machine that reports a protocol below the device feed has no device sections, remembered or not", async t => {
  captureUiErrors(t)
  const old = makeKernel("k-old", "Old phone", 1030)
  const harness = makeHarness(t, { kernels: [old], areasByKernel: {}, rememberedAreas: { "k-old": fullAreas } })
  await harness.render("k-old" as KernelId)
  const ids = [...harness.shell.querySelectorAll<HTMLElement>("[data-settings-section]")].map(el => el.dataset.settingsSection)
  assert.deepEqual(ids, ["about", ...sectionsBeforeLock])
})

test("Mobile explains an unavailable first read and recovers on retry without waiting for a feed", async t => {
  captureUiErrors(t)
  const phone = makeKernel("k-phone", "OnePlus 6", 1040)
  let attempts = 0
  const harness = makeHarness(t, {
    kernels: [phone], areasByKernel: { "k-phone": fullAreas }, compact: true, noInitialModemData: true,
    onDeviceCommand: async (_, command) => {
      if (command.op !== "mobile" || command.action !== "status") return {}
      if (++attempts === 1) throw new Error("NetworkManager does not answer. (code=mobile_unavailable)")
      return { Device: { result: { op: "mobile", mobile: sampleMobileLocked } } }
    },
  })
  await harness.render()
  await act(async () => harness.shell.querySelector<HTMLButtonElement>("[data-settings-section='mobile']")!.click())
  await flush()
  const panel = harness.shell.querySelector("[data-device-panel='mobile']")!
  assert.match(panel.textContent ?? "", /Mobile service isn't available on this machine\./)
  assert.doesNotMatch(panel.textContent ?? "", /Loading|NetworkManager/)
  await act(async () => panel.querySelector<HTMLButtonElement>("[data-action='mobile-refresh']")!.click())
  await flush()
  assert.equal(attempts, 2)
  assert.ok(panel.querySelector("[data-sim-status='pin_required']"))
  assert.ok(!panel.querySelector("[data-action='mobile-refresh']"))
})

test("row 2582: Mobile with code=mobile_absent shows absent-modem state without Try again and logs no console error", async t => {
  const logged: unknown[][] = []
  const origError = console.error
  console.error = (...args: unknown[]) => { logged.push(args) }
  t.after(() => { console.error = origError })

  const desktop = makeKernel("k-desktop", "Linux desktop", 1040)
  const harness = makeHarness(t, {
    kernels: [desktop], areasByKernel: { "k-desktop": fullAreas }, compact: false, noInitialModemData: true,
    onDeviceCommand: async (_, command) => {
      if (command.op !== "mobile" || command.action !== "status") return {}
      const err = Object.assign(new Error("This machine has no mobile modem."), { code: "mobile_absent", retryable: false })
      throw err
    },
  })
  await harness.render()
  await act(async () => harness.shell.querySelector<HTMLButtonElement>("[data-settings-section='mobile']")!.click())
  await flush()

  const panel = harness.shell.querySelector("[data-device-panel='mobile']")!
  assert.ok(panel, "Mobile panel is rendered")
  assert.match(panel.textContent ?? "", /This machine has no mobile modem\./)
  assert.ok(panel.querySelector("[data-action='mobile-refresh']") === null, "non-retryable mobile_absent must not offer a dead Try again button")
  assert.ok(panel.querySelector("[data-mobile-absent='true']"), "absent-modem state is marked explicitly")
  assert.deepEqual(logged, [], "non-retryable mobile_absent must not log a console error")

  // If a cellular modem is attached later, a live feed update replaces the absent notice.
  await act(async () => {
    harness.pushSnapshot(desktop.id, "device_area", "modem", { result: { op: "mobile", mobile: sampleMobileLocked } })
  })
  await flush()
  assert.ok(panel.querySelector("[data-sim-status='pin_required']"))
  assert.ok(panel.querySelector("[data-mobile-absent='true']") === null)
})

test("Mobile keeps a newer modem feed value when the initial read completes late", async t => {
  const phone = makeKernel("k-phone", "OnePlus 6", 1040)
  let resolve!: (value: Record<string, unknown>) => void
  const pending = new Promise<Record<string, unknown>>(done => { resolve = done })
  const harness = makeHarness(t, {
    kernels: [phone], areasByKernel: { "k-phone": fullAreas }, compact: true, noInitialModemData: true,
    onDeviceCommand: async (_, command) => command.op === "mobile" ? pending : {},
  })
  await harness.render()
  await act(async () => harness.shell.querySelector<HTMLButtonElement>("[data-settings-section='mobile']")!.click())
  await flush()
  assert.doesNotMatch(harness.shell.textContent ?? "", /Checking mobile service/, "Mobile stays quiet on first open instead of flashing loading text")
  await act(async () => { await new Promise(done => setTimeout(done, loaderDelayMs + 40)) })
  await flush()
  assert.match(harness.shell.textContent ?? "", /Checking mobile service/, "Mobile shows waiting line only after the loader delay")
  await act(async () => {
    harness.pushSnapshot(phone.id, "device_area", "modem", { result: { op: "mobile", mobile: sampleMobileLocked } })
    resolve({ Device: { result: { op: "mobile", mobile: { ...sampleMobileLocked, sim: { state: "ready" } } } } })
  })
  await flush()
  assert.doesNotMatch(harness.shell.textContent ?? "", /Checking mobile service/, "waiting line clears once state arrives")
  assert.ok(harness.shell.querySelector("[data-sim-status='pin_required']"))
})

test("My number follows the active SIM in Mobile settings", async t => {
  const phone = makeKernel("k-phone", "Test phone", 1041)
  const other = makeKernel("k-other", "Other phone", 1041)
  const harness = makeHarness(t, {
    kernels: [phone, other],
    selectedKernelId: phone.id,
    areasByKernel: { "k-phone": fullAreas, "k-other": fullAreas },
  })
  await harness.render()
  await act(async () => harness.shell.querySelector<HTMLButtonElement>("[data-settings-section='mobile']")!.click())
  await flush()
  const row = () => harness.shell.querySelector("[data-settings-row='My number']")
  const publish = async (mobile: unknown) => {
    await act(async () => harness.pushSnapshot(phone.id, "device_area", "modem", { result: { op: "mobile", mobile } }))
    await flush()
  }
  assert.ok(!row())
  const ready = { ...sampleMobileLocked, sim: { state: "ready" } }
  const reported = { ...ready, own_number: "+1 202 555 0123" }
  await publish(reported)
  assert.equal(row()?.querySelector("[data-settings-row-value]")?.textContent, reported.own_number)
  await publish(ready)
  assert.ok(row()?.textContent?.includes("Your carrier hasn’t provided a number for this SIM."))
  assert.equal(harness.shell.textContent?.includes(reported.own_number), false)
  await publish({ ...reported, sim: { state: "missing" } })
  assert.ok(!row())
  await publish(reported)
  assert.ok(row()?.textContent?.includes(reported.own_number))
  await harness.render(other.id)
  assert.ok(harness.shell.querySelector("[data-sim-status='pin_required']"))
  assert.equal(harness.shell.textContent?.includes(reported.own_number), false)
  await harness.render(phone.id)
  assert.ok(row()?.textContent?.includes(reported.own_number))
})

test("Sound panel renders Ringer and alerts controls when state.ringer is present and hides them when absent", async t => {
  const errors = captureUiErrors(t)
  const phone = makeKernel("k-phone", "OnePlus 6", 1042)
  const laptop = makeKernel("k-laptop", "Work laptop", 1042)
  let ringer = { volume_percent: 35, muted: false }
  const harness = makeHarness(t, {
    kernels: [phone, laptop],
    selectedKernelId: phone.id,
    areasByKernel: { "k-phone": fullAreas, "k-laptop": laptopAreas },
    onDeviceCommand: async (_kernelId, command) => {
      if (command.op === "sound") {
        if (command.action === "set_volume" && command.target === "ringer") ringer = { ...ringer, volume_percent: command.percent }
        if (command.action === "set_muted" && command.target === "ringer") ringer = { ...ringer, muted: command.muted }
        return { Device: { result: { op: "sound", sound: { ...sampleSound, ringer } } } }
      }
      return {}
    },
  })
  await harness.render()
  await act(async () => harness.shell.querySelector<HTMLButtonElement>("[data-settings-section='sound']")!.click())
  await flush()

  // Initial sampleSound omits ringer (older kernel): Ringer group is absent and zero errors occur.
  assert.ok(harness.shell.querySelector("[data-sound-group='ringer']") === null)
  assert.deepEqual(errors.scopes(), [])

  // Live snapshot with ringer renders "Ringer and alerts" independently of Output/Input.
  await act(async () => {
    harness.pushSnapshot(phone.id, "device_area", "sound", {
      result: { op: "sound", sound: { ...sampleSound, ringer } },
    })
  })
  await flush()

  const ringerGroup = harness.shell.querySelector("[data-sound-group='ringer']")
  assert.ok(ringerGroup, "Ringer group renders when state.ringer is present")
  assert.match(harness.shell.querySelector("[data-device-panel='sound']")!.textContent ?? "", /Ringer and alerts/)
  const ringerSlider = harness.shell.querySelector<HTMLInputElement>("#device-sound-ringer-volume")!
  const ringerMute = harness.shell.querySelector<HTMLInputElement>("#device-sound-ringer-mute")!
  assert.equal(ringerSlider.value, "35")
  assert.equal(ringerMute.checked, false)

  // Changing ringer volume targets "ringer" only and offers per-setting Apply to all machines.
  harness.sent.length = 0
  await act(async () => {
    const setter = Object.getOwnPropertyDescriptor(window.HTMLInputElement.prototype, "value")!.set!
    setter.call(ringerSlider, "50")
    ringerSlider.dispatchEvent(new window.Event("input", { bubbles: true }))
    ringerSlider.dispatchEvent(new window.Event("change", { bubbles: true }))
  })
  await flush()
  assert.deepEqual(
    harness.sent.map(entry => ({ kernelId: entry.kernelId, command: entry.command })),
    [{ kernelId: phone.id, command: { op: "sound", action: "set_volume", target: "ringer", percent: 50 } }],
  )
  const volApply = harness.shell.querySelector<HTMLButtonElement>("[data-sound-group='ringer'] [data-action='apply-to-all-machines']")!
  assert.ok(volApply)
  assert.equal(volApply.textContent, "Apply ringer volume to all machines")

  // Toggling ringer mute targets "ringer" only and offers per-setting Apply to all machines.
  harness.sent.length = 0
  await act(async () => ringerMute.click())
  await flush()
  assert.deepEqual(
    harness.sent.map(entry => ({ kernelId: entry.kernelId, command: entry.command })),
    [{ kernelId: phone.id, command: { op: "sound", action: "set_muted", target: "ringer", muted: true } }],
  )
  const muteApply = harness.shell.querySelector<HTMLButtonElement>("[data-sound-mute-row='ringer'] [data-action='apply-to-all-machines']")!
  assert.ok(muteApply)
  assert.equal(muteApply.textContent, "Apply ringer mute to all machines")
  assert.deepEqual(errors.scopes(), [])
})

test("row 1399: Power panel explains why a plugged-in device is not charging for every reason the kernel names and guesses none", async t => {
  const errors = captureUiErrors(t)
  const phone = makeKernel("k-phone", "Miguel's phone", 1040, { hardwareModel: "OnePlus 6" })
  const harness = makeHarness(t, { kernels: [phone], areasByKernel: { "k-phone": fullAreas } })
  await harness.render(phone.id)
  await act(async () => harness.shell.querySelector<HTMLButtonElement>("[data-settings-section='power']")!.click())
  await flush()

  const pushPower = async (power: Record<string, unknown>) => {
    await act(async () => {
      harness.pushSnapshot(phone.id, "device_area", "power", { result: { op: "power", power } })
    })
    await flush()
  }
  const reasonRow = () => harness.shell.querySelector<HTMLElement>("[data-device-panel='power'] [data-power-not-charging-reason]")

  // 1. Kernel-reported reasons
  for (const [reason, pattern] of [
    ["thermal", /too warm or too cold/i],
    ["charge_limit", /charge limit/i],
    ["paused", /Charging is paused/i],
    ["weak_charger", /USB source does not supply enough power/i],
    ["full", /holding charge on external power/i],
  ] as const) {
    await pushPower({ battery_percent: 86, state: "not_charging", on_external_power: true, warning: "none", not_charging_reason: reason })
    const row = reasonRow()
    assert.ok(row, `reason note shown for ${reason}`)
    assert.equal(row.getAttribute("data-power-not-charging-reason"), reason)
    assert.ok(row.classList.contains("device-settings-note"), "the note lines up with the rows around it")
    assert.ok(!row.closest(".settings-kernel"), "explanation renders in a full-width wrapping note outside single-line SettingsRow ellipsis")
    assert.match(row.textContent ?? "", pattern)
  }

  // 2. No cause named: the page says only that charging may be paused, and never guesses one from the numbers
  for (const battery_percent of [86, 99]) {
    await pushPower({ battery_percent, state: "not_charging", on_external_power: true, warning: "none" })
    assert.equal(reasonRow()?.getAttribute("data-power-not-charging-reason"), "unknown")
    assert.match(reasonRow()?.textContent ?? "", /heat, a charge limit, or a weak USB source/i)
  }

  await pushPower({ battery_percent: 86, state: "discharging", on_external_power: true, warning: "none" })
  assert.ok(!reasonRow(), "no invented cause while the battery drains and none is named")

  // 3. Normal charging and unplugged discharging hide the reason note
  await pushPower({ battery_percent: 86, state: "charging", on_external_power: true, warning: "none" })
  assert.ok(!reasonRow(), "no not-charging reason while actively charging")

  await pushPower({ battery_percent: 86, state: "discharging", on_external_power: false, warning: "none" })
  assert.ok(!reasonRow(), "no not-charging reason while unplugged on battery")
  assert.deepEqual(errors.scopes(), [])
})

test("row 2583: Settings > Location wraps toggle descriptions instead of truncating them with ellipsis", async t => {
  const errors = captureUiErrors(t)
  const desktop = makeKernel("k-desktop", "ns3042610", 1103)
  const harness = makeHarness(t, { kernels: [desktop], areasByKernel: { "k-desktop": fullAreas } })
  const style = document.createElement("style")
  style.textContent = terminalOsStyles
  document.head.append(style)
  t.after(() => style.remove())

  await harness.render(desktop.id)
  await act(async () => harness.shell.querySelector<HTMLButtonElement>("[data-settings-section='location']")!.click())
  await flush()
  await act(async () => {
    harness.pushSnapshot(desktop.id, "device_area", "location", {
      result: { op: "location", location: { enabled: false, allow_agents: false, in_use: false, tracking: false, actor: null, interval_s: null, issue: null } },
    })
  })
  await flush()

  const panel = harness.shell.querySelector<HTMLElement>("[data-device-panel='location']")
  assert.ok(panel, "Location panel rendered")
  const rows = [...panel.querySelectorAll<HTMLLabelElement>("label.status-row.settings-kernel")]
  assert.equal(rows.length, 2, "Location panel renders both toggle rows")
  const descriptions = rows.map(row => row.querySelector<HTMLElement>(".kernel-choice-name > small"))
  assert.match(descriptions[0]?.textContent ?? "", /Turning this off stops tracking and clears the last run\./)
  assert.match(descriptions[1]?.textContent ?? "", /When Location is on, all agents and Assistants can get a fix, start or stop tracking and read the last run\. They may share results with their providers\./)

  for (const [index, row] of rows.entries()) {
    assert.equal(row.classList.contains("settings-row-wraps"), true, `Location toggle row ${index} must opt into settings-row-wraps`)
    const small = descriptions[index]!
    const computed = window.getComputedStyle(small)
    assert.equal(computed.whiteSpace, "normal", `Location description ${index} must wrap (white-space: normal)`)
    assert.equal(computed.overflow, "visible", `Location description ${index} must not clip (overflow: visible)`)
  }
  assert.deepEqual(errors.scopes(), [])
})

test("Settings > About shows ChunkLoadFailed when deviceSettingsChunk fails and does not restart fetches when the same machine object changes", async t => {
  captureUiErrors(t)
  const phone = makeKernel("phone-fail" as KernelId, "Phone", 1052)
  const harness = makeHarness(t, { kernels: [phone], areasByKernel: {} })
  let loadCalls = 0
  t.mock.method(deviceSettingsChunk, "state", () => "failed")
  t.mock.method(deviceSettingsChunk, "load", () => {
    loadCalls += 1
    return Promise.reject(new Error("Failed to fetch dynamically imported module"))
  })

  await harness.render(phone.id)
  assert.equal(loadCalls, 0, "failed background preload is not retried while only the list is open")
  await act(async () => harness.shell.querySelector<HTMLButtonElement>("[data-settings-section='about']")!.click())
  await flush()

  assert.equal(loadCalls, 1, "opening About after a failed background preload retries deviceSettingsChunk.load() once")
  assert.equal(
    harness.shell.querySelector("[data-chunk-load-failed]")?.textContent,
    "Device settings did not load.",
    "failed deviceSettingsChunk must show ChunkLoadFailed rather than spinning LoadingMark forever",
  )
  assert.ok(harness.shell.querySelector("[data-action='reload-after-failed-chunk']") !== null, "ChunkLoadFailed offers reload action")
  assert.ok(harness.shell.querySelector("[data-loading-mark]") === null, "LoadingMark is not left spinning on failed deviceSettingsChunk")

  // Re-render with a fresh OutlineKernel object for the same machine id (e.g. heartbeat / machine list refresh).
  const phoneRefreshed = makeKernel("phone-fail" as KernelId, "Phone", 1052)
  await harness.render(phoneRefreshed.id, [phoneRefreshed])
  await flush()
  assert.equal(loadCalls, 1, "same-id kernel object change must not restart deviceSettingsChunk.load()")
})

test("Settings defers background preloads (accounts registry) until idle after opening on the section list", async t => {
  const phone = makeKernel("phone-idle" as KernelId, "Phone", 1052)
  const idleCallbacks: Array<() => void> = []
  const origRIC = (window as unknown as { requestIdleCallback?: unknown }).requestIdleCallback
  const origCancelRIC = (window as unknown as { cancelIdleCallback?: unknown }).cancelIdleCallback
  ;(window as unknown as { requestIdleCallback: (cb: () => void) => number }).requestIdleCallback = cb => {
    idleCallbacks.push(cb)
    return idleCallbacks.length
  }
  ;(window as unknown as { cancelIdleCallback: (id: number) => void }).cancelIdleCallback = () => {}
  t.after(() => {
    if (origRIC === undefined) delete (window as unknown as { requestIdleCallback?: unknown }).requestIdleCallback
    else (window as unknown as { requestIdleCallback?: unknown }).requestIdleCallback = origRIC
    if (origCancelRIC === undefined) delete (window as unknown as { cancelIdleCallback?: unknown }).cancelIdleCallback
    else (window as unknown as { cancelIdleCallback?: unknown }).cancelIdleCallback = origCancelRIC
  })

  let forKernelCalls = 0
  const data = createDataStore({ principal: "person", persistence: null })
  const rootEl = document.createElement("div")
  document.body.append(rootEl)
  const root = createRoot(rootEl)
  t.after(async () => {
    await act(async () => root.unmount())
    rootEl.remove()
  })
  const navigator = {
    watchKernelResource: () => () => {},
    openViewLink: () => { throw new Error("unused") },
    requestKernel: async () => { throw new Error("unused") },
  } as unknown as Navigator
  const services = {
    storage: { read: () => null, write: () => ({ saved: true }), remove() {} },
    principal: "person",
    look: { current: () => ({ theme: "light", layout: {} }), subscribe: () => () => {}, document: async () => ({ set: async () => {} }) } as unknown as LookHost,
    device: "phone",
    kernels: [phone],
    onShortcuts: () => {},
    dictation: {} as SettingsServices["dictation"],
    dictationKernel: null,
    request: null,
    acknowledgeRequest: () => {},
    updates: {
      view: { count: 0, lines: [], machines: [] },
      reported: true,
      ownMachinesCount: 1,
      machineIdForKernel: () => null,
      reportedForMachine: () => true,
      countForKernel: () => 0,
      outcomes: new Map(),
      check: () => {},
      apply: () => {},
      skip: () => {},
    },
    accounts: {
      registry: { forKernel: () => { forKernelCalls += 1; return null } } as unknown as ProviderAccountsRegistry,
      notify: () => {},
      openVault: () => {},
      usageSummaries: {},
      usageAlerts: {},
      refreshUsageKernel: async () => {},
      navigator,
      setUsageViewerOpen: () => {},
    },
  } as unknown as SettingsServices

  await act(async () => root.render(
    <DataProvider store={data}>
      <ActionNoticeProvider notify={() => {}}>
        <SelectedMachineContext.Provider value={{ kernel: phone, select: () => {} }}>
          <SettingsWindow
            services={services}
            programs={{ navigator, shell: {} as ShellState, current: true, openApp: () => {} }}
            request={null}
            section="appearance"
          />
        </SelectedMachineContext.Provider>
      </ActionNoticeProvider>
    </DataProvider>,
  ))

  assert.equal(forKernelCalls, 0, "opening Settings must not synchronously fetch ProviderAccountsModel before idle")
  assert.ok(idleCallbacks.length > 0, "SettingsWindow must schedule background preloads via idle callback")
  await act(async () => { for (const cb of idleCallbacks.splice(0)) cb() })
  assert.equal(forKernelCalls, 1, "background accounts preload runs once idle fires")
})
