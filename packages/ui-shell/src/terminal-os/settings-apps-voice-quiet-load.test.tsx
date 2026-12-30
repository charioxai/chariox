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

test("Settings -> Apps and Settings -> Voice keep fixed rows steady with empty values while loading (no LoadingMark, no Checking flash, 0 row jump)", async t => {
  const data = createDataStore({ principal: "person-1", persistence: null })
  const host = document.createElement("div")
  document.body.appendChild(host)
  const root = createRoot(host)
  t.after(async () => { await act(async () => root.unmount()); host.remove() })

  let resolveSites!: (reply: unknown) => void
  const browserHost = {
    open: () => ({
      client: Promise.resolve({
        send: () => new Promise(resolve => { resolveSites = resolve }),
      }),
      close: async () => {},
    }),
    restart: () => new Promise(() => {}),
  } as unknown as RoomBrowserHost

  let resolveDictation!: (value: unknown) => void
  const pendingDictation = {
    status: () => new Promise(resolve => { resolveDictation = resolve }),
    subscribe: () => () => {},
  } as unknown as KernelDictation

  let resolveVoice!: (value: unknown) => void
  const pendingVoice = {
    status: () => new Promise(resolve => { resolveVoice = resolve }),
    subscribe: () => () => {},
  } as unknown as KernelVoice

  const renderBoth = () => (
    <DataProvider store={data}>
      <SelectedMachineContext.Provider value={{ kernel: selectedKernel, select: () => {} }}>
        <div data-test-apps><AppsSettings kernels={[selectedKernel]} host={browserHost} navigator={neverNavigator} /></div>
        <div data-test-voice><DictationSettings dictation={pendingDictation} voice={pendingVoice} vaults={emptyVaults} kernels={[selectedKernel]} focus={false} /></div>
      </SelectedMachineContext.Provider>
    </DataProvider>
  )

  await act(async () => { root.render(renderBoth()) })

  const assertPendingSteady = (phase: string) => {
    const apps = host.querySelector("[data-test-apps]")!
    const voice = host.querySelector("[data-test-voice]")!
    assert.doesNotMatch(apps.textContent ?? "", /Checking…|Checking signed-in sites/, `${phase}: AppsSettings must not flash Checking text`)
    assert.doesNotMatch(voice.textContent ?? "", /Checking dictation|Checking speech output|Not set up/, `${phase}: DictationSettings must not flash Checking or Not set up before status`)
    assert.equal(apps.querySelector(".loading-mark"), null, `${phase}: AppsSettings must never insert a 56px LoadingMark above H.264 video`)
    assert.equal(voice.querySelector(".loading-mark"), null, `${phase}: DictationSettings must never replace known rows with LoadingMark`)

    const dictationRow = voice.querySelector<HTMLButtonElement>("[data-dictation-service]")
    const voiceRow = voice.querySelector<HTMLButtonElement>("[data-voice-service]")
    assert.ok(dictationRow, `${phase}: Dictation row stays present at its final place while loading`)
    assert.ok(voiceRow, `${phase}: Speech output row stays present at its final place while loading`)
    assert.equal(dictationRow.disabled, false, `${phase}: Dictation row can be opened at once`)
    assert.equal(voiceRow.disabled, false, `${phase}: Speech output row can be opened at once`)
    assert.equal(dictationRow.querySelector(".nav-row-count")?.textContent, "", `${phase}: Dictation unknown value stays empty`)
    assert.equal(voiceRow.querySelector(".nav-row-count")?.textContent, "", `${phase}: Speech output unknown value stays empty`)

    const sitesSlot = apps.querySelector<HTMLElement>("[data-settings-browser-sites]")
    assert.ok(sitesSlot, `${phase}: signed-in sites slot stays present while loading`)
    const sitesChild = sitesSlot.firstElementChild
    assert.equal(sitesChild?.tagName, "SMALL", `${phase}: signed-in sites slot reserves single-line small.nav-row-count height`)
    assert.equal(sitesChild?.className, "nav-row-count", `${phase}: signed-in sites slot uses nav-row-count class`)
  }

  assertPendingSteady("t=0")
  await act(async () => { await new Promise(resolve => setTimeout(resolve, loaderDelayMs + 60)) })
  assertPendingSteady("after loaderDelayMs")

  const voiceContainer = host.querySelector("[data-dictation-settings]")!
  const beforeVoiceChildren = [...voiceContainer.children].map(el => `${el.tagName}:${el.className}`)
  const beforeAppsChildren = [...host.querySelector("[data-settings-browser-sites]")!.children].map(el => `${el.tagName}:${el.className}`)

  await act(async () => {
    resolveDictation({ configured: false, service: null, languages: [], languagesChosen: false, autoDetect: true, model: { state: "missing" }, modelSizeBytes: 0, keyState: "missing" })
    resolveVoice({ configured: false, service: null, localSupported: true, model: { state: "missing" }, modelSizeBytes: 0, keyState: "missing" })
    resolveSites?.({ BrowserSignedInSites: { sites: [], running: true } })
    await new Promise(resolve => setTimeout(resolve, 20))
  })

  const afterVoiceChildren = [...voiceContainer.children].map(el => `${el.tagName}:${el.className}`)
  const afterAppsChildren = [...host.querySelector("[data-settings-browser-sites]")!.children].map(el => `${el.tagName}:${el.className}`)
  assert.deepEqual(afterVoiceChildren, beforeVoiceChildren, "Voice settings DOM rows above/around fixed switches must not change when status arrives (0 px shift)")
  assert.deepEqual(afterAppsChildren, beforeAppsChildren, "Apps signed-in sites slot must keep identical single-line small.nav-row-count geometry when empty result arrives (0 px shift)")
  assert.equal(host.querySelector("[data-dictation-service] .nav-row-count")?.textContent, "Not set up")
  assert.equal(host.querySelector("[data-voice-service] .nav-row-count")?.textContent, "Not set up")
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
