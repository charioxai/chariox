// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "./test-dom.js"
;(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"
import {
  createDataStore,
  decodeWindowResources,
  messagesStatusResource,
  type ClientStorage,
  type KernelAccessGrantsService,
  type KernelId,
  type KernelRequest,
  type KernelUsageLimitResume,
  type KernelsState,
  type Navigator,
  type OutlineKernel,
  type UsageLimitResume,
} from "@chariox/terminal-domain"

import { AgentTextsSetting } from "./agent-texts-setting.js"
import { ActionNoticeProvider, DataProvider } from "./data/data-context.js"
import { useUsageLimitResume } from "./data/use-usage-limit-resume.js"
import { loaderDelayMs } from "./programs/files/delayed-loading-mark.js"
import { CallVoiceRow } from "./programs/phone/call-voice-row.js"
import { SelectedMachineContext } from "./selected-machine.js"
import { SettingsAddresses } from "./settings-addresses.js"
import { SettingsAgentAccess } from "./settings-agent-access.js"
import { AppsSettings } from "./settings-apps.js"
import SettingsNotificationsPage from "./settings-notifications.js"
import { settingsWindowStyles } from "./settings-window-styles.js"
import { captureUiErrors } from "./test-ui-errors.js"
import { VoiceCallsSettings } from "./voice-calls-settings.js"

await decodeWindowResources()

const k1 = "k-next-draft" as KernelId
const flush = (ms = 25) => act(async () => { await new Promise(done => setTimeout(done, ms)) })

function storeOf<T>(initial: T) {
  let value = initial
  const listeners = new Set<() => void>()
  return {
    get: () => value,
    subscribe: (fn: () => void) => { listeners.add(fn); return () => { listeners.delete(fn) } },
    set(next: T) { value = next; for (const fn of listeners) fn() },
  }
}

const memoryStorage = (): ClientStorage => {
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

test("SettingsAgentAccess surfaces cold read failure (offline or refusal) with Try again and recovers cleanly", async t => {
  const store = createDataStore({ principal: "user-access", persistence: null })
  let failKind: "offline" | "refusal" | "none" = "offline"
  let calls = 0
  const service: KernelAccessGrantsService = {
    async list() {
      calls += 1
      if (failKind === "offline") throw new Error("request timed out")
      if (failKind === "refusal") throw new Error("access denied by kernel (code=permission_denied)")
      return []
    },
    async revoke() {},
  }
  const kernel: OutlineKernel = {
    id: k1,
    name: "Studio",
    connectivity: { state: "connected", protocol: 1138 },
    availability: { listed: true, shown: true, machineUp: true },
    projects: [],
    rooms: [],
  } as unknown as OutlineKernel

  const host = document.createElement("div")
  document.body.append(host)
  const root = createRoot(host)
  t.after(async () => { store.close(); await act(async () => root.unmount()); host.remove() })

  await act(async () => root.render(
    <DataProvider store={store}>
      <SettingsAgentAccess kernels={[kernel]} access={service} pollMs={0} />
    </DataProvider>,
  ))
  await flush()

  const errBox = host.querySelector("[data-agent-access-error='true']")
  const retryBtn = host.querySelector<HTMLButtonElement>("[data-action='agent-access-retry']")
  assert.ok(errBox, "Cold timeout/offline read failure must surface an error instead of loading forever")
  assert.equal(host.querySelector("[data-agent-access-loading]"), null, "Loading row clears when cold read fails")
  assert.ok(retryBtn && retryBtn.textContent?.trim() === "Try again", "Failed read offers Try again")

  failKind = "none"
  const beforeRetry = calls
  await act(async () => { retryBtn.click() })
  await flush()
  assert.ok(calls > beforeRetry, "Try again retries listing external agent access")
  assert.equal(host.querySelector("[data-agent-access-error='true']"), null, "Error clears after recovery")
  assert.ok(host.querySelector("[data-agent-access-empty]"), "Settled empty state appears after recovery")
})

test("SettingsNotificationsPage never says 'Connect a machine' while directory loads, fails, or a machine is connected/connecting/needs-update", async t => {
  const dir = storeOf<{ state: "loading" | "ready" | "failed"; reason?: string }>({ state: "loading" })
  let refreshCount = 0
  const navigator = {
    directoryPhase: dir,
    kernels: storeOf({ order: [], byId: {} } as unknown as KernelsState),
    refreshDirectory: async () => { refreshCount += 1 },
  } as unknown as Navigator
  const store = createDataStore({ principal: "owner-notif", persistence: null })
  const host = document.createElement("div")
  document.body.append(host)
  const root = createRoot(host)
  t.after(async () => { store.close(); await act(async () => root.unmount()); host.remove() })

  const renderWith = (kernels: readonly OutlineKernel[]) => act(async () => {
    root.render(
      <DataProvider store={store}>
        <SettingsNotificationsPage navigator={navigator} kernels={kernels} storage={memoryStorage()} principal="owner-notif" />
      </DataProvider>,
    )
  })

  // 1. Directory loading
  await renderWith([])
  assert.doesNotMatch(host.textContent ?? "", /Connect a machine to manage App notifications/)
  assert.ok(host.querySelector("[data-notifications-loading='true'][data-deferred-loading='true']"))

  // 2. Directory failed
  await act(async () => { dir.set({ state: "failed", reason: "offline" }) })
  assert.doesNotMatch(host.textContent ?? "", /Connect a machine to manage App notifications/)
  const retry = host.querySelector<HTMLButtonElement>("[data-action='notifications-retry']")
  assert.ok(retry && retry.textContent?.trim() === "Try again")
  await act(async () => { retry.click() })
  assert.equal(refreshCount, 1)

  // 3. Directory ready, machine connecting (listed: false) -> loading, NOT "Connect a machine"
  await act(async () => { dir.set({ state: "ready" }) })
  const connectingKernel = {
    id: "k-conn" as KernelId,
    name: "Studio",
    shared: false,
    connectivity: { state: "connecting" },
    availability: { listed: false, shown: true, machineUp: true },
  } as unknown as OutlineKernel
  await renderWith([connectingKernel])
  assert.doesNotMatch(host.textContent ?? "", /Connect a machine to manage App notifications/)
  assert.ok(host.querySelector("[data-notifications-loading='true'][data-deferred-loading='true']"))

  // 4. Machine connected (even with listed: false) -> shows Apps, NEVER "Connect a machine"
  const connectedUnlisted = {
    id: "k-unlisted" as KernelId,
    name: "Studio",
    shared: false,
    connectivity: { state: "connected", protocol: 1138 },
    availability: { listed: false, shown: true, machineUp: true },
  } as unknown as OutlineKernel
  await renderWith([connectedUnlisted])
  assert.doesNotMatch(host.textContent ?? "", /Connect a machine to manage App notifications/)
  assert.ok(host.querySelector("[data-app-rule-row]"), "Connected machine surfaces App notification rows")

  // 5. Machine needs-update -> update copy, NOT "Connect a machine"
  const outdatedKernel = {
    id: "k-old" as KernelId,
    name: "Old box",
    shared: false,
    connectivity: { state: "needs-update", protocol: 900 },
    availability: { listed: false, shown: true, machineUp: true },
  } as unknown as OutlineKernel
  await renderWith([outdatedKernel])
  assert.doesNotMatch(host.textContent ?? "", /Connect a machine to manage App notifications/)
  assert.match(host.textContent ?? "", /Update Chariox/)

  // 6. Truly zero machines when directory is ready -> shows Connect a machine
  await renderWith([])
  assert.match(host.textContent ?? "", /Connect a machine to manage App notifications/)
})

test("AgentTextsSetting keeps its Send texts row mounted on SMS-capable machines while loading, surfaces failed read with Try again, and stays hidden when unsupported", async t => {
  const store = createDataStore({ principal: "owner-texts", persistence: null })
  store.put(messagesStatusResource, k1, undefined, {
    sms_capable: true,
    modem_name: "Modem",
    unread_count: 0,
    threads_revision: 1,
    rules: { default_rule: { mode: "off", instruction: "" }, contact_rules: [] },
  })

  let mode: "hang" | "fail" | "ok" | "not_found" = "hang"
  const navigator = {
    watchKernelResource: () => () => {},
    requestKernel: async () => {
      if (mode === "hang") return new Promise(() => {})
      if (mode === "fail") throw new Error("machine unreachable")
      if (mode === "not_found") return { AppRequestFailed: { code: "not_found" } }
      return {
        AppAgentRules: {
          installation_id: "chariox:texts",
          groups: [{ id: "send", name: "Send texts", does: "change", labels: ["reaches_people"], start: "allow", value: "ask" }],
          exceptions: [],
        },
      }
    },
  } as unknown as Navigator

  const host = document.createElement("div")
  document.body.append(host)
  const root = createRoot(host)
  t.after(async () => { store.close(); await act(async () => root.unmount()); host.remove() })

  // 1. Pending on SMS-capable machine: section + ChoiceRow stay mounted (no late pop-in, quiet at t=0, calm Loading… when slow).
  await act(async () => root.render(
    <DataProvider store={store}>
      <AgentTextsSetting navigator={navigator} kernelId={k1} />
    </DataProvider>,
  ))
  const rowBtn = host.querySelector<HTMLButtonElement>("[data-agent-texts] [aria-haspopup='menu']")
  assert.ok(rowBtn, "Send texts ChoiceRow stays mounted while agent_texts is loading on SMS-capable machine")
  assert.equal(rowBtn.getAttribute("data-setting-loading"), "true")
  assert.equal(rowBtn.disabled, true)
  assert.doesNotMatch(host.textContent ?? "", /Loading|Allow|Ask|Off|without asking|tap Send|cannot send/)

  await flush(loaderDelayMs + 50)
  assert.match(rowBtn.textContent ?? "", /Loading…/)

  // 2. Failed read: plain error + Try again, recovers to "ask".
  const failStore = createDataStore({ principal: "owner-texts-2", persistence: null })
  failStore.put(messagesStatusResource, k1, undefined, {
    sms_capable: true,
    modem_name: "Modem",
    unread_count: 0,
    threads_revision: 1,
    rules: { default_rule: { mode: "off", instruction: "" }, contact_rules: [] },
  })
  mode = "fail"
  await act(async () => root.render(
    <DataProvider store={failStore}>
      <AgentTextsSetting navigator={navigator} kernelId={k1} />
    </DataProvider>,
  ))
  await flush()
  const retry = host.querySelector<HTMLButtonElement>("[data-action='retry-agent-texts']")
  assert.ok(retry && retry.textContent?.trim() === "Try again", "Failed read shows Try again")

  mode = "ok"
  await act(async () => { retry.click() })
  await flush()
  assert.equal(host.querySelector("[data-agent-texts] [aria-haspopup='menu']")?.getAttribute("data-value"), "ask")

  // 3. Older kernel returning not_found stays hidden.
  const oldStore = createDataStore({ principal: "owner-texts-3", persistence: null })
  oldStore.put(messagesStatusResource, k1, undefined, {
    sms_capable: true,
    modem_name: "Modem",
    unread_count: 0,
    threads_revision: 1,
    rules: { default_rule: { mode: "off", instruction: "" }, contact_rules: [] },
  })
  mode = "not_found"
  await act(async () => root.render(
    <DataProvider store={oldStore}>
      <AgentTextsSetting navigator={navigator} kernelId={k1} />
    </DataProvider>,
  ))
  await flush()
  assert.equal(host.querySelector("[data-agent-texts]"), null)
  failStore.close()
  oldStore.close()
})

test("useUsageLimitResume reports readError on failed cold read and recovers cleanly via retryRead", async t => {
  const store = createDataStore({ principal: "owner-ulr", persistence: null })
  let fail = true
  let reads = 0
  const service: KernelUsageLimitResume = {
    async read(): Promise<UsageLimitResume> {
      reads += 1
      if (fail) throw new Error("timeout")
      return "automatic"
    },
    async write() { return "automatic" },
  }

  let latest: ReturnType<typeof useUsageLimitResume> & { readonly readError?: boolean; readonly retryRead?: () => void } = {} as never
  function Probe() {
    latest = useUsageLimitResume(service, k1) as typeof latest
    return null
  }
  const host = document.createElement("div")
  document.body.append(host)
  const root = createRoot(host)
  t.after(async () => { store.close(); await act(async () => root.unmount()); host.remove() })

  await act(async () => root.render(<DataProvider store={store}><Probe /></DataProvider>))
  await flush()
  assert.equal(latest.value, null)
  assert.equal(latest.readError, true, "Failed cold read must surface readError=true")
  assert.equal(typeof latest.retryRead, "function", "Must expose retryRead()")

  fail = false
  const before = reads
  await act(async () => { latest.retryRead!() })
  await flush()
  assert.ok(reads > before, "retryRead triggers a fresh read")
  assert.equal(latest.readError, false)
  assert.equal(latest.value, "automatic")
})

test("Settings > Apps Browser shows Loading… once beside Restart and never duplicates Loading… under the Browser name", async t => {
  const store = createDataStore({ principal: "owner-apps-dedupe", persistence: null })
  const kernel: OutlineKernel = {
    id: k1,
    name: "OnePlus 6",
    shared: false,
    connectivity: { state: "connected", protocol: 1138 },
    availability: { listed: true, shown: true, machineUp: true },
    capabilities: { browser: true },
    projects: [],
    rooms: [],
  } as unknown as OutlineKernel
  const browserHost = {
    open: () => ({
      client: Promise.resolve({ send: () => new Promise(() => {}) }),
      close: async () => {},
    }),
    restart: () => new Promise(() => {}),
  } as unknown as Parameters<typeof AppsSettings>[0]["host"]
  const host = document.createElement("div")
  document.body.append(host)
  const root = createRoot(host)
  t.after(async () => { store.close(); await act(async () => root.unmount()); host.remove() })

  await act(async () => root.render(
    <DataProvider store={store}>
      <SelectedMachineContext.Provider value={{ kernel, select: () => {} }}>
        <AppsSettings kernels={[kernel]} host={browserHost} />
      </SelectedMachineContext.Provider>
    </DataProvider>,
  ))
  await flush(loaderDelayMs + 50)

  const browserRowState = host.querySelector("[data-settings-app='browser'] [data-settings-app-state]")?.textContent
  const sitesLoadingText = host.querySelector("[data-signed-in-sites-loading]")?.textContent
  assert.equal(browserRowState, "Loading…", "Browser row shows one calm Loading… beside Restart when slow")
  assert.equal(sitesLoadingText, "\u00a0", "Signed-in sites slot under Browser name must stay blank without a second Loading…")
})

test("Row 3243: CallVoiceRow keeps notes inside the opened choice menu and offers one-tap Vault unlock without shifting System prompt", async t => {
  let unlocked = true
  let keyed = false
  let failOnce = false
  let vaultOpened = 0
  const navigator = {
    requestKernel: async (_: unknown, request: KernelRequest) => {
      if ("Voice" in request) {
        const op = (request.Voice as { command: { op: string } }).command.op
        if (failOnce) throw new Error("request timed out")
        if (op === "status") {
          return { Voice: { result: { event: "status", status: { configured: true, live_voice: { mode: "auto", provider: "openai", voice: "marin" } } } } }
        }
        return { Voice: { result: { event: "capabilities", providers: [{ id: "openai", display_name: "OpenAI", capabilities: ["listen", "speak", "duplex"], configured: keyed }] } } }
      }
      if ("GetCredentialVaultStatus" in request) {
        return { CredentialVaultStatus: { status: { unlocked, path: "/vault", awaiting_passphrase: false } } }
      }
      return { Call: { result: { event: "history", calls: [] } } }
    },
  } as unknown as Parameters<typeof CallVoiceRow>[0]["navigator"]

  const host = document.createElement("div")
  document.body.append(host)
  const root = createRoot(host)
  t.after(async () => { await act(async () => root.unmount()); host.remove() })

  // 1. Missing API key: row stays compact (no below-row note pushing System prompt down), full note lives in opened menu.
  await act(async () => root.render(
    <ActionNoticeProvider notify={() => {}}>
      <CallVoiceRow navigator={navigator} kernelId={k1} machineName="Phone" openVault={() => { vaultOpened += 1 }} openCalls={0} />
    </ActionNoticeProvider>,
  ))
  await flush(40)
  const rowBtn = host.querySelector<HTMLButtonElement>("[data-call-agent-voice]")
  assert.ok(rowBtn, `Agent voice in calls row is mounted (html=${host.innerHTML.slice(0, 200)})`)
  assert.equal(rowBtn.querySelector(".nav-row-count")?.textContent, "Live (no API key)")
  assert.equal(host.querySelector("[data-call-agent-voice-note]")?.textContent ?? null, null, "Must not insert a below-row paragraph that pushes System prompt down")
  await act(async () => { rowBtn.click() })
  const menuNote = document.querySelector("[data-call-agent-voice-note]")
  assert.equal(menuNote?.textContent, "Standard is used until your OpenAI API key is saved.")
  await act(async () => { document.dispatchEvent(new window.KeyboardEvent("keydown", { key: "Escape", bubbles: true })) })

  // 2. Locked Vault: one-tap right-side split button opens Vault without below-row paragraph.
  unlocked = false
  await act(async () => root.render(
    <ActionNoticeProvider notify={() => {}}>
      <CallVoiceRow key="locked" navigator={navigator} kernelId={k1} machineName="Phone" openVault={() => { vaultOpened += 1 }} openCalls={0} />
    </ActionNoticeProvider>,
  ))
  await flush()
  assert.equal(host.querySelector("[data-call-agent-voice-note]")?.textContent ?? null, null, "Locked Vault must not add a below-row paragraph")
  const unlockBtn = host.querySelector<HTMLButtonElement>("[data-action='unlock-call-voice-vault']")
  assert.ok(unlockBtn, "Locked Vault shows one-tap unlock action button on the row")
  await act(async () => { unlockBtn.click() })
  assert.equal(vaultOpened, 1)

  // 3. Transient cold failure on a fresh kernel/navigator: surfaces plain error + Try again instead of vanishing.
  failOnce = true
  unlocked = true
  keyed = true
  const coldFailNav = { requestKernel: navigator.requestKernel } as unknown as Parameters<typeof CallVoiceRow>[0]["navigator"]
  await act(async () => root.render(
    <ActionNoticeProvider notify={() => {}}>
      <CallVoiceRow key="fail" navigator={coldFailNav} kernelId={"k-call-cold" as KernelId} machineName="Phone" openVault={() => {}} openCalls={0} />
    </ActionNoticeProvider>,
  ))
  await flush(40)
  const retryBtn = host.querySelector<HTMLButtonElement>("[data-action='retry-call-voice']")
  assert.ok(retryBtn && retryBtn.textContent?.trim() === "Try again", "Transient cold read failure surfaces Try again")
  failOnce = false
  await act(async () => { retryBtn.click() })
  await flush(40)
  assert.equal(host.querySelector("[data-call-agent-voice] .nav-row-count")?.textContent, "Live")
})

test("SettingsAddresses surfaces cold read failure with Try again and recovers cleanly while keeping warm rows on background failure", async t => {
  const store = createDataStore({ principal: "owner-addr", persistence: null })
  let shouldFail = true
  let listCalls = 0
  const navigator = {
    requestKernel: async (_: unknown, request: KernelRequest) => {
      if ("ListSessions" in request) {
        listCalls += 1
        if (shouldFail) throw new Error("request timed out")
        return {
          SessionsListed: {
            sessions: [{
              id: "room-a",
              alias: "Build",
              agents: [{ id: "a1", alias: "builder" }],
              agent_triggers: [{ id: "t-1", agent_id: "a1", enabled: true, source: { kind: "http", route: "/hook", methods: ["POST"], port: 32001 } }],
            }],
          },
        }
      }
      return {}
    },
    roomNotice: { update: () => {} },
  } as unknown as Navigator

  const host = document.createElement("div")
  document.body.append(host)
  const root = createRoot(host)
  t.after(async () => { store.close(); await act(async () => root.unmount()); host.remove() })

  await act(async () => root.render(
    <DataProvider store={store}>
      <SettingsAddresses navigator={navigator} kernelId={k1} />
    </DataProvider>,
  ))
  await flush()

  const errRow = host.querySelector("[data-addresses-load-error]")
  const retryBtn = host.querySelector<HTMLButtonElement>("[data-action='retry-addresses']")
  assert.ok(errRow, "Cold read failure must surface plain error instead of spinning forever")
  assert.equal(host.querySelector("[data-loading-mark]"), null, "Spinner clears on cold read failure")
  assert.ok(retryBtn && retryBtn.textContent?.trim() === "Try again")

  shouldFail = false
  const beforeRetry = listCalls
  await act(async () => { retryBtn.click() })
  await flush()
  assert.ok(listCalls > beforeRetry, "Try again triggers a fresh ListSessions read")
  assert.equal(host.querySelector("[data-addresses-load-error]")?.textContent ?? null, null)
  assert.equal(host.querySelectorAll("[data-kernel-address]").length, 1, "Address row renders after recovery")
})

test("Voice error rule collapse, phone settings copy without redundant reopen hint, and Apps loading slot alignment", async t => {
  assert.match(
    settingsWindowStyles,
    /\[data-dictation-settings\] \.status-row \+ \.settings-window-rule\s*\{\s*display:\s*none;\s*\}/,
    "Voice hides redundant <hr> directly below a .status-row error border",
  )
  assert.match(
    settingsWindowStyles,
    /\[data-settings-apps\] :is\(\.device-switch-row, \.nav-row-compact\)\s*\{\s*padding-inline:\s*0;\s*\}/,
    "Apps switch and choice rows align flush with Browser row edges",
  )
  assert.match(
    settingsWindowStyles,
    /\.settings-window :is\(\[data-addresses-load-error\], \[data-agent-texts-error\]\)\.status-row\s*\{\s*padding-inline:\s*0;\s*\}/,
    "Addresses and Send texts cold-error status rows align flush left under their heading at desktop width",
  )
  assert.match(
    settingsWindowStyles,
    /\.terminal-os \.setting-pending-slot\s*\{[^}]*display:\s*inline-grid;[^}]*justify-items:\s*end;/,
    "Pending switch slot places Loading… right-aligned in the switch slot instead of floating left of an invisible switch",
  )

  const host = document.createElement("div")
  document.body.append(host)
  const root = createRoot(host)
  t.after(async () => { await act(async () => root.unmount()); host.remove() })

  const failingCallsNav = {
    requestKernel: () => Promise.reject(new Error("timeout")),
  } as unknown as Parameters<typeof VoiceCallsSettings>[0]["voiceNavigator"]
  const kernel = { id: k1, name: "Phone", shared: false, connectivity: { state: "connected", protocol: 1138 } } as unknown as OutlineKernel
  await act(async () => root.render(<VoiceCallsSettings voiceNavigator={failingCallsNav} kernel={kernel} />))
  await flush(40)
  const errRow = host.querySelector("[data-calls-load-error]")
  assert.ok(errRow, "Phone calls load failure renders error row")
  assert.match(errRow.textContent ?? "", /Could not load phone settings\. Check the machine connection\./)
  assert.doesNotMatch(errRow.textContent ?? "", /reopen Voice/i, "Try again button already retries in place; do not tell the person to reopen Voice")
  assert.ok(errRow.querySelector("[data-action='calls-retry']"), "Try again button is present")
})
