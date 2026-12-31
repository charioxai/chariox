// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Warm-cache Slice 2: Settings > Browser signed-in sites and Settings > Voice call agent
// render cached data on Frame 1 when reopened without flashing loading placeholders,
// and satisfy all six isolation, quiet-refresh, offline, and memory-only invariants.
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
  deviceLockResource,
  phoneStatusResource,
  type DeviceLockState,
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
const k2 = "k-2" as KernelId
const flush = () => act(async () => { await new Promise(done => setTimeout(done, 15)) })

const lockOf = (locked: boolean): DeviceLockState => ({
  pin_configured: true,
  locked,
  chariox_locked: locked,
  shell_locked: false,
  screen_blanked: false,
  auto_lock_secs: 300,
  failed_attempts: 0,
  retry_after_ms: 0,
  enforced_for_client: true,
})

test("warm-cache slice 2: useBrowserSignedInSites renders cached sites on frame 1, preserves sign-out across unmount, isolates lock/sign-out/machine switch, handles already-gone sites quietly, holds reorder on pointerdown, and stays readable stale offline", async t => {
  const store = createDataStore({ principal: "user-a", persistence: null })
  let stallReads = false
  let failReads = false
  let alreadyGoneSignOut = false
  let sites = [{ site: "github.com", cookie_count: 3 }, { site: "mail.example", cookie_count: 2 }]
  let resolveSignOut!: (value: unknown) => void
  const host = {
    open(id: KernelId) {
      return {
        client: Promise.resolve({
          send(req: Record<string, unknown>) {
            const cmd = (req.KernelBrowser as { command?: { op?: string; site?: string } } | undefined)?.command
            if (cmd?.op === "sign_out_site") {
              if (alreadyGoneSignOut) return Promise.reject(new Error("Site not found — already signed out"))
              sites = sites.filter(item => item.site !== cmd.site)
              return new Promise(resolve => { resolveSignOut = resolve })
            }
            if (id === k2) return new Promise(() => {})
            if (failReads) return Promise.reject(new Error("Machine offline"))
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

  let latest: ReturnType<typeof useBrowserSignedInSites> | null = null
  let peer: ReturnType<typeof useBrowserSignedInSites> | null = null
  function Probe({ activeHost, ids = [k1] }: { readonly activeHost: RoomBrowserHost; readonly ids?: readonly KernelId[] }) {
    const result = useBrowserSignedInSites(activeHost, ids)
    latest = result
    return <div data-status={result.byKernel.get(ids[0]!)?.status ?? "none"} data-count={String(result.byKernel.get(ids[0]!)?.sites.length ?? 0)} />
  }
  function PeerProbe({ activeHost }: { readonly activeHost: RoomBrowserHost }) {
    peer = useBrowserSignedInSites(activeHost, [k1])
    return null
  }

  const el = document.createElement("div")
  document.body.append(el)
  const root = createRoot(el)
  t.after(async () => { store.close(); await act(async () => root.unmount()); el.remove() })

  // 1. Cold open loads 2 signed-in sites.
  await act(async () => root.render(<DataProvider store={store}><Probe activeHost={host} /></DataProvider>))
  await flush()
  assert.equal(latest!.byKernel.get(k1)?.status, "ready")
  assert.deepEqual(latest!.byKernel.get(k1)?.sites.map(s => s.site), ["github.com", "mail.example"])

  // 2. Unmount, stall subsequent reads, and reopen: cached sites appear synchronously on Frame 1.
  await act(async () => root.render(<DataProvider store={store}><div /></DataProvider>))
  stallReads = true
  await act(async () => root.render(<DataProvider store={store}><Probe activeHost={host} /></DataProvider>))
  assert.equal(latest!.byKernel.get(k1)?.status, "ready", "warm reopen paints cached ready status on frame 1")
  assert.deepEqual(latest!.byKernel.get(k1)?.sites.map(s => s.site), ["github.com", "mail.example"])

  // 3. Condition 3: pointer down freezes order during quiet refresh; pointer up applies cleanly.
  await act(async () => root.render(<DataProvider store={store}><Probe activeHost={host} /><PeerProbe activeHost={host} /></DataProvider>))
  stallReads = false
  sites = [{ site: "mail.example", cookie_count: 2 }, { site: "github.com", cookie_count: 3 }]
  await act(async () => { latest!.holdReorder(true) })
  // Quiet push from peer refresh while pointer is down on Probe must NOT jump Probe's order until pointer lifts.
  await act(async () => { await peer!.refresh(k1) })
  assert.deepEqual(latest!.byKernel.get(k1)?.sites.map(s => s.site), ["github.com", "mail.example"], "order stays frozen while pointer is down")
  await act(async () => { latest!.holdReorder(false) })
  assert.deepEqual(latest!.byKernel.get(k1)?.sites.map(s => s.site), ["mail.example", "github.com"], "reordered list applies smoothly after pointer lifts")
  await act(async () => root.render(<DataProvider store={store}><Probe activeHost={host} /></DataProvider>))

  // 4. Condition 2a: sign-out completes across unmount without resurrecting signed-out site.
  const pendingSignOut = latest!.signOut(k1, "github.com")
  await flush()
  await act(async () => root.render(<DataProvider store={store}><div /></DataProvider>))
  await act(async () => {
    resolveSignOut({ KernelBrowser: { result: { state: "ready", sites } } })
    await pendingSignOut
  })
  stallReads = true
  await act(async () => root.render(<DataProvider store={store}><Probe activeHost={host} /></DataProvider>))
  assert.deepEqual(latest!.byKernel.get(k1)?.sites.map(s => s.site), ["mail.example"])

  // 5. Condition 2b: signing out a site already signed out elsewhere evicts quietly with NO error!
  alreadyGoneSignOut = true
  let threw = false
  await act(async () => {
    try {
      await latest!.signOut(k1, "mail.example")
    } catch {
      threw = true
    }
  })
  assert.equal(threw, false, "already-signed-out site must not throw an error in the person's face")
  assert.deepEqual(latest!.byKernel.get(k1)?.sites, [], "already-signed-out site is evicted quietly")
  alreadyGoneSignOut = false

  // Re-populate one site for offline / lock / machine-switch / sign-out checks.
  sites = [{ site: "docs.example", cookie_count: 1 }]
  stallReads = false
  await act(async () => { await latest!.refresh(k1) })
  assert.deepEqual(latest!.byKernel.get(k1)?.sites.map(s => s.site), ["docs.example"])

  // 6. Condition 4: offline refresh keeps known list readable and marks it stale.
  failReads = true
  await act(async () => { await latest!.refresh(k1) })
  assert.equal(latest!.byKernel.get(k1)?.status, "ready", "offline keeps known sites readable")
  assert.equal(latest!.byKernel.get(k1)?.stale, true, "offline marks cached sites stale")
  assert.deepEqual(latest!.byKernel.get(k1)?.sites.map(s => s.site), ["docs.example"])
  failReads = false

  // 7. Condition 1a: switching machine never flashes k1's sites for k2.
  await act(async () => root.render(<DataProvider store={store}><Probe activeHost={host} ids={[k2]} /></DataProvider>))
  assert.equal(latest!.byKernel.get(k1), undefined)
  assert.notEqual(latest!.byKernel.get(k2)?.status, "ready", "machine switch never flashes previous machine's sites")

  // 8. Condition 1b: screen lock hides cached sites synchronously.
  stallReads = true
  await act(async () => root.render(<DataProvider store={store}><Probe activeHost={host} ids={[k1]} /></DataProvider>))
  assert.deepEqual(latest!.byKernel.get(k1)?.sites.map(s => s.site), ["docs.example"])
  await act(async () => { store.put(deviceLockResource, k1, undefined, lockOf(true)) })
  assert.equal(latest!.byKernel.get(k1), undefined, "screen lock hides cached sites synchronously")
  await act(async () => { store.put(deviceLockResource, k1, undefined, lockOf(false)) })
  assert.deepEqual(latest!.byKernel.get(k1)?.sites.map(s => s.site), ["docs.example"])

  // 9. Condition 1c: sign-out/purge + principal switch clears cache synchronously on the SAME host.
  await act(async () => { await store.purge() })
  assert.equal(latest!.byKernel.size, 0, "sign-out/purge clears cached sites synchronously")
  await act(async () => { await store.settlePrincipal("user-b") })
  await act(async () => root.render(<DataProvider store={store}><div /></DataProvider>))
  await act(async () => root.render(<DataProvider store={store}><Probe activeHost={host} ids={[k1]} /></DataProvider>))
  assert.notEqual(latest!.byKernel.get(k1)?.status, "ready", "Account B must not inherit Account A's cached signed-in sites on same host")
  stallReads = false
  sites = [{ site: "user-b.example", cookie_count: 1 }]
  await act(async () => { await latest!.refresh(k1) })
  assert.deepEqual(latest!.byKernel.get(k1)?.sites.map(s => s.site), ["user-b.example"])

  // 10. Direct principal switch (user-b -> user-c without intermediate sign-out): clears user-b immediately AND resumes reads for user-c!
  sites = [{ site: "user-c.example", cookie_count: 1 }]
  stallReads = true
  await act(async () => { await store.settlePrincipal("user-c") })
  assert.notEqual(latest!.byKernel.get(k1)?.status, "ready", "direct principal switch clears previous principal's sites immediately")
  assert.deepEqual(latest!.byKernel.get(k1)?.sites ?? [], [], "direct principal switch leaves zero previous-principal sites")
  stallReads = false
  await act(async () => { await latest!.refresh(k1) })
  assert.deepEqual(latest!.byKernel.get(k1)?.sites.map(s => s.site), ["user-c.example"], "direct principal switch resumes reads for replacement principal")
})

test("warm-cache slice 2: useCallAgentSettings seeds from DataStore on frame 1, writes saves back, and isolates lock/sign-out/machine switch", async t => {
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
  const current = (): CallAgentSettingsModel => model!
  function Probe({ id = k1 }: { readonly id?: KernelId }) {
    model = useCallAgentSettings(navigator, id)
    return <div data-loaded={String(model.loaded)} data-provider={model.callAgent?.provider ?? ""} />
  }

  const el = document.createElement("div")
  document.body.append(el)
  const root = createRoot(el)
  t.after(async () => { store.close(); await act(async () => root.unmount()); el.remove() })

  // 1. Cold open populates DataStore.
  await act(async () => root.render(<DataProvider store={store}><Probe /></DataProvider>))
  await flush()
  assert.equal(current().loaded, true)
  assert.equal(current().callAgent?.provider, "codex")
  assert.equal(store.view(phoneStatusResource, k1, undefined).state, "data", "feed value populates DataStore")

  // 2. Save new call agent, unmount, stop feed emissions, and reopen: saved config renders on Frame 1.
  await act(async () => { await current().save({ provider: "claude", model: "sonnet-4", account_id: "acc-2" }) })
  await act(async () => root.render(<DataProvider store={store}><div /></DataProvider>))
  emitInitial = false
  await act(async () => root.render(<DataProvider store={store}><Probe /></DataProvider>))
  assert.equal(current().loaded, true, "warm reopen is loaded synchronously from DataStore")
  assert.equal(current().callAgent?.provider, "claude", "warm reopen shows saved call agent on frame 1")

  // 3. Machine switch never flashes k1's call agent for k2.
  await act(async () => root.render(<DataProvider store={store}><Probe id={k2} /></DataProvider>))
  assert.equal(current().loaded, false)
  assert.equal(current().callAgent, null)

  // 4. Screen lock hides call agent synchronously; unlock restores cleanly.
  await act(async () => root.render(<DataProvider store={store}><Probe id={k1} /></DataProvider>))
  assert.equal(current().callAgent?.provider, "claude")
  await act(async () => { store.put(deviceLockResource, k1, undefined, lockOf(true)) })
  assert.equal(current().loaded, false, "lock hides cached call agent synchronously")
  assert.equal(current().callAgent, null)
  await act(async () => { store.put(deviceLockResource, k1, undefined, lockOf(false)) })
  assert.equal(current().callAgent?.provider, "claude")

  // 5. Direct principal switch (user-a -> user-b without intermediate sign-out) clears A and resumes watch for B!
  emitInitial = true
  await act(async () => { await store.settlePrincipal("user-b") })
  await flush()
  assert.equal(current().loaded, true, "direct principal switch resumes watchKernelResource for user-b")
  assert.equal(current().callAgent?.provider, "codex")

  // 6. Sign-out/purge clears call agent synchronously.
  await act(async () => { await store.purge() })
  assert.equal(current().loaded, false, "sign-out/purge clears cached call agent synchronously")
  assert.equal(current().callAgent, null)
})
