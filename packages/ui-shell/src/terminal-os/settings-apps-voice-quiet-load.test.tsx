// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "./test-dom.js"
;(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"
import {
  browserH264MinimumProtocolVersion,
  browserSignedInSitesMinimumProtocolVersion,
  createDataStore,
  decodeWindowResources,
  type ClientStorage,
  type KernelBrowserH264,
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
  connectivity: { state: "connected", protocol: Math.max(1051, browserSignedInSitesMinimumProtocolVersion, browserH264MinimumProtocolVersion) },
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
  browserH264: { read: () => new Promise(() => {}), write: async (_id, on) => on } satisfies KernelBrowserH264,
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

test("batch 6 (orch21 981732): Apps hides unknown Browser action & H.264 switch while keeping space, and Voice keeps Voice in Talk + Phone calls in place above Interrupt while speaking", async t => {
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

  let resolveH264!: (on: boolean) => void
  let resolveTalkVoice!: (reply: unknown) => void
  let resolveCalls!: (reply: unknown) => void
  let resolveDictation!: (value: unknown) => void
  let resolveVoice!: (value: unknown) => void

  const nav = {
    ...neverNavigator,
    browserH264: {
      read: () => new Promise<boolean>(resolve => { resolveH264 = resolve }),
      write: async (_id: KernelId, on: boolean) => on,
    } satisfies KernelBrowserH264,
    requestKernel: (_id: KernelId, request: Record<string, unknown>) => {
      if ("Voice" in request) {
        const op = (request.Voice as { command?: { op?: string } }).command?.op
        if (op === "status") return new Promise(resolve => { resolveTalkVoice = resolve })
        if (op === "capabilities") {
          return Promise.resolve({ Voice: { result: { event: "capabilities", providers: [{ id: "openai", display_name: "OpenAI", capabilities: ["duplex"], configured: true }] } } })
        }
      }
      if ("GetCredentialVaultStatus" in request) {
        return Promise.resolve({ CredentialVaultStatus: { status: { unlocked: true, path: "/vault", awaiting_passphrase: false } } })
      }
      return new Promise(() => {})
    },
    openViewLink: () => ({
      kernelId: k1,
      status: () => ({ state: "ready", protocol: 1090 }),
      onStatus: () => () => {},
      onEvent: () => () => {},
      send: () => new Promise(resolve => { resolveCalls = resolve }),
      close: async () => {},
    }),
  } as unknown as Navigator

  const pendingDictation = {
    status: () => new Promise(resolve => { resolveDictation = resolve }),
    subscribe: () => () => {},
  } as unknown as KernelDictation

  const pendingVoice = {
    status: () => new Promise(resolve => { resolveVoice = resolve }),
    subscribe: () => () => {},
  } as unknown as KernelVoice

  const storageMap = new Map<string, string>()
  const storage: ClientStorage = {
    read: key => { const raw = storageMap.get(key.name); return raw === undefined ? undefined : key.parse(raw) },
    write: (key, value) => { storageMap.set(key.name, key.serialize(value)); return { saved: true } },
  }

  await act(async () => {
    root.render(
      <DataProvider store={data}>
        <SelectedMachineContext.Provider value={{ kernel: selectedKernel, select: () => {} }}>
          <div data-test-apps><AppsSettings kernels={[selectedKernel]} host={browserHost} navigator={nav} /></div>
          <div data-test-voice>
            <DictationSettings
              dictation={pendingDictation}
              voice={pendingVoice}
              callNavigator={nav}
              voiceNavigator={nav}
              storage={storage}
              principal="person-1"
              vaults={emptyVaults}
              kernels={[selectedKernel]}
              focus={false}
            />
          </div>
        </SelectedMachineContext.Provider>
      </DataProvider>,
    )
  })

  // 1. Apps Browser row: while state is unknown, no state word and no Restart/Start button, slot reserved.
  const apps = host.querySelector("[data-test-apps]")!
  assert.equal(apps.querySelector("[data-settings-app='browser'] [data-settings-app-state]")?.textContent, "")
  assert.ok(apps.querySelector("[data-settings-app='browser'] [data-action='restart-browser']") === null, "must not offer Restart before Browser state is known")
  const pendingAction = apps.querySelector<HTMLElement>("[data-settings-app='browser'] [data-settings-app-action-pending]")
  assert.ok(pendingAction, "reserves Browser action button space while loading")
  assert.equal(pendingAction.style.visibility, "hidden")

  // 2. Apps H.264 switch: while value is unknown, no OFF checkbox is drawn, switch space reserved.
  assert.ok(apps.querySelector("input[data-setting='browser-h264']") === null, "must not draw H.264 switch as OFF before value is known")
  const pendingSwitch = apps.querySelector<HTMLElement>("[data-setting-pending='browser-h264']")
  assert.ok(pendingSwitch, "reserves H.264 switch space while loading")
  assert.equal(pendingSwitch.classList.contains("device-switch"), true)
  assert.equal(pendingSwitch.style.visibility, "hidden")

  // 3. Voice: Voice in Talk and Phone calls stand at their final slots above Interrupt while speaking from frame 0 with empty values.
  const voice = host.querySelector("[data-test-voice]")!
  const talkRow = voice.querySelector<HTMLButtonElement>("[data-talk-voice]")
  assert.ok(talkRow, "Voice in Talk stands at its place while loading")
  assert.equal(talkRow.querySelector(".nav-row-count")?.textContent, "", "Voice in Talk value stays empty while loading")
  const callsSection = voice.querySelector<HTMLElement>("[data-voice-calls-settings]")
  assert.ok(callsSection, "Phone calls section stands at its place while loading")
  assert.equal(callsSection.querySelector("h3")?.textContent, "Phone calls")
  assert.ok(callsSection.querySelector("[data-calls-modem-status='none']") === null, "must not flash No cellular modem while loading")
  assert.ok(callsSection.querySelector("[data-calls-modem-status='loading']"), "reserves modem status row height while loading")
  assert.equal(callsSection.querySelector("[data-calls-inbound-rule] .nav-row-count")?.textContent, "", "Inbound calls stays empty while loading")
  assert.equal(callsSection.querySelector("[data-calls-quiet-hours-toggle] .nav-row-count")?.textContent, "", "Quiet hours stays empty instead of flashing Off")
  assert.equal(callsSection.querySelector("[aria-label='Max call duration'] .nav-row-count")?.textContent, "", "Max call duration stays empty while loading")
  assert.ok(callsSection.querySelector("[data-calls-list='allowlist']"), "Allowed numbers stands at its place while loading")
  assert.ok(callsSection.querySelector("[data-calls-list='blocklist']"), "Blocked numbers stands at its place while loading")
  const bargeIn = voice.querySelector("[data-voice-barge-in]")
  assert.ok(bargeIn, "Interrupt while speaking stands below Phone calls from frame 0")
  assert.ok(Boolean(callsSection.compareDocumentPosition(bargeIn) & window.Node.DOCUMENT_POSITION_FOLLOWING))

  const voiceContainer = voice.querySelector("[data-dictation-settings]")!
  const beforeVoiceChildren = [...voiceContainer.children].map(el => `${el.tagName}:${el.className}`)
  const beforeCallsChildren = [...callsSection.children].map(el => `${el.tagName}:${el.className}`)

  // Resolve all reads: Browser is stopped, H.264 is ON, Voice in Talk is Live with saved key, Phone calls has no modem.
  await act(async () => {
    resolveSites({ KernelBrowser: { result: { state: "stopped", sites: [] } } })
    resolveH264(true)
    resolveDictation({ configured: false, service: null, languages: [], languagesChosen: false, autoDetect: true, model: { state: "missing" }, modelSizeBytes: 0, keyState: "missing" })
    resolveVoice({ configured: false, service: null, localSupported: true, model: { state: "missing" }, modelSizeBytes: 0, keyState: "missing" })
    resolveTalkVoice({ Voice: { result: { event: "status", status: { configured: true, talk_live_voice: { mode: "auto", provider: "openai", voice: null } } } } })
    resolveCalls({
      Call: {
        result: {
          event: "status",
          status: {
            modem: { state: "no_modem" },
            open_calls: [],
            policy: {
              inbound_mode: "reject_all",
              allowed_numbers: [],
              blocked_numbers: [],
              max_call_duration_secs: 600,
              quiet_hours: null,
            },
          },
        },
      },
    })
    await new Promise(resolve => setTimeout(resolve, 25))
  })

  // Apps settled: Stopped / Start + H.264 ON.
  assert.equal(apps.querySelector("[data-settings-app='browser'] [data-settings-app-state]")?.textContent, "Stopped")
  assert.equal(apps.querySelector("[data-settings-app='browser'] [data-action='restart-browser']")?.textContent, "Start")
  assert.ok(apps.querySelector("[data-settings-app='browser'] [data-settings-app-action-pending]") === null)
  const h264Switch = apps.querySelector<HTMLInputElement>("input[data-setting='browser-h264']")
  assert.ok(h264Switch)
  assert.equal(h264Switch.checked, true)
  assert.ok(apps.querySelector("[data-setting-pending='browser-h264']") === null)

  // Voice settled: identical DOM structure above Interrupt while speaking (0 px shift) and populated values.
  assert.deepEqual([...voiceContainer.children].map(el => `${el.tagName}:${el.className}`), beforeVoiceChildren)
  assert.deepEqual([...callsSection.children].map(el => `${el.tagName}:${el.className}`), beforeCallsChildren)
  assert.equal(talkRow.querySelector(".nav-row-count")?.textContent, "Live")
  assert.ok(callsSection.querySelector("[data-calls-modem-status='none']"))
  assert.equal(callsSection.querySelector("[data-calls-inbound-rule] .nav-row-count")?.textContent, "Reject all")
  assert.equal(callsSection.querySelector("[data-calls-quiet-hours-toggle] .nav-row-count")?.textContent, "Off")
  assert.equal(callsSection.querySelector("[aria-label='Max call duration'] .nav-row-count")?.textContent, "10 min")
})
