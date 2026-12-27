// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Row 1600 (Priority 4): Settings > Browser signed-in sites and Settings > Voice call agent
// render cached data on Frame 1 when reopened without flashing loading placeholders.
import "../test-dom.js"
;(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"
import {
  createDataStore,
  createStore,
  decodeWindowResources,
  phoneStatusResource,
  type KernelId,
  type LaunchState,
  type Navigator,
  type PhoneStatus,
} from "@chariox/terminal-domain"
import type { RoomBrowserHost } from "@chariox/ui-web-platform/room-browser-host"
import { DataProvider } from "./data-context.js"
import { useBrowserSignedInSites, type BrowserSitesState } from "./use-browser-signed-in-sites.js"
import { useCallAgentSettings, type CallAgentSettingsModel } from "./use-call-agent-settings.js"

await decodeWindowResources()

const k1 = "k-1" as KernelId
const flush = () => act(async () => { await new Promise(done => setTimeout(done, 15)) })

test("row 1600: useBrowserSignedInSites renders cached signed-in sites immediately on reopen and preserves sign-out across unmount", async t => {
  let stallReads = false
  let sites = [{ site: "github.com", cookie_count: 3 }, { site: "mail.example", cookie_count: 2 }]
  let resolveSignOut!: (value: unknown) => void
  const host = {
    open(_id: KernelId) {
      return {
        client: Promise.resolve({
          send(req: Record<string, unknown>) {
            const cmd = (req.KernelBrowser as { command?: { op?: string; site?: string } } | undefined)?.command
            if (cmd?.op === "sign_out_site") {
              sites = sites.filter(item => item.site !== cmd.site)
              return new Promise(resolve => { resolveSignOut = resolve })
            }
            if (stallReads) return new Promise(() => {})
            return Promise.resolve({
              KernelBrowser: { result: { state: "ready", sites } },
            })
          },
        }),
        close: async () => {},
      }
    },
  } as unknown as RoomBrowserHost

  let latest: { byKernel: ReadonlyMap<KernelId, BrowserSitesState>; signOut: (id: KernelId, site: string) => Promise<boolean> } | null = null
  function Probe({ activeHost }: { readonly activeHost: RoomBrowserHost }) {
    const result = useBrowserSignedInSites(activeHost, [k1])
    latest = { byKernel: result.byKernel, signOut: result.signOut }
    return <div data-status={result.byKernel.get(k1)?.status ?? "none"} data-count={String(result.byKernel.get(k1)?.sites.length ?? 0)} />
  }

  const el = document.createElement("div")
  document.body.append(el)
  const root = createRoot(el)
  t.after(async () => { await act(async () => root.unmount()); el.remove() })

  // 1. Cold open loads 2 signed-in sites.
  await act(async () => root.render(<Probe activeHost={host} />))
  await flush()
  assert.equal(latest!.byKernel.get(k1)?.status, "ready")
  assert.equal(latest!.byKernel.get(k1)?.sites.length, 2)

  // 2. Unmount, stall subsequent reads, and reopen: cached sites must appear synchronously on Frame 1.
  await act(async () => root.render(<div />))
  stallReads = true
  await act(async () => root.render(<Probe activeHost={host} />))
  assert.equal(latest!.byKernel.get(k1)?.status, "ready", "warm reopen must show cached ready status immediately, not loading")
  assert.equal(latest!.byKernel.get(k1)?.sites.length, 2, "warm reopen must show cached sites immediately")

  // 3. Start sign-out, unmount Settings before kernel replies, then let kernel reply; reopening must show only 1 site.
  const pendingSignOut = latest!.signOut(k1, "github.com")
  await flush()
  await act(async () => root.render(<div />))
  await act(async () => {
    resolveSignOut({ KernelBrowser: { result: { state: "ready", sites } } })
    await pendingSignOut
  })
  await act(async () => root.render(<Probe activeHost={host} />))
  assert.equal(latest!.byKernel.get(k1)?.sites.length, 1, "reopening after background sign-out must not resurrect signed-out site")
  assert.equal(latest!.byKernel.get(k1)?.sites[0]?.site, "mail.example")

  // 4. A different RoomBrowserHost instance (new session) must NOT see the previous host's cached sites.
  const otherHost = {
    open: () => ({ client: Promise.resolve({ send: () => new Promise(() => {}) }), close: async () => {} }),
  } as unknown as RoomBrowserHost
  await act(async () => root.render(<Probe activeHost={otherHost} />))
  assert.notEqual(latest!.byKernel.get(k1)?.status, "ready", "separate host session must not inherit cached sites")
})

test("row 1600: useBrowserSignedInSites clears cache on DataStore.purge / settlePrincipal and drops late Account A sign-out replies on same host", async t => {
  const store = createDataStore({ principal: "user-a", persistence: null })
  let stallReads = false
  let resolveLateSignOut!: (value: unknown) => void
  const host = {
    open(_id: KernelId) {
      return {
        client: Promise.resolve({
          send(req: Record<string, unknown>) {
            const cmd = (req.KernelBrowser as { command?: { op?: string } } | undefined)?.command
            if (cmd?.op === "sign_out_site") return new Promise(resolve => { resolveLateSignOut = resolve })
            if (stallReads) return new Promise(() => {})
            return Promise.resolve({ KernelBrowser: { result: { state: "ready", sites: [{ site: "account-a.example", cookie_count: 2 }] } } })
          },
        }),
        close: async () => {},
      }
    },
  } as unknown as RoomBrowserHost

  let latest: { byKernel: ReadonlyMap<KernelId, BrowserSitesState>; signOut: (id: KernelId, site: string) => Promise<boolean> } | null = null
  function Probe() {
    const result = useBrowserSignedInSites(host, [k1])
    latest = { byKernel: result.byKernel, signOut: result.signOut }
    return <div data-status={result.byKernel.get(k1)?.status ?? "none"} />
  }

  const el = document.createElement("div")
  document.body.append(el)
  const root = createRoot(el)
  t.after(async () => { await act(async () => root.unmount()); el.remove() })

  await act(async () => root.render(<DataProvider store={store}><Probe /></DataProvider>))
  await flush()
  assert.equal(latest!.byKernel.get(k1)?.sites[0]?.site, "account-a.example")

  // Start sign-out under Account A, unmount, then purge + switch principal to Account B on the SAME host.
  const pendingSignOut = latest!.signOut(k1, "account-a.example")
  await flush()
  await act(async () => root.render(<DataProvider store={store}><div /></DataProvider>))
  stallReads = true
  await act(async () => { await store.purge() })
  await act(async () => { await store.settlePrincipal("user-b") })

  // Late Account A sign-out reply resolving after retirement must NOT repopulate cache.
  await act(async () => {
    resolveLateSignOut({ KernelBrowser: { result: { state: "ready", sites: [{ site: "account-a-leftover.example", cookie_count: 1 }] } } })
    await pendingSignOut
  })

  await act(async () => root.render(<DataProvider store={store}><Probe /></DataProvider>))
  assert.notEqual(latest!.byKernel.get(k1)?.status, "ready", "Account B must not inherit Account A's cached signed-in sites on same host")
})

test("row 1600: useCallAgentSettings seeds synchronously from DataStore on reopen and writes confirmed saves back", async t => {
  const store = createDataStore({ principal: "user-1", persistence: null })
  const launchStore = createStore<LaunchState>({ byKernel: {} })
  const initialStatus: PhoneStatus = {
    voice_capable: true,
    missed_count: 0,
    open_calls: [],
    policy: {
      inbound_mode: "ask_owner",
      allowed_numbers: [],
      blocked_numbers: [],
      max_call_duration_secs: 600,
      quiet_hours: null,
      call_agent: { provider: "codex", model: "gpt-5", account_id: "acc-1" },
    },
    call_agent: {
      provider: "codex",
      model: "gpt-5",
      account_id: "acc-1",
      availability: { state: "ready" },
    },
  }
  const savedStatus: PhoneStatus = {
    ...initialStatus,
    policy: {
      ...initialStatus.policy!,
      call_agent: { provider: "claude", model: "sonnet-4", account_id: "acc-2" },
    },
    call_agent: {
      provider: "claude",
      model: "sonnet-4",
      account_id: "acc-2",
      availability: { state: "ready" },
    },
  }

  let emitInitial = true
  const navigator = {
    launch: launchStore,
    watchKernelResource(_kernel: KernelId, _resource: unknown, _params: unknown, _options: unknown, onValue: (v: PhoneStatus) => void) {
      if (emitInitial) queueMicrotask(() => onValue(initialStatus))
      return () => {}
    },
    async requestKernel() {
      return { Call: { result: { event: "status", status: savedStatus } } }
    },
  } as unknown as Pick<Navigator, "launch" | "watchKernelResource" | "requestKernel">

  let model: CallAgentSettingsModel | null = null
  function Probe() {
    model = useCallAgentSettings(navigator, k1)
    return <div data-loaded={String(model.loaded)} data-provider={model.callAgent?.provider ?? ""} />
  }

  const el = document.createElement("div")
  document.body.append(el)
  const root = createRoot(el)
  t.after(async () => { await act(async () => root.unmount()); el.remove() })

  // 1. Cold open populates DataStore.
  await act(async () => root.render(<DataProvider store={store}><Probe /></DataProvider>))
  await flush()
  assert.equal(model!.loaded, true)
  assert.equal(model!.callAgent?.provider, "codex")
  assert.equal(store.view(phoneStatusResource, k1, undefined).state, "data", "feed value must populate DataStore")

  // 2. Save new call agent, unmount, stop feed emissions, and reopen: saved config must render immediately on Frame 1.
  await act(async () => { await model!.save({ provider: "claude", model: "sonnet-4", account_id: "acc-2" }) })
  await act(async () => root.render(<DataProvider store={store}><div /></DataProvider>))
  emitInitial = false
  await act(async () => root.render(<DataProvider store={store}><Probe /></DataProvider>))
  assert.equal(model!.loaded, true, "warm reopen must be loaded synchronously from DataStore")
  assert.equal(model!.callAgent?.provider, "claude", "warm reopen must show saved call agent immediately")
})
