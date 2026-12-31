// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "./test-dom.js"
;(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true
import assert from "node:assert/strict"
import { existsSync } from "node:fs"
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
import { stylesheet } from "../styles.js"
import { terminalOsStyles } from "./styles.js"
import { phoneShellStyles } from "./phone-shell-styles.js"
import { phoneTypeStyles } from "./phone-type-styles.js"
import { settingsWindowStyles } from "./settings-window-styles.js"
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
    assert.equal(dictationRow.disabled, true, `${phase}: Dictation row waits while value is unknown`)
    assert.equal(voiceRow.disabled, true, `${phase}: Speech output row waits while value is unknown`)
    assert.equal(dictationRow.getAttribute("data-setting-loading"), "true", `${phase}: Dictation keeps loaded row background while loading`)
    assert.equal(voiceRow.getAttribute("data-setting-loading"), "true", `${phase}: Speech output keeps loaded row background while loading`)
    const expectedText = phase === "t=0" ? "" : "Loading…"
    assert.equal(dictationRow.querySelector(".nav-row-count")?.textContent, expectedText, `${phase}: Dictation value matches phase`)
    assert.equal(voiceRow.querySelector(".nav-row-count")?.textContent, expectedText, `${phase}: Speech output value matches phase`)

    const sitesSlot = apps.querySelector<HTMLElement>("[data-settings-browser-sites]")
    assert.ok(sitesSlot, `${phase}: signed-in sites slot stays present while loading`)
    const sitesChild = sitesSlot.firstElementChild
    assert.equal(sitesChild?.tagName, "SMALL", `${phase}: signed-in sites slot reserves single-line small.nav-row-count height`)
    assert.equal(sitesChild?.className, "nav-row-count", `${phase}: signed-in sites slot uses nav-row-count class`)
    assert.equal(sitesChild?.textContent, phase === "t=0" ? "\u00a0" : "Loading…", `${phase}: signed-in sites slot stays blank at t=0 and shows calm Loading… when slow`)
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

test("batch 6: .loading-mark keeps background: var(--panel) globally as on main", async () => {
  const { prototypeStyles } = await import("./prototype-styles.js")
  const match = prototypeStyles.match(/\.terminal-os \.loading-mark\s*\{([^}]*)\}/)
  assert.ok(match, "prototypeStyles defines .terminal-os .loading-mark")
  assert.match(match[1]!, /\bbackground:\s*var\(--panel\)/, ".loading-mark keeps var(--panel) globally so translucent desktop windows do not bleed wallpaper while loading")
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

  // 1. Apps Browser row: while state is unknown, state word stays quiet while Restart stays available as on main (only button for a hung browser).
  const apps = host.querySelector("[data-test-apps]")!
  assert.equal(apps.querySelector("[data-settings-app='browser'] [data-settings-app-state]")?.textContent, "")
  const loadingRestart = apps.querySelector<HTMLButtonElement>("[data-settings-app='browser'] [data-action='restart-browser']")
  assert.ok(loadingRestart && !loadingRestart.disabled, "keeps working Restart button available while Browser sites are loading")
  assert.equal(loadingRestart.textContent, "Restart")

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
  const bargeInSlot = voice.querySelector<HTMLElement>("[data-setting-pending='voice-barge-in']")
  assert.ok(voice.querySelector("input[data-voice-barge-in]") === null, "must not draw Interrupt while speaking switch as OFF before Voice loads")
  assert.ok(bargeInSlot, "reserves Interrupt while speaking switch slot below Phone calls from frame 0")
  assert.equal(bargeInSlot.style.visibility, "hidden")
  assert.ok(Boolean(callsSection.compareDocumentPosition(bargeInSlot) & window.Node.DOCUMENT_POSITION_FOLLOWING))

  // Every loading row keeps loaded background via data-setting-loading while waiting (disabled).
  for (const selector of [
    "[data-dictation-service]",
    "[data-voice-service]",
    "[data-talk-voice]",
    "[data-calls-inbound-rule] button",
    "[data-calls-quiet-hours-toggle]",
    "[aria-label='Max call duration']",
  ]) {
    const button = voice.querySelector<HTMLButtonElement>(selector)
    assert.ok(button, `loading button present: ${selector}`)
    assert.equal(button.disabled, true, `loading button waits: ${selector}`)
    assert.equal(button.getAttribute("data-setting-loading"), "true", `loading button keeps loaded background: ${selector}`)
  }
  assert.equal(callsSection.querySelector("[data-calls-quiet-hours-toggle]")?.getAttribute("aria-checked"), null, "Quiet hours must not report aria-checked=false before known")

  // Wait past loaderDelayMs -> every slow loading row reveals calm "Loading…" without changing row count or inserting LoadingMark.
  await act(async () => { await new Promise(resolve => setTimeout(resolve, loaderDelayMs + 60)) })
  assert.equal(apps.querySelector("[data-settings-app='browser'] [data-settings-app-state]")?.textContent, "Loading…")
  assert.equal(apps.querySelector("[data-setting-loading-text='browser-h264']")?.textContent, "Loading…")
  assert.equal(talkRow.querySelector(".nav-row-count")?.textContent, "Loading…")
  assert.equal(callsSection.querySelector("[data-calls-modem-status='loading']")?.textContent, "Loading…")
  assert.equal(callsSection.querySelector("[data-calls-inbound-rule] .nav-row-count")?.textContent, "Loading…")
  assert.equal(callsSection.querySelector("[data-calls-quiet-hours-toggle] .nav-row-count")?.textContent, "Loading…")
  assert.equal(callsSection.querySelector("[aria-label='Max call duration'] .nav-row-count")?.textContent, "Loading…")
  assert.equal(voice.querySelector("[data-setting-loading-text='voice-barge-in']")?.textContent, "Loading…")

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
  const settledBargeIn = voice.querySelector<HTMLInputElement>("input[data-voice-barge-in]")
  assert.ok(settledBargeIn, "Interrupt while speaking switch appears once Voice settles")
  assert.equal(settledBargeIn.checked, false)
  assert.ok(voice.querySelector("[data-setting-pending='voice-barge-in']") === null)
})

test("batch 6 (orch21 988093): Voice in Talk places missing-key and locked-Vault notes inside opened menu (0 row shift) and loading CSS keeps loaded row background", async t => {
  const { buttonStyles } = await import("./button-styles.js")
  const { materialSurfaces } = await import("./material-surface-styles.js")
  const { prototypeStyles } = await import("./prototype-styles.js")
  assert.match(buttonStyles, /\.nav-row:disabled:not\(\[data-setting-loading\]\)/, "nav-row:disabled must not wash out loading rows")
  assert.match(materialSurfaces, /button:disabled:not\(\[data-setting-loading\]\)/, "settings-shell button:disabled must not paint a lighter band on loading rows")
  assert.match(prototypeStyles, /:disabled:not\(\[data-setting-loading\]\)/, "loading inputs must keep loaded background")

  const data = createDataStore({ principal: "person-1", persistence: null })
  const host = document.createElement("div")
  document.body.appendChild(host)
  const root = createRoot(host)
  t.after(async () => { await act(async () => root.unmount()); host.remove() })

  let vaultUnlocked = true
  let resolveTalk!: (reply: unknown) => void
  let vaultOpened = 0
  const makeNav = () => ({
    ...neverNavigator,
    requestKernel: (_id: KernelId, request: Record<string, unknown>) => {
      if ("Voice" in request) {
        const op = (request.Voice as { command?: { op?: string } }).command?.op
        if (op === "status") return new Promise(resolve => { resolveTalk = resolve })
        if (op === "capabilities") {
          return Promise.resolve({ Voice: { result: { event: "capabilities", providers: [{ id: "openai", display_name: "OpenAI", capabilities: ["duplex"], configured: false }] } } })
        }
      }
      if ("GetCredentialVaultStatus" in request) {
        return Promise.resolve({ CredentialVaultStatus: { status: { unlocked: vaultUnlocked, path: "/vault", awaiting_passphrase: false } } })
      }
      return new Promise(() => {})
    },
  }) as unknown as Navigator

  const dictation = {
    status: async () => ({ configured: false, service: null, languages: [], languagesChosen: false, autoDetect: true, model: { state: "missing" }, modelSizeBytes: 0, keyState: "missing" }),
  } as unknown as KernelDictation
  const voice = {
    status: async () => ({ configured: false, service: null, localSupported: true, model: { state: "missing" }, modelSizeBytes: 0, keyState: "missing" }),
  } as unknown as KernelVoice

  await act(async () => {
    root.render(
      <DataProvider store={data}>
        <SelectedMachineContext.Provider value={{ kernel: selectedKernel, select: () => {} }}>
          <DictationSettings dictation={dictation} voice={voice} callNavigator={makeNav()} openVault={() => { vaultOpened++ }} vaults={emptyVaults} kernels={[selectedKernel]} focus={false} />
        </SelectedMachineContext.Provider>
      </DataProvider>,
    )
  })

  const container = host.querySelector("[data-dictation-settings]")!
  const beforeChildren = [...container.children].map(el => `${el.tagName}:${el.className}`)

  // Case 1: missing API key -> row shows "Live (no API key)", NO paragraph inserted below row, sentence lives inside opened menu.
  await act(async () => {
    resolveTalk({ Voice: { result: { event: "status", status: { configured: true, talk_live_voice: { mode: "auto", provider: "openai", voice: null } } } } })
    await new Promise(resolve => setTimeout(resolve, 25))
  })
  assert.deepEqual([...container.children].map(el => `${el.tagName}:${el.className}`), beforeChildren, "missing API key must not insert any note element under Voice in Talk (0 px shift)")
  assert.ok(host.querySelector("[data-talk-voice-note]") === null, "note must not sit below Voice in Talk row")
  const talkBtn = host.querySelector<HTMLButtonElement>("[data-talk-voice]")!
  assert.equal(talkBtn.querySelector(".nav-row-count")?.textContent, "Live (no API key)")

  await act(async () => { talkBtn.click() })
  const openedNote = document.querySelector("[data-talk-voice-note]")
  assert.ok(openedNote, "missing API key note appears inside opened Voice in Talk menu")
  assert.match(openedNote.textContent ?? "", /Standard is used until your OpenAI API key is saved\./)
  await act(async () => { talkBtn.click() })

  // Case 2: locked Vault -> split row (Mac decision 20:37Z): "Vault locked" on the RIGHT is a separate button that unlocks at once without opening the list; the REST of the row opens the list without unlocking.
  vaultUnlocked = false
  await act(async () => {
    root.render(
      <DataProvider store={data}>
        <SelectedMachineContext.Provider value={{ kernel: selectedKernel, select: () => {} }}>
          <DictationSettings key="locked" dictation={dictation} voice={voice} callNavigator={makeNav()} openVault={() => { vaultOpened++ }} vaults={emptyVaults} kernels={[selectedKernel]} focus={false} />
        </SelectedMachineContext.Provider>
      </DataProvider>,
    )
  })
  await act(async () => {
    resolveTalk({ Voice: { result: { event: "status", status: { configured: true, talk_live_voice: { mode: "auto", provider: "openai", voice: null } } } } })
    await new Promise(resolve => setTimeout(resolve, 25))
  })
  assert.ok(host.querySelector("[data-talk-voice-note]") === null, "locked Vault note must not sit under Voice in Talk row")
  const split = host.querySelector<HTMLElement>("[data-choice-row-split]")
  assert.ok(split, "locked Voice in Talk renders as a split row wrapper")
  const lockedBtn = host.querySelector<HTMLButtonElement>("[data-talk-voice]")!
  const unlockBtn = host.querySelector<HTMLButtonElement>("[data-action='unlock-talk-voice-vault']")!
  assert.ok(lockedBtn && unlockBtn, "both Voice in Talk trigger and right-side Vault locked button exist on the row")
  assert.equal(lockedBtn.tagName, "BUTTON")
  assert.equal(unlockBtn.tagName, "BUTTON")
  assert.equal(lockedBtn.contains(unlockBtn), false, "no button inside a button")
  assert.equal(unlockBtn.contains(lockedBtn), false, "no button inside a button")
  assert.equal(lockedBtn.getAttribute("aria-label"), "Voice in Talk")
  assert.equal(unlockBtn.getAttribute("aria-label"), "Unlock Vault")
  assert.equal(unlockBtn.textContent?.trim(), "Vault locked")
  assert.equal(lockedBtn.querySelector(".nav-row-count")?.textContent, "Live", "left side shows value without duplicating Vault locked")

  // Tap right ("Vault locked"): opens unlocking once, list stays closed.
  await act(async () => { unlockBtn.click() })
  assert.equal(vaultOpened, 1, "tapping Vault locked opens unlocking once")
  assert.equal(lockedBtn.getAttribute("aria-expanded"), "false", "tapping Vault locked never opens the choice list")
  assert.ok(document.querySelector("[role='menu']") === null, "choice menu stays closed after tapping Vault locked")

  // Tap rest of row: opens choice list, does not trigger unlocking.
  await act(async () => { lockedBtn.click() })
  assert.equal(lockedBtn.getAttribute("aria-expanded"), "true", "tapping the rest of the row opens the choice list")
  assert.ok(document.querySelector("[role='menu']"), "choice menu is open")
  assert.equal(vaultOpened, 1, "tapping the rest of the row does not open Vault unlocking")
  await act(async () => { lockedBtn.click() })

  // Real-browser geometry check (1440x900 and 390x844, light & dark): 0 px shift across loading/locked/unlocked,
  // right Vault locked button matches full row height (>= 44px on phone), and targets never overlap.
  const chromePath = [process.env.PLAYWRIGHT_CHROMIUM_EXECUTABLE, process.env.CHROME_PATH, "/opt/google/chrome/chrome", "/usr/bin/google-chrome-stable", "/usr/bin/google-chrome", "/usr/bin/chromium"]
    .find((candidate): candidate is string => Boolean(candidate && existsSync(candidate)))
  if (chromePath) {
    const lockedHtml = host.querySelector("[data-dictation-settings]")!.outerHTML
    const unlockedNav = {
      ...neverNavigator,
      requestKernel: async (_id: KernelId, request: Record<string, unknown>) => {
        if ("Voice" in request) {
          const op = (request.Voice as { command?: { op?: string } }).command?.op
          if (op === "status") return { Voice: { result: { event: "status", status: { configured: true, talk_live_voice: { mode: "auto", provider: "openai", voice: null } } } } }
          return { Voice: { result: { event: "capabilities", providers: [{ id: "openai", display_name: "OpenAI", capabilities: ["duplex"], configured: true }] } } }
        }
        return {}
      },
    } as unknown as Navigator
    const pendingNav = { ...neverNavigator, requestKernel: () => new Promise<never>(() => {}) } as unknown as Navigator
    await act(async () => {
      root.render(
        <DataProvider store={data}>
          <SelectedMachineContext.Provider value={{ kernel: selectedKernel, select: () => {} }}>
            <DictationSettings key="pending-geom" dictation={dictation} voice={voice} callNavigator={pendingNav} openVault={() => {}} vaults={emptyVaults} kernels={[selectedKernel]} focus={false} />
          </SelectedMachineContext.Provider>
        </DataProvider>,
      )
    })
    const loadingHtml = host.querySelector("[data-dictation-settings]")!.outerHTML
    await act(async () => {
      root.render(
        <DataProvider store={data}>
          <SelectedMachineContext.Provider value={{ kernel: selectedKernel, select: () => {} }}>
            <DictationSettings key="unlocked-geom" dictation={dictation} voice={voice} callNavigator={unlockedNav} openVault={() => {}} vaults={emptyVaults} kernels={[selectedKernel]} focus={false} />
          </SelectedMachineContext.Provider>
        </DataProvider>,
      )
      await new Promise(resolve => setTimeout(resolve, 25))
    })
    const unlockedHtml = host.querySelector("[data-dictation-settings]")!.outerHTML

    const allCss = [stylesheet, terminalOsStyles, phoneShellStyles, phoneTypeStyles, settingsWindowStyles].join("\n")
    const { chromium } = await import("playwright-core")
    const browser = await chromium.launch({ headless: true, executablePath: chromePath, args: ["--no-sandbox", "--disable-dev-shm-usage"] })
    try {
      for (const vp of [{ name: "wide1440", width: 1440, height: 900, mobile: false }, { name: "phone390", width: 390, height: 844, mobile: true }] as const) {
        const page = await browser.newPage({ viewport: { width: vp.width, height: vp.height }, isMobile: vp.mobile, hasTouch: vp.mobile })
        const measure = async (html: string) => {
          await page.setContent(`<!doctype html><html data-theme="light"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1"><style>${allCss}</style></head><body style="margin:0"><div class="terminal-os" data-look="opal-light" data-density="comfortable"><div class="shell variant-a"><div class="settings-shell"><div class="settings-window">${html}</div></div></div></div></body></html>`)
          return page.evaluate(() => {
            const talk = document.querySelector<HTMLElement>("[data-talk-voice]")
            const splitEl = document.querySelector<HTMLElement>("[data-choice-row-split]")
            const unlock = document.querySelector<HTMLElement>("[data-action='unlock-talk-voice-vault']")
            const barge = document.querySelector<HTMLElement>("[data-barge-in-row], .device-switch-row")
            const box = (el: HTMLElement | null) => {
              if (!el) return null
              const r = el.getBoundingClientRect()
              return { top: Math.round(r.top), left: Math.round(r.left), right: Math.round(r.right), height: Math.round(r.height), width: Math.round(r.width) }
            }
            return { row: box(splitEl ?? talk), talk: box(talk), unlock: box(unlock), barge: box(barge) }
          })
        }
        const mLoading = await measure(loadingHtml)
        const mLocked = await measure(lockedHtml)
        const mUnlocked = await measure(unlockedHtml)
        assert.equal(mLocked.row?.height, mLoading.row?.height, `${vp.name}: 0px height diff between loading and locked Voice in Talk`)
        assert.equal(mUnlocked.row?.height, mLoading.row?.height, `${vp.name}: 0px height diff between loading and unlocked Voice in Talk`)
        assert.equal(mLocked.barge?.top, mLoading.barge?.top, `${vp.name}: 0px vertical movement of row below Voice in Talk`)
        assert.equal(mUnlocked.barge?.top, mLoading.barge?.top, `${vp.name}: 0px vertical movement when unlocked`)
        assert.equal(mLocked.unlock?.height, mLocked.row?.height, `${vp.name}: Vault locked button matches full row height`)
        assert.ok((mLocked.talk?.right ?? 0) <= (mLocked.unlock?.left ?? -1), `${vp.name}: left trigger and right Vault locked button do not overlap`)
        if (vp.mobile) {
          assert.ok((mLocked.unlock?.height ?? 0) >= 44, `${vp.name}: Vault locked button >= 44px on phone (got ${mLocked.unlock?.height})`)
        }
        await page.close()
      }
    } finally {
      await browser.close()
    }
  }
})

test("batch 6 (orch21 985710): Apps H.264, Dictation, Speech output, Voice in Talk, and Phone calls handle failed reads with Try again and recover cleanly", async t => {
  const data = createDataStore({ principal: "person-1", persistence: null })
  const host = document.createElement("div")
  document.body.appendChild(host)
  const root = createRoot(host)
  t.after(async () => { await act(async () => root.unmount()); host.remove() })

  let h264Fail = true
  let dictationFail = true
  let voiceFail = true
  let talkFail = true
  let callsFail = true

  const nav = {
    ...neverNavigator,
    browserH264: {
      read: async () => { if (h264Fail) throw new Error("offline"); return false },
      write: async (_id: KernelId, on: boolean) => on,
    } satisfies KernelBrowserH264,
    requestKernel: async (_id: KernelId, request: Record<string, unknown>) => {
      if ("Voice" in request) {
        if (talkFail) throw new Error("offline")
        const op = (request.Voice as { command?: { op?: string } }).command?.op
        if (op === "status") return { Voice: { result: { event: "status", status: { configured: true, talk_live_voice: { mode: "off", provider: "openai", voice: null } } } } }
        return { Voice: { result: { event: "capabilities", providers: [{ id: "openai", display_name: "OpenAI", capabilities: ["duplex"], configured: true }] } } }
      }
      return {}
    },
    openViewLink: () => ({
      kernelId: k1,
      status: () => ({ state: "ready", protocol: 1090 }),
      onStatus: () => () => {},
      onEvent: () => () => {},
      send: async () => {
        if (callsFail) throw new Error("offline")
        return {
          Call: {
            result: {
              event: "status",
              status: {
                modem: { state: "no_modem" },
                open_calls: [],
                policy: { inbound_mode: "ask_owner", allowed_numbers: [], blocked_numbers: [], max_call_duration_secs: 600, quiet_hours: null },
              },
            },
          },
        }
      },
      close: async () => {},
    }),
  } as unknown as Navigator

  const dictation = {
    status: async () => {
      if (dictationFail) throw new Error("offline")
      return { configured: true, service: "openai", languages: ["en"], languagesChosen: true, autoDetect: false, model: { state: "missing" }, modelSizeBytes: 0, keyState: "saved" }
    },
  } as unknown as KernelDictation

  const voice = {
    status: async () => {
      if (voiceFail) throw new Error("offline")
      return { configured: true, service: "openai", localSupported: true, model: { state: "missing" }, modelSizeBytes: 0, keyState: "saved" }
    },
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
          <div data-test-apps><AppsSettings kernels={[selectedKernel]} host={undefined} navigator={nav} /></div>
          <div data-test-voice>
            <DictationSettings dictation={dictation} voice={voice} callNavigator={nav} voiceNavigator={nav} storage={storage} principal="person-1" vaults={emptyVaults} kernels={[selectedKernel]} focus={false} />
          </div>
        </SelectedMachineContext.Provider>
      </DataProvider>,
    )
    await new Promise(resolve => setTimeout(resolve, 40))
  })

  // Every failed setting shows a plain error with Try again and NEVER an unset value ("Off" / "Not set up").
  assert.ok(host.querySelector("[data-setting-error='browser-h264']"), "H.264 shows error on read failure")
  assert.ok(host.querySelector("input[data-setting='browser-h264']") === null, "H.264 never shows OFF switch on read failure")
  assert.ok(host.querySelector("[data-dictation-load-error]"), "Dictation shows error on read failure")
  assert.ok(host.querySelector("[data-voice-load-error]"), "Speech output shows error on read failure")
  assert.ok(host.querySelector("[data-talk-voice-load-error]"), "Voice in Talk shows error on read failure")
  assert.ok(host.querySelector("[data-calls-load-error]"), "Phone calls shows error on read failure")
  assert.doesNotMatch(host.textContent ?? "", /Not set up/, "failed reads must never render unset value text")

  // Recover via Try again on every row -> known values render cleanly.
  h264Fail = false
  dictationFail = false
  voiceFail = false
  talkFail = false
  callsFail = false

  await act(async () => {
    host.querySelector<HTMLButtonElement>("[data-action='retry-browser-h264']")!.click()
    host.querySelector<HTMLButtonElement>("[data-action='retry-dictation']")!.click()
    host.querySelector<HTMLButtonElement>("[data-action='retry-voice']")!.click()
    host.querySelector<HTMLButtonElement>("[data-action='retry-talk-voice']")!.click()
    host.querySelector<HTMLButtonElement>("[data-action='calls-retry']")!.click()
    await new Promise(resolve => setTimeout(resolve, 50))
  })

  assert.equal(host.querySelector<HTMLInputElement>("input[data-setting='browser-h264']")?.checked, false)
  assert.equal(host.querySelector("[data-dictation-service] .nav-row-count")?.textContent, "OpenAI")
  assert.equal(host.querySelector("[data-voice-service] .nav-row-count")?.textContent, "OpenAI")
  assert.equal(host.querySelector("[data-talk-voice] .nav-row-count")?.textContent, "Standard")
  assert.equal(host.querySelector("[data-calls-inbound-rule] .nav-row-count")?.textContent, "Ask me")
})

test("batch 6 (orch21 996752): later background refresh failures keep loaded Voice in Talk, Dictation, Speech output, and H.264 rows and choices usable", async t => {
  t.mock.timers.enable({ apis: ["setTimeout", "Date"] })
  const data = createDataStore({ principal: "person-1", persistence: null })
  const host = document.createElement("div")
  document.body.appendChild(host)
  const root = createRoot(host)
  t.after(async () => { await act(async () => root.unmount()); host.remove() })

  let failReads = false
  let h264Reads = 0, dictReads = 0, voiceReads = 0, talkReads = 0
  let h264Written: boolean | null = null

  const nav = {
    ...neverNavigator,
    browserH264: {
      read: async () => { h264Reads++; if (failReads) throw new Error("transient refresh error"); return true },
      write: async (_id: KernelId, on: boolean) => { h264Written = on; return on },
    } satisfies KernelBrowserH264,
    requestKernel: async (_id: KernelId, request: Record<string, unknown>) => {
      if ("Voice" in request) {
        const op = (request.Voice as { command?: { op?: string } }).command?.op
        if (op === "status") {
          talkReads++
          if (failReads) throw new Error("transient talk refresh error")
          return { Voice: { result: { event: "status", status: { configured: true, talk_live_voice: { mode: "auto", provider: "openai", voice: null } } } } }
        }
        if (op === "capabilities") {
          if (failReads) throw new Error("transient talk capabilities error")
          return { Voice: { result: { event: "capabilities", providers: [{ id: "openai", display_name: "OpenAI", capabilities: ["duplex"], configured: true }] } } }
        }
      }
      return {}
    },
  } as unknown as Navigator

  const dictation = {
    status: async () => {
      dictReads++
      if (failReads) throw new Error("transient dictation refresh error")
      return { configured: true, service: "openai", languages: ["en"], languagesChosen: true, autoDetect: false, model: { state: "missing" }, modelSizeBytes: 0, keyState: "saved" }
    },
  } as unknown as KernelDictation

  const voice = {
    status: async () => {
      voiceReads++
      if (failReads) throw new Error("transient voice refresh error")
      return { configured: true, service: "openai", localSupported: true, model: { state: "missing" }, modelSizeBytes: 0, keyState: "saved" }
    },
  } as unknown as KernelVoice

  const flush = async (ms: number) => {
    await act(async () => {
      t.mock.timers.tick(ms)
      for (let i = 0; i < 8; i++) await Promise.resolve()
    })
  }

  await act(async () => {
    root.render(
      <DataProvider store={data}>
        <SelectedMachineContext.Provider value={{ kernel: selectedKernel, select: () => {} }}>
          <div data-test-apps><AppsSettings kernels={[selectedKernel]} host={undefined} navigator={nav} /></div>
          <div data-test-voice>
            <DictationSettings dictation={dictation} voice={voice} callNavigator={nav} vaults={emptyVaults} kernels={[selectedKernel]} focus={false} />
          </div>
        </SelectedMachineContext.Provider>
      </DataProvider>,
    )
    for (let i = 0; i < 8; i++) await Promise.resolve()
  })

  // Confirm initial load succeeded on all four rows.
  assert.equal(host.querySelector<HTMLInputElement>("input[data-setting='browser-h264']")?.checked, true)
  assert.equal(host.querySelector("[data-dictation-service] .nav-row-count")?.textContent, "OpenAI")
  assert.equal(host.querySelector("[data-voice-service] .nav-row-count")?.textContent, "OpenAI")
  assert.equal(host.querySelector("[data-talk-voice] .nav-row-count")?.textContent, "Live")

  // Trigger a later failing background poll on all four rows.
  failReads = true
  await flush(6000)
  assert.ok(h264Reads >= 2 && dictReads >= 2 && voiceReads >= 2 && talkReads >= 2, "all four polls attempted a background refresh that failed")

  // Every loaded row, saved choice, and interactive control must stay visible and usable (no error row replacement).
  assert.ok(host.querySelector("[data-setting-error='browser-h264']") === null, "H.264 keeps loaded switch on refresh failure")
  assert.ok(host.querySelector("[data-dictation-load-error]") === null, "Dictation keeps loaded row on refresh failure")
  assert.ok(host.querySelector("[data-voice-load-error]") === null, "Speech output keeps loaded row on refresh failure")
  assert.ok(host.querySelector("[data-talk-voice-load-error]") === null, "Voice in Talk keeps loaded row on refresh failure")

  const talkBtn = host.querySelector<HTMLButtonElement>("[data-talk-voice]")
  const dictBtn = host.querySelector<HTMLButtonElement>("[data-dictation-service]")
  const voiceBtn = host.querySelector<HTMLButtonElement>("[data-voice-service]")
  const h264Switch = host.querySelector<HTMLInputElement>("input[data-setting='browser-h264']")
  assert.ok(talkBtn && !talkBtn.disabled, "Voice in Talk stays present and interactive after refresh failure")
  assert.ok(dictBtn && !dictBtn.disabled, "Dictation stays present and interactive after refresh failure")
  assert.ok(voiceBtn && !voiceBtn.disabled, "Speech output stays present and interactive after refresh failure")
  assert.ok(h264Switch && h264Switch.checked === true, "H.264 switch stays present and checked after refresh failure")
  assert.equal(talkBtn.querySelector(".nav-row-count")?.textContent, "Live")
  assert.equal(dictBtn.querySelector(".nav-row-count")?.textContent, "OpenAI")
  assert.equal(voiceBtn.querySelector(".nav-row-count")?.textContent, "OpenAI")

  // Controls remain usable: opening Voice in Talk menu shows choices, toggling H.264 writes cleanly.
  await act(async () => { talkBtn.click() })
  assert.ok(document.querySelector("[aria-label='Voice in Talk choices'] [data-choice='off']"), "Voice in Talk choice menu still opens after refresh failure")
  await act(async () => { talkBtn.click() })
  await act(async () => { h264Switch.click() })
  assert.equal(h264Written, false, "H.264 switch still writes user choice after refresh failure")
})

test("batch 6: Browser row keeps working Restart while loading and shows Running + Restart on signed-in-sites error (hung browser recovery)", async t => {
  const data = createDataStore({ principal: "person-1", persistence: null })
  const host = document.createElement("div")
  document.body.appendChild(host)
  const root = createRoot(host)
  t.after(async () => { await act(async () => root.unmount()); host.remove() })

  let restartCalls = 0
  const isRestartRequest = (request: unknown) =>
    typeof request === "object" && request !== null && "RestartKernelBrowser" in request
      || (typeof request === "object" && request !== null && "KernelBrowser" in request
        && (request as { KernelBrowser?: { command?: { op?: string } } }).KernelBrowser?.command?.op === "restart")
  const browserHost = {
    open: () => ({
      client: Promise.resolve({
        send: (request: unknown) => {
          if (isRestartRequest(request)) {
            restartCalls += 1
            return Promise.resolve({})
          }
          return new Promise(() => {})
        },
      }),
      close: async () => {},
    }),
  } as unknown as RoomBrowserHost

  await act(async () => {
    root.render(
      <DataProvider store={data}>
        <SelectedMachineContext.Provider value={{ kernel: selectedKernel, select: () => {} }}>
          <AppsSettings kernels={[selectedKernel]} host={browserHost} navigator={neverNavigator} />
        </SelectedMachineContext.Provider>
      </DataProvider>,
    )
  })

  // While sitesStatus === "loading", Restart is present and sends the browser restart request.
  const loadingBtn = host.querySelector<HTMLButtonElement>("[data-settings-app='browser'] [data-action='restart-browser']")
  assert.ok(loadingBtn && !loadingBtn.disabled, "Browser Restart button stays enabled while loading")
  assert.equal(loadingBtn.textContent, "Restart")
  await act(async () => {
    loadingBtn.click()
    await new Promise(resolve => setTimeout(resolve, 25))
  })
  assert.equal(restartCalls, 1, "clicking Restart while loading actually restarts a hung browser")

  // Re-mount cleanly to test sitesStatus === "error" with state === undefined.
  const hostErr = document.createElement("div")
  document.body.appendChild(hostErr)
  const rootErr = createRoot(hostErr)
  t.after(async () => { await act(async () => rootErr.unmount()); hostErr.remove() })

  let errRestartCalls = 0
  const errBrowserHost = {
    open: () => ({
      client: Promise.resolve({
        send: (request: unknown) => {
          if (isRestartRequest(request)) {
            errRestartCalls += 1
            return Promise.resolve({})
          }
          return Promise.reject(new Error("browser timed out"))
        },
      }),
      close: async () => {},
    }),
  } as unknown as RoomBrowserHost

  await act(async () => {
    rootErr.render(
      <DataProvider store={data}>
        <SelectedMachineContext.Provider value={{ kernel: selectedKernel, select: () => {} }}>
          <AppsSettings kernels={[selectedKernel]} host={errBrowserHost} navigator={neverNavigator} />
        </SelectedMachineContext.Provider>
      </DataProvider>,
    )
    await new Promise(resolve => setTimeout(resolve, 25))
  })

  assert.equal(hostErr.querySelector("[data-settings-app='browser'] [data-settings-app-state]")?.textContent, "Running", "Browser state reads Running on signed-in-sites error as on main")
  const errorBtn = hostErr.querySelector<HTMLButtonElement>("[data-settings-app='browser'] [data-action='restart-browser']")
  assert.ok(errorBtn && !errorBtn.disabled, "Browser Restart button stays enabled on signed-in-sites error")
  assert.equal(errorBtn.textContent, "Restart")
  await act(async () => {
    errorBtn.click()
    await new Promise(resolve => setTimeout(resolve, 25))
  })
  assert.equal(errRestartCalls, 1, "clicking Restart on signed-in-sites error actually restarts a hung browser")
})

test("batch 6: Voice in Talk hides cleanly on older kernels (kernelOutdated) while keeping Try again on transient read errors", async t => {
  const host = document.createElement("div")
  document.body.appendChild(host)
  const root = createRoot(host)
  t.after(async () => { await act(async () => root.unmount()); host.remove() })

  let mode: "outdated" | "transient" = "outdated"
  const nav = {
    ...neverNavigator,
    requestKernel: () => Promise.reject(
      mode === "outdated"
        ? Object.assign(new Error("unknown command"), { failure: "kernelOutdated" })
        : new Error("temporary read failure"),
    ),
  } as unknown as Navigator

  const { LiveVoiceRow } = await import("./live-voice-row.js")
  await act(async () => {
    root.render(
      <LiveVoiceRow
        scope="talk"
        label="Voice in Talk"
        failureMessage="Could not change voice in Talk."
        noteAttr="data-talk-voice-note"
        unlockAction="unlock-talk-voice-vault"
        navigator={nav}
        kernelId={k1}
      />,
    )
    await new Promise(resolve => setTimeout(resolve, 25))
  })
  assert.equal(host.querySelector("[data-talk-voice-load-error]") === null, true, "older kernel (kernelOutdated) must show nothing as on main")
  assert.equal(host.textContent, "", "older kernel renders empty LiveVoiceRow")

  mode = "transient"
  const host2 = document.createElement("div")
  document.body.appendChild(host2)
  const root2 = createRoot(host2)
  t.after(async () => { await act(async () => root2.unmount()); host2.remove() })
  await act(async () => {
    root2.render(
      <LiveVoiceRow
        scope="talk"
        label="Voice in Talk"
        failureMessage="Could not change voice in Talk."
        noteAttr="data-talk-voice-note"
        unlockAction="unlock-talk-voice-vault"
        navigator={nav}
        kernelId={k1}
      />,
    )
    await new Promise(resolve => setTimeout(resolve, 25))
  })
  assert.ok(host2.querySelector("[data-talk-voice-load-error]") !== null, "transient error still shows Could not load voice in Talk. + Try again")
  assert.ok(host2.querySelector("[data-action='retry-talk-voice']") !== null)
})
