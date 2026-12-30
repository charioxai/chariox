// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "./test-dom.js"
;(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"
import {
  browserSignedInSitesMinimumProtocolVersion,
  createDataStore,
  decodeWindowResources,
  type KernelDictation,
  type KernelId,
  type Navigator,
  type OutlineKernel,
  type ProviderAccountsRegistry,
} from "@chariox/terminal-domain"
import type { KernelVoice } from "@chariox/terminal-domain/voice"
import type { RoomBrowserHost } from "@chariox/ui-web-platform/room-browser-host"
import { DataProvider } from "./data/data-context.js"
import { DelayedDeviceWait } from "./device-settings/delayed-device-wait.js"
import { DictationSettings } from "./dictation-settings.js"
import { loaderDelayMs } from "./programs/files/delayed-loading-mark.js"
import { SkillsWindow } from "./programs/skills-window.js"
import { SelectedMachineContext } from "./selected-machine.js"
import { SettingsAddresses } from "./settings-addresses.js"
import { AppsSettings } from "./settings-apps.js"
import { ArchivedRooms } from "./settings-archived-rooms.js"

await decodeWindowResources()

const k1 = "k-box" as KernelId

const selectedKernel = {
  id: k1,
  name: "Workstation",
  machineName: "Workstation",
  shared: false,
  connectivity: { state: "connected", protocol: Math.max(1051, browserSignedInSitesMinimumProtocolVersion) },
  capabilities: { browser: true },
  apps: [],
} as unknown as OutlineKernel

const emptyStore = { get: () => ({}), subscribe: () => () => {} }

const neverNavigator = {
  rooms: emptyStore,
  agents: emptyStore,
  kernels: { get: () => ({ order: [k1], byId: { [k1]: { id: k1, name: "Workstation", connectivity: { state: "connected", protocol: 1051 } } } }), subscribe: () => () => {} },
  onSkillsChanged: () => () => {},
  watchKernelResource: () => () => {},
  requestKernel: () => new Promise(() => {}),
  openViewLink: () => ({
    kernelId: k1,
    status: () => ({ state: "ready", protocol: 1051 }),
    onStatus: () => () => {},
    onEvent: () => () => {},
    send: () => new Promise(() => {}),
    close: async () => {},
  }),
} as unknown as Navigator

const emptyVaults = {
  get: () => ({}),
  subscribe: () => () => {},
  vaultForKernel: () => ({ state: { get: () => ({ asking: null, locked: null, options: null, awaitingPassphrase: false }), subscribe: () => () => {} }, release: () => {} }),
} as unknown as ProviderAccountsRegistry

const emptyShell = {
  desks: [{ id: "d1", name: "Desk 1", windows: [], focusedWindowId: null, zOrder: [] }],
  activeDeskId: "d1",
} as unknown as Parameters<typeof SkillsWindow>[0]["shell"]

test("Settings -> Apps and Settings -> Dictation/Voice render quietly at t=0 and only show DelayedLoadingMark after loaderDelayMs", async t => {
  const data = createDataStore({ principal: "person-1", persistence: null })
  const host = document.createElement("div")
  document.body.appendChild(host)
  const root = createRoot(host)
  t.after(async () => { await act(async () => root.unmount()); host.remove() })

  const browserHost = {
    open: () => ({ client: Promise.resolve({ send: () => new Promise(() => {}) }), close: async () => {} }),
    restart: () => new Promise(() => {}),
  } as unknown as RoomBrowserHost

  const pendingDictation = {
    status: () => new Promise(() => {}),
    subscribe: () => () => {},
  } as unknown as KernelDictation

  const pendingVoice = {
    status: () => new Promise(() => {}),
    subscribe: () => () => {},
  } as unknown as KernelVoice

  await act(async () => {
    root.render(
      <DataProvider store={data}>
        <SelectedMachineContext.Provider value={{ kernel: selectedKernel, select: () => {} }}>
          <div data-test-apps><AppsSettings kernels={[selectedKernel]} host={browserHost} navigator={neverNavigator} /></div>
          <div data-test-voice><DictationSettings dictation={pendingDictation} voice={pendingVoice} vaults={emptyVaults} kernels={[selectedKernel]} focus={false} /></div>
        </SelectedMachineContext.Provider>
      </DataProvider>,
    )
  })

  const appsText = host.querySelector("[data-test-apps]")?.textContent ?? ""
  const voiceText = host.querySelector("[data-test-voice]")?.textContent ?? ""
  assert.doesNotMatch(appsText, /Checking…|Checking signed-in sites/, "AppsSettings must stay quiet while signed-in sites load")
  assert.doesNotMatch(voiceText, /Checking dictation|Checking speech output/, "DictationSettings must stay quiet while dictation/speech status loads")
  assert.equal(host.querySelector("[data-test-apps] .loading-mark"), null, "AppsSettings must not show loading mark at t=0")
  assert.equal(host.querySelector("[data-test-voice] .loading-mark"), null, "DictationSettings must not show loading mark at t=0")

  await act(async () => { await new Promise(resolve => setTimeout(resolve, loaderDelayMs + 60)) })

  assert.ok(host.querySelector("[data-test-apps] .loading-mark"), "AppsSettings shows DelayedLoadingMark once initial load exceeds loaderDelayMs")
  assert.ok(host.querySelector("[data-test-voice] .loading-mark"), "DictationSettings shows DelayedLoadingMark once initial load exceeds loaderDelayMs")
})

test("Skills, Archived Rooms, Addresses, and DelayedDeviceWait stay quiet at t=0 and reveal only after loaderDelayMs", async t => {
  const data = createDataStore({ principal: "person-1", persistence: null })
  const host = document.createElement("div")
  document.body.appendChild(host)
  const root = createRoot(host)
  t.after(async () => { await act(async () => root.unmount()); host.remove() })

  const pendingArchived = {
    rows: [],
    loading: true,
    restore: { run: async () => {}, busy: false, error: null },
  } as unknown as Parameters<typeof ArchivedRooms>[0]["archived"]

  await act(async () => {
    root.render(
      <DataProvider store={data}>
        <SelectedMachineContext.Provider value={{ kernel: selectedKernel, select: () => {} }}>
          <div data-test-skills><SkillsWindow navigator={neverNavigator} shell={emptyShell} kernelId={k1} title="Skills" current /></div>
          <div data-test-archived><ArchivedRooms archived={pendingArchived} /></div>
          <div data-test-addresses><SettingsAddresses navigator={neverNavigator} kernelId={k1} /></div>
          <div data-test-device-wait><DelayedDeviceWait label="Checking Bluetooth…" /></div>
        </SelectedMachineContext.Provider>
      </DataProvider>,
    )
  })

  assert.equal(host.querySelector("[data-test-skills] .loading-mark"), null, "SkillsWindow must stay quiet at t=0")
  assert.equal(host.querySelector("[data-test-archived] .loading-mark"), null, "ArchivedRooms must stay quiet at t=0")
  assert.equal(host.querySelector("[data-test-addresses] .loading-mark"), null, "SettingsAddresses must stay quiet at t=0")
  assert.equal(host.querySelector("[data-test-device-wait]")?.textContent, "", "DelayedDeviceWait must stay empty at t=0")

  await act(async () => { await new Promise(resolve => setTimeout(resolve, loaderDelayMs + 60)) })

  assert.ok(host.querySelector("[data-test-skills] .loading-mark"), "SkillsWindow reveals DelayedLoadingMark after loaderDelayMs")
  assert.ok(host.querySelector("[data-test-archived] .loading-mark"), "ArchivedRooms reveals DelayedLoadingMark after loaderDelayMs")
  assert.ok(host.querySelector("[data-test-addresses] .loading-mark"), "SettingsAddresses reveals DelayedLoadingMark after loaderDelayMs")
  const waitRow = host.querySelector<HTMLElement>("[data-test-device-wait] [role='status']")
  assert.ok(waitRow, "DelayedDeviceWait reveals status row after loaderDelayMs")
  assert.equal(waitRow.classList.contains("settings-kernel"), false, "DelayedDeviceWait must not require press-only settings-kernel class")
})

test("batch 6: .loading-mark keeps a transparent background while files-viewer-loading covers media with var(--panel)", async () => {
  const { prototypeStyles } = await import("./prototype-styles.js")
  const match = prototypeStyles.match(/\.terminal-os \.loading-mark\s*\{([^}]*)\}/)
  assert.ok(match, "prototypeStyles defines .terminal-os .loading-mark")
  assert.doesNotMatch(match[1]!, /\bbackground\b/, ".loading-mark must inherit its host page background instead of painting var(--panel)")
  const { fileViewerStyles } = await import("./programs/files/file-viewer-styles.js")
  const cover = fileViewerStyles.match(/\.terminal-os \[data-files-viewer\] \.files-viewer-loading\s*\{([^}]*)\}/)
  assert.ok(cover, "fileViewerStyles defines .files-viewer-loading")
  assert.match(cover[1]!, /\bbackground:\s*var\(--panel\)/, ".files-viewer-loading keeps var(--panel) so it covers loading media")
})
