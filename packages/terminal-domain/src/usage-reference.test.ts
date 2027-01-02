// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { exactDateTime } from "./clock-time.js"
import assert from "node:assert/strict"
import test from "node:test"
import { createStore } from "./store.js"
import { inventoryReadGapMs } from "./navigator/kernel-inventory-store.js"
import { advanceConnectivity, applyDirectory, applyLinkStatus, noKernels, type KernelsState } from "./navigator/kernels-store.js"
import { agentContextView, executionRouteView, providerUsageView, usageAge } from "./usage-view.js"
import { agentUsageReference, providerUsageReference, validUsageAccounts, type UsageAccount } from "./usage-reference.js"
import { agentUsageForNavigator, providerUsageForNavigator } from "./usage-navigator.js"
import type { AgentsState } from "./navigator/agents-store.js"
import type { AccountIdentities } from "./navigator/account-identities.js"
import type { DirectoryPhase } from "./navigator/navigator.js"
import type { ClientStorage } from "./platform/client-storage.js"
import type { KernelLinkStatus } from "./platform/kernel-link.js"
import { startNavigator } from "./navigator/navigator.js"
import { entry, FakeDirectory, FakeLink, kernelId, manualTimers, settle, snapshot } from "./navigator/test-support.js"
import { clearProviderRegistry, readProviderRegistry, setProviderRegistry } from "./launch/provider-catalog.js"
import { registerRecordedKernelProviders } from "./kernel-wire/recorded-kernel-wire.fixture.js"

const agentReply = (agent = "a", used = 20) => ({ AgentUsageSnapshot: { snapshot: { session_id: "r", agent_id: agent, context: { used_tokens: used, limit_tokens: 100, observed_at_ms: 7 }, route: { target: "Local", target_kernel_id: "k" } } } })

test("MP-08 usage snapshots never request new methods from a 567 kernel", async () => {
  const link = new FakeLink(kernelId("k"))
  link.setStatus({ state: "ready", protocol: 567 })
  const accounts = providerUsageReference(link), agent = agentUsageReference(link, "r", "a")
  try {
    await settle()
    assert.deepEqual(link.requests, [])
    assert.deepEqual(accounts.state.get(), { snapshot: null, error: null })
    assert.deepEqual(agent.state.get(), { snapshot: null, error: null })
  } finally { accounts.close(); agent.close() }
})

test("MP-08 context belongs to the requested agent and malformed counts fail clearly", async () => {
  const link = new FakeLink(kernelId("k"))
  link.setStatus({ state: "ready", protocol: 770 })
  link.answer = () => agentReply("other")
  const usage = agentUsageReference(link, "r", "a")
  try {
    await settle()
    assert.equal(usage.state.get().snapshot, null)
    assert.match(usage.state.get().error!, /this agent/)
    link.answer = () => agentReply("a", -1)
    usage.refresh()
    await settle()
    assert.match(usage.state.get().error!, /invalid context/)
    link.answer = () => agentReply()
    usage.refresh()
    await settle()
    assert.equal(usage.state.get().snapshot?.context?.used_tokens, 20)
    assert.equal(usage.state.get().error, null)
  } finally { usage.close() }
})

test("MP-08 disconnect and close discard replies still in flight", async () => {
  const link = new FakeLink(kernelId("k"))
  link.setStatus({ state: "ready", protocol: 770 })
  let resolve: (reply: unknown) => void = () => {}
  link.answer = () => new Promise(r => { resolve = r })
  const usage = agentUsageReference(link, "r", "a")
  link.setStatus({ state: "reconnecting", reason: "network" })
  resolve(agentReply())
  await settle()
  assert.equal(usage.state.get().snapshot, null)
  link.setStatus({ state: "ready", protocol: 770 })
  usage.close()
  resolve(agentReply())
  await settle()
  assert.equal(usage.state.get().snapshot, null)
})

test("MP-08 unknown protocols probe once and retire unsupported methods", async () => {
  const link = new FakeLink(kernelId("k"))
  link.setStatus({ state: "ready", protocol: null })
  link.answer = () => new Error("unknown variant GetProviderUsageSnapshot")
  const usage = providerUsageReference(link)
  try {
    await settle()
    usage.refresh()
    await settle()
    assert.equal(link.requests.length, 1)
    assert.deepEqual(usage.state.get(), { snapshot: null, error: null })
  } finally { usage.close() }
})


test("MP-08 malformed account meters fail at the boundary without reaching the view", async () => {
  const link = new FakeLink(kernelId("k"))
  link.setStatus({ state: "ready", protocol: 770 })
  link.answer = () => ({ ProviderUsageSnapshot: { accounts: [{ provider: "codex", profile_id: "work", label: "Work", usage: { availability: "available", meters: {} } }] } })
  const usage = providerUsageReference(link)
  try {
    await settle()
    assert.equal(usage.state.get().snapshot, null)
    assert.match(usage.state.get().error!, /did not return provider usage/)
  } finally { usage.close() }
})


const meterAccount = { account_id: "work-id", auth_state: "authenticated", services: [], provider: "codex", profile_id: "work", label: "Work", usage: { availability: "available", meters: [{ meter_id: "credits", label: "Credits", kind: "credit_balance", scope: "account", remaining: 0, unit: "credits", observed_at_ms: 1 }] } }
const accountsReply = () => ({ ProviderUsageSnapshot: { accounts: [meterAccount] } })
const directoryPhase = createStore<DirectoryPhase>({ state: "ready" })
const accountIdentities = createStore<AccountIdentities>({})
const readyKernel = (id: string, name: string, extra: { link?: KernelLinkStatus | null } = {}) => applyLinkStatus(applyDirectory(noKernels, [entry(id, { displayName: name })]), kernelId(id), "link" in extra ? extra.link! : { state: "ready", protocol: 589 }).byId[id]!

const memoryStorage = (): ClientStorage & { values: Map<string, string> } => {
  const values = new Map<string, string>()
  return { values, read: key => values.has(key.name) ? key.parse(values.get(key.name)!) : undefined, write: (key, value) => { values.set(key.name, key.serialize(value)); return { saved: true } } }
}
const agentsOf = (status: "working" | "idle"): AgentsState => ({ k: { r: [{ kernelId: kernelId("k"), roomId: "r", id: "a", agentRef: "a", name: "A", provider: "codex", model: null, role: "regular", status, working: status === "working", unread: false, hidden: false, location: null, slice: null, runsOnKernelId: null, createdAtMs: null, lastPromptAtMs: null }] } })
const kernelsOf = (...items: ReturnType<typeof readyKernel>[]) => createStore<KernelsState>({ order: items.map(i => i.id), byId: Object.fromEntries(items.map(i => [i.id, i])) as KernelsState["byId"] })
const linkFactory = (answer: () => unknown, status: KernelLinkStatus = { state: "ready", protocol: 770 }) => {
  const links: FakeLink[] = []
  return { links, openViewLink: (id: ReturnType<typeof kernelId>) => { const link = new FakeLink(id); link.setStatus(status); link.answer = answer; links.push(link); return link } }
}

test("MP-08 an agent's usage is read when the view opens and once per finished turn, never on a timer or session event", async () => {
  const agents = createStore<AgentsState>(agentsOf("idle"))
  const { links, openViewLink } = linkFactory(() => agentReply())
  const usage = agentUsageForNavigator({ kernels: kernelsOf(readyKernel("k", "Home")), agents, openViewLink }, { kernelId: kernelId("k"), sessionId: "r", agentId: "a" })
  assert.equal(links.length, 0)
  usage.start(); usage.start(); await settle()
  assert.equal(links.length, 1)
  assert.equal(links[0]!.requests.length, 1)
  assert.equal(usage.state.get().snapshot?.context?.used_tokens, 20)
  // A whole turn as the Navigator sees it, with the events a session link carries meanwhile.
  agents.update(() => agentsOf("working")); links[0]!.emit({ event: "provider_run_changed" }); links[0]!.emit({ event: "agent_activity_changed" }); await settle()
  assert.equal(links[0]!.requests.length, 1)
  agents.update(() => agentsOf("idle")); await settle()
  assert.equal(links[0]!.requests.length, 2)
  usage.close()
  assert.equal(links[0]!.closed, true)
  assert.equal(usage.state.get().snapshot, null)
  usage.start(); await settle()
  assert.equal(links.length, 2)
  usage.close()
})

test("MP-08 another agent's finished turn does not read this agent's usage", async () => {
  const agents = createStore<AgentsState>(agentsOf("working"))
  const { links, openViewLink } = linkFactory(() => agentReply())
  const usage = agentUsageForNavigator({ kernels: kernelsOf(readyKernel("k", "Home")), agents, openViewLink }, { kernelId: kernelId("k"), sessionId: "r", agentId: "other" })
  usage.start(); await settle()
  agents.update(() => agentsOf("idle")); await settle()
  assert.equal(links[0]!.requests.length, 1)
  usage.close()
})

test("MP-08 a view link whose first connection fails is opened again with backoff and fills the view without a reload", async () => {
  const timers = manualTimers()
  const kernels = kernelsOf(readyKernel("k", "Home"))
  const links: FakeLink[] = []
  const openViewLink = (id: ReturnType<typeof kernelId>) => {
    const link = new FakeLink(id)
    link.answer = () => agentReply()
    links.push(link)
    // The first two connections fail, as a refused relay grant would; the third works.
    link.setStatus(links.length < 3 ? { state: "unreachable", reason: "relay grant refused" } : { state: "ready", protocol: 770 })
    return link
  }
  const usage = agentUsageForNavigator({ kernels, agents: createStore<AgentsState>({}), openViewLink }, { kernelId: kernelId("k"), sessionId: "r", agentId: "a" }, { schedule: timers.schedule, retryDelaysMs: [2_000, 4_000] })
  usage.start(); await settle()
  assert.equal(links.length, 1)
  assert.equal(links[0]!.closed, true)
  assert.equal(usage.state.get().error, "relay grant refused")
  assert.deepEqual(timers.delays(), [2_000])
  timers.fire(); await settle()
  assert.equal(links.length, 2)
  assert.deepEqual(timers.delays(), [4_000])
  timers.fire(); await settle()
  assert.equal(links.length, 3)
  assert.deepEqual(timers.delays(), [])
  assert.equal(usage.state.get().snapshot?.context?.used_tokens, 20)
  assert.equal(usage.state.get().error, null)
  usage.close()
})

test("MP-08 nothing is retried while the Navigator's own link to the kernel is down, and the view opens when it returns", async () => {
  const timers = manualTimers()
  const kernels = kernelsOf(readyKernel("k", "Home", { link: { state: "reconnecting", reason: "network" } }))
  const { links, openViewLink } = linkFactory(() => agentReply())
  const usage = agentUsageForNavigator({ kernels, agents: createStore<AgentsState>({}), openViewLink }, { kernelId: kernelId("k"), sessionId: "r", agentId: "a" }, { schedule: timers.schedule })
  usage.start(); await settle()
  assert.equal(links.length, 0)
  assert.deepEqual(timers.delays(), [])
  kernels.update(state => applyLinkStatus(state, kernelId("k"), { state: "ready", protocol: 589 }, 0))
  await settle()
  assert.equal(links.length, 1)
  assert.equal(usage.state.get().snapshot?.context?.used_tokens, 20)
  // A drop of the Navigator's link closes the view link and cancels a pending reopen.
  links[0]!.setStatus({ state: "unreachable", reason: "relay closed" })
  assert.deepEqual(timers.delays(), [2_000])
  kernels.update(state => advanceConnectivity(applyLinkStatus(state, kernelId("k"), { state: "reconnecting", reason: "network", attemptFailed: true }, 0), 5_000))
  assert.deepEqual(timers.delays(), [])
  assert.equal(links.length, 1)
  usage.close()
})

test("MP-08 aggregate usage ignores old kernels and keeps the last values, marked stale, while a kernel is offline", async () => {
  const kernels = kernelsOf(readyKernel("k", "Home"), readyKernel("old", "Old", { link: { state: "ready", protocol: 567 } }))
  const { links, openViewLink } = linkFactory(accountsReply)
  const storage = memoryStorage()
  const usage = providerUsageForNavigator({ kernels, agents: createStore<AgentsState>({}), directoryPhase, accountIdentities, openViewLink }, { storage, principal: "p" })
  assert.equal(links.length, 0)
  assert.equal(usage.state.get().pending, true)
  usage.start(); await settle()
  assert.deepEqual(links.map(l => l.kernelId), ["k"])
  assert.equal(usage.state.get().providers[0]?.accounts[0]?.meters[0]?.text, "Credits 0 credits")
  assert.deepEqual({ stale: usage.state.get().stale, pending: usage.state.get().pending }, { stale: false, pending: false })
  assert.equal(storage.values.size, 1)
  kernels.update(s => ({ ...s, byId: { ...s.byId, k: { ...s.byId.k!, presence: "offline", connectivity: { state: "offline" } } } }))
  assert.equal(usage.state.get().providers[0]?.accounts[0]?.meters[0]?.text, "Credits 0 credits")
  assert.equal(usage.state.get().stale, true)
  assert.equal(links[0]!.closed, true)
  kernels.update(s => ({ ...s, byId: { ...s.byId, k: { ...s.byId.k!, presence: "online", connectivity: { state: "connected", protocol: 589 } } } }))
  await settle()
  assert.equal(links.length, 2)
  assert.equal(usage.state.get().stale, false)
  usage.close()
})

test("MP-08 a later visit shows the last values of each kernel from the first frame, stale until the kernel answers", async () => {
  const storage = memoryStorage()
  const first = providerUsageForNavigator({ kernels: kernelsOf(readyKernel("k", "Home")), agents: createStore<AgentsState>({}), directoryPhase, accountIdentities, ...linkFactory(accountsReply) }, { storage, principal: "p" })
  first.start(); await settle(); first.close()
  const kernels = kernelsOf(readyKernel("k", "Home", { link: null }))
  const { links, openViewLink } = linkFactory(accountsReply)
  const later = providerUsageForNavigator({ kernels, agents: createStore<AgentsState>({}), directoryPhase, accountIdentities, openViewLink }, { storage, principal: "p" })
  later.start()
  assert.equal(later.state.get().pending, false)
  assert.equal(later.state.get().stale, true)
  assert.equal(later.state.get().providers[0]?.provider, "codex")
  kernels.update(s => applyLinkStatus(s, kernelId("k"), { state: "ready", protocol: 589 }))
  await settle()
  assert.equal(later.state.get().stale, false)
  assert.equal(links.length, 1)
  const otherPerson = providerUsageForNavigator({ kernels: kernelsOf(readyKernel("k", "Home", { link: null })), agents: createStore<AgentsState>({}), directoryPhase, accountIdentities, ...linkFactory(accountsReply) }, { storage, principal: "someone-else" })
  otherPerson.start()
  assert.equal(otherPerson.state.get().pending, true)
  otherPerson.close(); later.close()
})

test("MP-08 a kernel older than the usage protocol is remembered as having no buttons, so the next visit reserves no room for them", async () => {
  const storage = memoryStorage()
  const kernels = kernelsOf(readyKernel("old", "Old", { link: null }))
  const first = providerUsageForNavigator({ kernels, agents: createStore<AgentsState>({}), directoryPhase, accountIdentities, ...linkFactory(accountsReply) }, { storage, principal: "p" })
  assert.equal(first.state.get().pending, true)
  first.start(); await settle()
  assert.equal(first.state.get().pending, true)
  kernels.update(state => applyLinkStatus(state, kernelId("old"), { state: "ready", protocol: 567 }))
  await settle()
  assert.deepEqual({ pending: first.state.get().pending, providers: first.state.get().providers, stale: first.state.get().stale }, { pending: false, providers: [], stale: false })
  first.close()
  const later = providerUsageForNavigator({ kernels: kernelsOf(readyKernel("old", "Old", { link: null })), agents: createStore<AgentsState>({}), directoryPhase, accountIdentities, ...linkFactory(accountsReply) }, { storage, principal: "p" })
  assert.deepEqual({ pending: later.state.get().pending, providers: later.state.get().providers }, { pending: false, providers: [] })
  later.close()
})

test("MP-08 provider usage is read at open, then only while its menu is open: when it opens and when a turn ends under it", async () => {
  const agents = createStore<AgentsState>(agentsOf("idle"))
  const { links, openViewLink } = linkFactory(accountsReply)
  const usage = providerUsageForNavigator({ kernels: kernelsOf(readyKernel("k", "Home")), agents, directoryPhase, accountIdentities, openViewLink }, { storage: memoryStorage(), principal: "p" })
  usage.start(); await settle()
  assert.equal(links[0]!.requests.length, 1)
  agents.update(() => agentsOf("working")); links[0]!.emit({ event: "provider_catalog_changed" }); await settle()
  agents.update(() => agentsOf("idle")); await settle()
  assert.equal(links[0]!.requests.length, 1, "a turn that ends under closed buttons shows nothing new")
  usage.setMenuOpen(true); usage.setMenuOpen(true); await settle()
  assert.equal(links[0]!.requests.length, 2)
  agents.update(() => agentsOf("working")); agents.update(() => agentsOf("idle")); await settle()
  assert.equal(links[0]!.requests.length, 3)
  usage.setMenuOpen(false)
  agents.update(() => agentsOf("working")); agents.update(() => agentsOf("idle")); await settle()
  assert.equal(links[0]!.requests.length, 3)
  usage.close()
})

test("MP-08 context and route views never estimate limits or target reachability", () => {
  assert.equal(agentContextView({used_tokens:20}),null)
  assert.equal(agentContextView({used_tokens:20,limit_tokens:100})?.label,"20% of context used")
  const kernels: KernelsState={order:[kernelId("worker")],byId:{worker:{id:kernelId("worker"),name:"Worker",machineName:null,issuer:"cloud",presence:"offline",machinePresence:"unknown",heartbeatAt:null,heardAt:null,lastSeenAt:null,connectivity:{state:"offline"},failedSince:null,failedAttempts:0,droppedAt:null,link:{state:"ready",protocol:589}}}}
  const withHome: KernelsState={order:[kernelId("home"),kernelId("worker")],byId:{...kernels.byId,home:{...kernels.byId.worker!,id:kernelId("home"),name:"Home",connectivity:{state:"connected"} as never}}}
  const route=executionRouteView(withHome,{target:"Worker",target_kernel_id:"worker",via:"Home",via_kernel_id:"home"},"Home",kernelId("home"))
  assert.equal(route.targetReachable,false)
  assert.equal(route.viaReachable,true)
  assert.equal(route.label,"Machine: Worker via Home unreachable")
  const settling=(state:"unknown"|"connecting"|"reconnecting")=>executionRouteView({order:[kernelId("home")],byId:{home:{...withHome.byId.home!,connectivity:{state} as never}}},undefined,"Home",kernelId("home"))
  for(const state of ["unknown","connecting","reconnecting"] as const) assert.equal(settling(state).label,"Machine: Home reachable",`${state} is not unreachable`)
  assert.equal(executionRouteView({order:[],byId:{}},undefined,"Home",kernelId("home")).viaReachable,false)
})

test("MP-08 a cold start keeps the last accounts of an offline kernel when the directory arrives, with no empty frame", async () => {
  const storage = memoryStorage()
  const first = providerUsageForNavigator({ kernels: kernelsOf(readyKernel("k", "Home")), agents: createStore<AgentsState>({}), directoryPhase, accountIdentities, ...linkFactory(accountsReply) }, { storage, principal: "p" })
  first.start(); await settle(); first.close()
  const directory = new FakeDirectory()
  directory.entries = [entry("k", { displayName: "Home", presence: "offline" })]
  let release = () => {}
  const released = new Promise<void>(resolve => { release = resolve })
  directory.list = async () => { await released; return directory.entries }
  const navigator = startNavigator({ directory, openKernelLink: id => new FakeLink(id) })
  const usage = providerUsageForNavigator(navigator, { storage, principal: "p" })
  const frames: boolean[] = []
  usage.state.subscribe(() => frames.push(usage.state.get().providers.length > 0))
  usage.start()
  assert.equal(usage.state.get().providers[0]?.provider, "codex")
  release(); await settle()
  assert.equal(navigator.directoryPhase.get().state, "ready")
  assert.equal(usage.state.get().providers[0]?.provider, "codex")
  assert.equal(usage.state.get().stale, true)
  assert.equal(frames.includes(false), false, "the buttons were empty in some frame")
  usage.close(); await navigator.close()
})

test("MP-08 an account added while the menus are closed is read from the kernel's account change, with no polling", async () => {
  const directory = new FakeDirectory()
  directory.entries = [entry("k", { displayName: "Home" })]
  const accountsOnKernel: UsageAccount[] = []
  const links: FakeLink[] = []
  let clock = 1_000_000
  const navigator = startNavigator({ directory, now: () => clock, openKernelLink: id => {
    const link = new FakeLink(id)
    if (links.length > 0) link.setStatus({ state: "ready", protocol: 770 })
    link.answer = request => "GetProviderUsageSnapshot" in request ? { ProviderUsageSnapshot: { accounts: accountsOnKernel } }
      : { RoomListSnapshot: { snapshot: { ...snapshot([]), provider_accounts: accountsOnKernel.map(({ provider, profile_id, label }) => ({ provider, profile_id, label })) } } }
    links.push(link)
    return link
  } })
  await settle()
  const usage = providerUsageForNavigator(navigator, { storage: memoryStorage(), principal: "p" })
  usage.start()
  links[0]!.setStatus({ state: "ready", protocol: 770 }); await settle()
  assert.deepEqual({ providers: usage.state.get().providers, pending: usage.state.get().pending }, { providers: [], pending: false })
  const usageRequests = () => links.reduce((n, link) => n + link.requests.filter(request => "GetProviderUsageSnapshot" in request).length, 0)
  assert.equal(usageRequests(), 1)
  // Something else changes in the inventory: no account read.
  clock += inventoryReadGapMs
  links[0]!.emit({ event: "client_catalog_changed", inventory_version: "v2" } as never); await settle()
  assert.equal(usageRequests(), 1)
  accountsOnKernel.push(meterAccount)
  clock += inventoryReadGapMs
  links[0]!.emit({ event: "client_catalog_changed", inventory_version: "v3" } as never); await settle()
  assert.equal(usageRequests(), 2)
  assert.equal(usage.state.get().providers[0]?.provider, "codex")
  usage.close(); await navigator.close()
})


test("MP-08/10 provider accounts are unique by kernel-issued identity and keep their order across reports", () => {
  const account = (kernel: string, identity: string, profile: string, label: string, observed: number, used: number) => ({
    ...meterAccount, account_id: identity, auth_state: "authenticated", services: [],
    profile_id: profile, label, kernelId: kernelId(kernel), kernelName: kernel,
    usage: { availability: "available", meters: [{ meter_id: "weekly", label: "Weekly", kind: "rolling_limit", scope: "account", used_percent: used, window_duration_minutes: 10080, observed_at_ms: observed }] },
  })
  const a = account("a", "real-work", "work-a", "Work", 10, 12)
  const replica = account("b", "real-work", "work-b", "Work", 20, 34)
  const personal = account("b", "real-personal", "personal", "Personal", 30, 7)
  const first = providerUsageView([a, personal, replica])[0]!
  assert.equal(first.accounts.length, 2, "one real account reported by two kernels is one row")
  assert.deepEqual(first.accounts.map(row => row.name), ["Personal", "Work"])
  assert.equal(first.accounts.find(row => row.name === "Work")!.meters[0]!.text, "Weekly 34%")
  const next = providerUsageView([replica, personal, { ...a, usage: { ...a.usage, meters: [{ ...a.usage.meters[0]!, observed_at_ms: 40, used_percent: 56 }] } }])[0]!
  assert.deepEqual(next.accounts.map(row => row.key), first.accounts.map(row => row.key))
  assert.equal(next.accounts.find(row => row.name === "Work")!.meters[0]!.text, "Weekly 56%")
})

test("usage meters say how old they are and show a window past its reset as not measured yet", () => {
  const minute = 60_000, now = 1_800_000_000_000
  assert.equal(usageAge(now - 20_000, now), "just now")
  assert.equal(usageAge(now - 3 * minute, now), "3 min ago")
  assert.equal(usageAge(now - 135 * minute, now), "2 h ago")
  assert.equal(usageAge(now - 49 * 60 * minute, now), "2 d ago")
  const account = {
    ...meterAccount, account_id: "claude-work", provider: "claude", label: "Work", auth_state: "authenticated", services: [], kernelId: kernelId("k"), kernelName: "Home",
    usage: { availability: "available", meters: [
      { meter_id: "rate_limit/five_hour", label: "5-hour", kind: "rolling_limit", scope: "account", window_duration_minutes: 300, state: "unknown", resets_at_ms: now - minute, observed_at_ms: now - 400 * minute },
      { meter_id: "rate_limit/seven_day", label: "Weekly", kind: "rolling_limit", scope: "account", used_percent: 5, window_duration_minutes: 10080, state: "healthy", observed_at_ms: now - 3 * minute },
    ] },
  }
  const meters = providerUsageView([account])[0]!.accounts[0]!.meters
  assert.deepEqual(meters.map(meter => [meter.text, meter.percent, meter.observedAtMs]), [["5-hour not measured yet", null, now - 400 * minute], ["Weekly 5%", 5, now - 3 * minute]])
  const failed = providerUsageView([{ ...account, usage: { availability: "error" } }])[0]!.accounts[0]!
  assert.equal(failed.status, "Not measured yet")
})

test("MP-08/10 unlinked Claude and signed-in OpenCode explain their account status", (t) => {
  registerRecordedKernelProviders()
  t.after(registerRecordedKernelProviders)
  const account = { ...meterAccount, account_id: "claude-empty", provider: "claude", label: "claude-1", auth_state: "not_configured", services: [], kernelId: kernelId("k"), kernelName: "Home", usage: { availability: "unavailable" } }
  const empty = providerUsageView([account])[0]!.accounts[0]!
  assert.equal(empty.status, "Not signed in")
  assert.equal(providerUsageView([{ ...account, auth_state: "authenticated" }])[0]!.accounts[0]!.status, "Usage not checked")
  const open = providerUsageView([{ ...account, provider: "opencode", account_id: "open-linked", auth_state: "authenticated", services: [{ service_id: "opencode", label: "OpenCode Zen", auth_state: "authenticated" }, { service_id: "opencode-go", label: "OpenCode Go", auth_state: "authenticated" }] }])[0]!.accounts[0]!
  assert.equal(open.status, "Login saved")
  assert.equal(open.statusTitle, "OpenCode Go, OpenCode Zen")
  assert.equal(open.meters.length, 0, "login state never invents plan usage")
  assert.equal(providerUsageView([{ ...account, provider: "antigravity", account_id: "ag-linked", auth_state: "authenticated", services: [] }])[0]!.accounts[0]!.status, "Login saved")

  // Older kernel omits reports_usage_meters: defaults cleanly to meter-reporting without naming any provider.
  clearProviderRegistry()
  setProviderRegistry(readProviderRegistry({
    acme: { provider: "acme", display_name: "Acme", backends: [{ id: "acme", label: "Acme" }], hosts_third_party_models: false },
  })!)
  assert.equal(providerUsageView([{ ...account, provider: "acme", account_id: "acme-1", auth_state: "authenticated", services: [] }])[0]!.accounts[0]!.status, "Usage not checked")
})

test("MP-08/10 equal account labels are not account identities", () => {
  const base = { ...meterAccount, label: "opencode-1", provider: "opencode", auth_state: "authenticated", services: [], kernelName: "Home" }
  const rows = providerUsageView([{ ...base, account_id: "different-one", kernelId: kernelId("a") }, { ...base, account_id: "different-two", kernelId: kernelId("b") }])[0]!.accounts
  assert.equal(rows.length, 2)
  assert.notEqual(rows[0]!.key, rows[1]!.key)
})


test("MP-08/10 account order ignores kernel order and report timestamps", () => {
  const a = { ...meterAccount, account_id: "a", label: "Alpha", kernelId: kernelId("a"), kernelName: "A" }
  const b = { ...meterAccount, account_id: "b", label: "Beta", kernelId: kernelId("b"), kernelName: "B" }
  assert.deepEqual(providerUsageView([a, b])[0]!.accounts.map(row => row.key), providerUsageView([b, a])[0]!.accounts.map(row => row.key))
})


for (const [protocol, agentSupported, providerSupported] of [[588, false, false], [589, true, false], [636, true, false], [769, true, false], [770, true, true]] as const) test(`usage requests respect their separate protocol contracts on ${protocol}`, async () => {
  const link = new FakeLink(kernelId("k"))
  link.setStatus({ state: "ready", protocol })
  link.answer = request => "GetAgentUsageSnapshot" in request ? agentReply() : { ProviderUsageSnapshot: { accounts: [] } }
  const agent = agentUsageReference(link, "r", "a"), providers = providerUsageReference(link)
  try {
    await settle()
    assert.equal(link.requests.some(request => "GetAgentUsageSnapshot" in request), agentSupported)
    assert.equal(link.requests.some(request => "GetProviderUsageSnapshot" in request), providerSupported)
    assert.equal(agent.state.get().snapshot?.context?.used_tokens ?? null, agentSupported ? 20 : null)
  } finally { agent.close(); providers.close() }
})

test("MP-08 / MP-09 / MP-10 / MP-11 usage identity validates at the kernel and cache boundary", () => {
  const account = { provider: "claude", profile_id: "work", label: "Work", account_id: "work", auth_state: "authenticated", services: [], usage: { availability: "unavailable" } }
  assert.equal(validUsageAccounts([{ ...account, identity_summary: "work@example.test" }]), true)
  assert.equal(validUsageAccounts([{ ...account, identity_summary: null }]), true)
  assert.equal(validUsageAccounts([account]), true)
  assert.equal(validUsageAccounts([{ ...account, identity_summary: { email: "work@example.test" } }]), false)
})

test("usage request timeouts keep the last reading and retry without another gesture", async () => {
  const timers = manualTimers()
  let failed = false
  const { links, openViewLink } = linkFactory(() => failed ? new Error("kernel request timed out") : accountsReply())
  const usage = providerUsageForNavigator({ kernels: kernelsOf(readyKernel("k", "Home")), agents: createStore<AgentsState>({}), directoryPhase, accountIdentities, openViewLink }, { storage: memoryStorage(), principal: "person" }, { schedule: timers.schedule, retryDelaysMs: [2000, 4000] })
  try {
    usage.start(); await settle()
    const providers = usage.state.get().providers
    assert.equal(providers.length, 1)
    failed = true
    usage.setMenuOpen(true); await settle()
    assert.deepEqual(usage.state.get().providers, providers)
    assert.equal(usage.state.get().stale, true)
    assert.equal(links[0]!.closed, true)
    assert.deepEqual(timers.delays(), [2000])
    timers.fire(); await settle()
    assert.deepEqual(timers.delays(), [4000])
    failed = false
    timers.fire(); await settle()
    assert.deepEqual(usage.state.get().providers, providers)
    assert.equal(usage.state.get().stale, false)
    assert.deepEqual(timers.delays(), [])
  } finally { usage.close() }
  assert.ok(links.every(link => link.closed))
})

test("row 536: validates AccountUsageSummary.top_agents and formats three active agents summing cleanly", async () => {
  const { accountTopAgentsView } = await import("./usage-consumption-view.js")
  const summary = {
    unit_kind: "subscription" as const,
    meter_id: "session_5h",
    meter_label: "5-hour",
    used_percent: 24,
    percent_per_hour: 12,
    total_tokens: 100_000,
    tokens_per_hour: 100_000,
    rate_window_secs: 3600,
    top_agents: [
      { session_id: "r1", session_alias: "Alpha", agent_id: "a1", agent_label: "Planner", share_percent: 50, window_percent: 12, total_tokens: 50_000, tokens_per_hour: 50_000 },
      { session_id: "r1", session_alias: "Alpha", agent_id: "a2", agent_label: "Builder", share_percent: 30, window_percent: 7.2, total_tokens: 30_000, tokens_per_hour: 30_000 },
      { session_id: "r2", session_alias: "Beta", agent_id: "a3", agent_label: "Reviewer", share_percent: 20, window_percent: 4.8, total_tokens: 20_000, tokens_per_hour: 20_000 },
    ],
  }
  const acct = { provider: "claude", profile_id: "work", label: "Work", account_id: "work", auth_state: "authenticated", services: [], usage: { availability: "available" }, summary }
  assert.equal(validUsageAccounts([acct]), true)
  assert.equal(validUsageAccounts([{ ...acct, summary: { ...summary, top_agents: [{ session_id: "r1", agent_id: "a1", share_percent: -1, total_tokens: 1, tokens_per_hour: 1 }] } }]), false)
  const rows = accountTopAgentsView(summary)
  assert.deepEqual(rows.map(r => r.label), ["Planner (Alpha)", "Builder (Alpha)", "Reviewer (Beta)"])
  assert.equal(rows.reduce((sum, r) => sum + r.sharePercent, 0), 100)
  assert.equal(Number(rows.reduce((sum, r) => sum + (r.windowPercent ?? 0), 0).toFixed(2)), 24)
  assert.match(rows[0]!.detail, /50% · 12% window · 50k tok/)
})

test("row 3288 / 2949: providerUsageView deduplicates identical email label and accountTopAgentsView never exposes raw agent IDs", async () => {
  const { accountTopAgentsView } = await import("./usage-consumption-view.js")
  const emailAccount = {
    ...meterAccount,
    account_id: "claude-alice",
    provider: "claude",
    label: "alice@one.example",
    identity_summary: "alice@one.example",
    auth_state: "authenticated",
    services: [],
    kernelId: kernelId("k"),
    kernelName: "Home",
    usage: { availability: "available", meters: [] },
  }
  const view = providerUsageView([emailAccount])[0]!.accounts[0]!
  assert.equal(view.name, "alice@one.example", "identical label and identity_summary must not repeat")

  const summary = {
    unit_kind: "subscription" as const,
    total_tokens: 1000,
    tokens_per_hour: 1000,
    rate_window_secs: 3600,
    top_agents: [
      { session_id: "r1", agent_id: "agent-deadbeef1234", is_assistant: true, share_percent: 60, total_tokens: 600, tokens_per_hour: 600 },
      { session_id: "r2", agent_id: "agent-cafebabe5678", is_assistant: false, share_percent: 40, total_tokens: 400, tokens_per_hour: 400 },
    ],
  }
  const rows = accountTopAgentsView(summary)
  assert.deepEqual(rows.map(r => r.label), ["Deleted assistant", "Deleted agent"])
})

test("row 1095: provider usage tracks per-account observedAtMs, monotonic revision, unknown != fresh, and refreshes only when stale", async () => {
  const { accountUsageFreshness, isAccountUsageStale } = await import("./usage-reference.js")
  const { accountUsageReadingView } = await import("./usage-consumption-view.js")
  const now = 1_750_000_000_000
  const twoHoursAgo = now - 2 * 60 * 60_000
  const sixHoursAgo = now - 6 * 60 * 60_000
  const fiveHoursMs = 300 * 60_000
  const claudeSummary = (used_percent: number) => ({
    unit_kind: "subscription" as const,
    meter_id: "session_5h",
    meter_label: "5-hour",
    used_percent,
    total_tokens: 0,
    tokens_per_hour: 0,
    rate_window_secs: 3600,
  })
  const makeAccount = (used_percent: number, observedAtMs?: number): UsageAccount => ({
    account_id: "claude-mac",
    auth_state: "authenticated",
    services: [],
    provider: "claude",
    profile_id: "mac",
    label: "Mac",
    usage: observedAtMs === undefined
      ? { availability: "available" }
      : { availability: "available", observed_at_ms: observedAtMs, meters: [{ meter_id: "session_5h", label: "5-hour", kind: "rolling_limit", scope: "account", used_percent, window_duration_minutes: 300, observed_at_ms: observedAtMs }] },
    summary: claudeSummary(used_percent),
  })

  // The stale rule is the reading's window: 2 h into a 5-hour window is fresh, 6 h is stale; an unknown age shows no age.
  const view = (account: UsageAccount) => accountUsageReadingView(account.summary, accountUsageFreshness(account) ?? undefined, now)
  assert.equal(isAccountUsageStale(accountUsageFreshness(makeAccount(8, twoHoursAgo)) ?? undefined, now), false)
  assert.equal(isAccountUsageStale(accountUsageFreshness(makeAccount(8, sixHoursAgo)) ?? undefined, now), true)
  assert.equal(accountUsageFreshness(makeAccount(8, undefined)), null)
  assert.deepEqual(view(makeAccount(8, twoHoursAgo)), { summaryText: "8% of 5-hour limit used", ageText: "2 h ago", stale: false, title: `Observed ${exactDateTime(twoHoursAgo)}` })
  assert.deepEqual(view(makeAccount(8, sixHoursAgo)), { summaryText: "8% of 5-hour limit used", ageText: "6 h ago", stale: true, title: `Observed ${exactDateTime(sixHoursAgo)} · Stale reading` })
  assert.deepEqual(view(makeAccount(8, undefined)), { summaryText: "8% of 5-hour limit used", ageText: null, stale: false, title: undefined })
  assert.equal(view(makeAccount(42, now - 15_000))?.ageText, "just now")

  // Cache-first: a remembered reading is stale until the kernel answers, and is read again on connect.
  const storage = memoryStorage()
  storage.values.set(
    "chariox.os.v1.provider-usage:person",
    JSON.stringify({ principal: "person", kernels: [{ id: "k", name: "Mac", accounts: [makeAccount(8, sixHoursAgo)] }] }),
  )
  let replyIndex = 0
  const replies: UsageAccount[][] = [
    [makeAccount(8, sixHoursAgo)],
    [makeAccount(42, now - 10_000)],
  ]
  const { links, openViewLink } = linkFactory(() => ({ ProviderUsageSnapshot: { accounts: replies[Math.min(replyIndex++, replies.length - 1)] } }))
  const usage = providerUsageForNavigator(
    { kernels: kernelsOf(readyKernel("k", "Mac", { link: { state: "ready", protocol: 770 } })), agents: createStore<AgentsState>(agentsOf("idle")), directoryPhase, accountIdentities, openViewLink },
    { storage, principal: "person" },
  )
  try {
    // Before start: the remembered reading shows at once and is stale because it is remembered.
    assert.deepEqual(usage.state.get().accountUsageFreshness["k:claude:mac"], { observedAtMs: sixHoursAgo, windowMs: fiveHoursMs, resetsAtMs: null, availabilityStale: true })
    usage.start()
    await settle()
    assert.equal(links[0]!.requests.length, 1)
    assert.deepEqual(usage.state.get().accountUsageFreshness["k:claude:mac"], { observedAtMs: sixHoursAgo, windowMs: fiveHoursMs, resetsAtMs: null, availabilityStale: false })

    // The answered reading is older than its 5-hour window, so refreshIfStale reads it again once.
    assert.equal(usage.refreshIfStale(kernelId("k"), now), true)
    // Cooldown prevents spamming while revision hasn't moved yet.
    assert.equal(usage.refreshIfStale(kernelId("k"), now + 1_000), false)
    await settle()
    assert.equal(links[0]!.requests.length, 2)
    assert.equal(usage.state.get().accountSummaries["k:claude:mac"]?.used_percent, 42)
    assert.deepEqual(usage.state.get().accountUsageFreshness["k:claude:mac"], { observedAtMs: now - 10_000, windowMs: fiveHoursMs, resetsAtMs: null, availabilityStale: false })

    // Inside its window the confirmed reading is fresh, even 2 h later: no redundant read.
    assert.equal(usage.refreshIfStale(kernelId("k"), now), false)
    assert.equal(usage.refreshIfStale(kernelId("k"), now + 2 * 60 * 60_000), false)
    assert.equal(links[0]!.requests.length, 2)

    // Once its window has passed it is read again; each answer advances the revision, so the cooldown does not hold back the next stale read.
    const windowPassed = now - 10_000 + fiveHoursMs + 1
    assert.equal(usage.refreshIfStale(kernelId("k"), windowPassed), true)
    assert.equal(usage.refreshIfStale(kernelId("k"), windowPassed), false, "same revision stays in cooldown")
    await settle()
    assert.equal(links[0]!.requests.length, 3)
    assert.equal(usage.refreshIfStale(kernelId("k"), windowPassed), true, "a new revision ends the cooldown")
    await settle()
    assert.equal(links[0]!.requests.length, 4)
  } finally { usage.close() }

  // Unknown observed_at_ms (missing) is NEVER treated as fresh and triggers refreshIfStale.
  let unknownCalls = 0
  const unknownFactory = linkFactory(() => {
    unknownCalls += 1
    return { ProviderUsageSnapshot: { accounts: [unknownCalls === 1 ? makeAccount(8, undefined) : makeAccount(35, now)] } }
  })
  const unknownUsage = providerUsageForNavigator(
    { kernels: kernelsOf(readyKernel("k", "Mac", { link: { state: "ready", protocol: 770 } })), agents: createStore<AgentsState>(agentsOf("idle")), directoryPhase, accountIdentities, openViewLink: unknownFactory.openViewLink },
    { storage: memoryStorage(), principal: "person-unknown" },
  )
  try {
    unknownUsage.start()
    await settle()
    assert.equal(unknownUsage.state.get().accountUsageFreshness["k:claude:mac"], undefined)
    assert.equal(unknownUsage.refreshIfStale(kernelId("k"), now), true, "unknown observedAtMs is never fresh and refreshes")
    await settle()
    assert.equal(unknownUsage.state.get().accountSummaries["k:claude:mac"]?.used_percent, 35)
    assert.deepEqual(unknownUsage.state.get().accountUsageFreshness["k:claude:mac"], { observedAtMs: now, windowMs: fiveHoursMs, resetsAtMs: null, availabilityStale: false })
    assert.equal(unknownUsage.refreshIfStale(kernelId("k"), now), false)
  } finally { unknownUsage.close() }

  // A credit summary is computed on each read: with no observation time it is not an unknown age and forces no read.
  const credit: UsageAccount = { ...makeAccount(0, undefined), summary: { unit_kind: "credit", currency: "USD", spend_nanodollars: "1000000000", total_tokens: 0, tokens_per_hour: 0, rate_window_secs: 3600 } }
  const creditFactory = linkFactory(() => ({ ProviderUsageSnapshot: { accounts: [credit] } }))
  const creditUsage = providerUsageForNavigator(
    { kernels: kernelsOf(readyKernel("k", "Mac", { link: { state: "ready", protocol: 770 } })), agents: createStore<AgentsState>(agentsOf("idle")), directoryPhase, accountIdentities, openViewLink: creditFactory.openViewLink },
    { storage: memoryStorage(), principal: "person-credit" },
  )
  try {
    creditUsage.start()
    await settle()
    assert.equal(creditUsage.refreshIfStale(kernelId("k"), now), false)
    assert.equal(creditFactory.links[0]!.requests.length, 1)
  } finally { creditUsage.close() }
})

test("row 1148: accountUsageSummaryLine formats subscription usage in plain words without burn-rate jargon", async () => {
  const { accountUsageSummaryLine } = await import("./usage-consumption-view.js")
  assert.equal(
    accountUsageSummaryLine({
      unit_kind: "subscription",
      meter_id: "go/rolling",
      meter_label: "OpenCode Go 5-hour",
      used_percent: 0,
      percent_per_hour: 0,
      total_tokens: 0,
      tokens_per_hour: 0,
      rate_window_secs: 3600,
    }),
    "OpenCode Go: 0% of 5-hour limit used",
  )
  assert.equal(
    accountUsageSummaryLine({
      unit_kind: "subscription",
      meter_id: "go/monthly",
      meter_label: "OpenCode Go monthly",
      used_percent: 51,
      percent_per_hour: 2.5,
      total_tokens: 120_000,
      tokens_per_hour: 40_000,
      rate_window_secs: 3600,
    }),
    "OpenCode Go: 51% of monthly limit used",
  )
  assert.equal(
    accountUsageSummaryLine({
      unit_kind: "subscription",
      meter_id: "5h",
      meter_label: "5-hour window",
      used_percent: 24,
      percent_per_hour: 6.5,
      total_tokens: 45_000,
      tokens_per_hour: 90_000,
      rate_window_secs: 3600,
    }),
    "24% of 5-hour limit used",
  )
})

test("row 1095: accountUsageFreshness and accountUsageReadingView compute reading age and exact window/reset staleness boundaries", async () => {
  const { accountUsageFreshness, isAccountUsageStale } = await import("./usage-reference.js")
  const { accountUsageReadingView } = await import("./usage-consumption-view.js")
  const t0 = 1_700_000_000_000
  const fiveHoursMs = 300 * 60_000
  const subSummary = {
    unit_kind: "subscription" as const,
    meter_id: "300",
    meter_label: "5-hour",
    used_percent: 38,
    percent_per_hour: 4,
    total_tokens: 10_000,
    tokens_per_hour: 5_000,
    rate_window_secs: 3600,
  }
  const subAccount = {
    provider: "claude",
    profile_id: "work",
    label: "Work",
    account_id: "work",
    auth_state: "authenticated",
    services: [],
    usage: {
      availability: "available",
      observed_at_ms: t0 - 60_000,
      meters: [
        { meter_id: "10080", label: "Weekly", kind: "rolling_limit", scope: "account", window_duration_minutes: 10080, used_percent: 10, observed_at_ms: t0 + 10_000 },
        { meter_id: "300", label: "5-hour", kind: "rolling_limit", scope: "account", window_duration_minutes: 300, used_percent: 38, resets_at_ms: t0 + fiveHoursMs + 60_000, observed_at_ms: t0 },
      ],
    },
    summary: subSummary,
  }
  const freshness = accountUsageFreshness(subAccount)
  assert.deepEqual(freshness, {
    observedAtMs: t0,
    windowMs: fiveHoursMs,
    resetsAtMs: t0 + fiveHoursMs + 60_000,
    availabilityStale: false,
  })
  // Exact window boundary: <= windowMs is fresh, > windowMs is stale.
  assert.equal(isAccountUsageStale(freshness!, t0 - 5_000), false, "minor clock skew behind kernel stays fresh")
  assert.equal(isAccountUsageStale(freshness!, t0 + fiveHoursMs - 1), false)
  assert.equal(isAccountUsageStale(freshness!, t0 + fiveHoursMs), false)
  assert.equal(isAccountUsageStale(freshness!, t0 + fiveHoursMs + 1), true)

  // Reset boundary: resetsAtMs - 1 fresh, resetsAtMs stale.
  const resetFreshness = { observedAtMs: t0, windowMs: fiveHoursMs, resetsAtMs: t0 + 60_000, availabilityStale: false }
  assert.equal(isAccountUsageStale(resetFreshness, t0 + 59_999), false)
  assert.equal(isAccountUsageStale(resetFreshness, t0 + 60_000), true)

  // Kernel availability="stale" always marks stale.
  const kernelStale = accountUsageFreshness({ ...subAccount, usage: { ...subAccount.usage, availability: "stale" } })
  assert.equal(isAccountUsageStale(kernelStale!, t0 + 1_000), true)

  // Reading view formats age and stale flag cleanly.
  const freshView = accountUsageReadingView(subSummary, freshness!, t0 + 5 * 60_000)
  assert.equal(freshView?.summaryText, "38% of 5-hour limit used")
  assert.equal(freshView?.ageText, "5 min ago")
  assert.equal(freshView?.stale, false)

  const staleView = accountUsageReadingView(subSummary, freshness!, t0 + fiveHoursMs + 60 * 60_000)
  assert.equal(staleView?.ageText, "6 h ago")
  assert.equal(staleView?.stale, true)
  assert.match(staleView?.title ?? "", /Stale reading/)

  // Credit summary is computed fresh on request from turn history: never dated by meter/usage.observed_at_ms or rate_window_secs,
  // and never poisoned by an expired rolling meter alongside a fresh credit meter.
  const creditSummary = { unit_kind: "credit" as const, currency: "USD", spend_nanodollars: "1000000000", total_tokens: 1000, tokens_per_hour: 500, rate_window_secs: 3600 }
  const idleCreditFreshness = accountUsageFreshness({
    provider: "codex",
    profile_id: "payg",
    label: "PAYG",
    account_id: "payg",
    auth_state: "authenticated",
    services: [],
    usage: { availability: "available", observed_at_ms: t0, meters: [] },
    summary: creditSummary,
  })
  assert.equal(idleCreditFreshness, null, "fresh turn-ledger credit summary has no meter staleness")
  const idleCreditView = accountUsageReadingView(creditSummary, idleCreditFreshness ?? undefined, t0 + 3 * 3_600_000)
  assert.equal(idleCreditView?.ageText, null)
  assert.equal(idleCreditView?.stale, false)

  const creditWithExpiredRolling = accountUsageFreshness({
    provider: "codex",
    profile_id: "payg-mixed",
    label: "PAYG Mixed",
    account_id: "payg-mixed",
    auth_state: "authenticated",
    services: [],
    usage: {
      availability: "available",
      observed_at_ms: t0,
      meters: [
        { meter_id: "300", label: "5-hour", kind: "rolling_limit", scope: "account", window_duration_minutes: 300, resets_at_ms: t0 - 60_000, state: "unknown", observed_at_ms: t0 },
        { meter_id: "credits", label: "Credits", kind: "credit_balance", scope: "account", remaining: 12, unit: "USD", observed_at_ms: t0 },
      ],
    },
    summary: creditSummary,
  })
  assert.equal(creditWithExpiredRolling, null, "expired rolling meter never marks a request-computed credit line stale")

  const staleCreditFreshness = accountUsageFreshness({
    provider: "codex",
    profile_id: "payg-stale",
    label: "PAYG Stale",
    account_id: "payg-stale",
    auth_state: "authenticated",
    services: [],
    usage: { availability: "stale", observed_at_ms: t0, meters: [] },
    summary: creditSummary,
  })
  assert.deepEqual(staleCreditFreshness, { observedAtMs: null, windowMs: null, resetsAtMs: null, availabilityStale: true })
  const staleCreditView = accountUsageReadingView(creditSummary, staleCreditFreshness ?? undefined, t0 + 60_000)
  assert.equal(staleCreditView?.ageText, null, "stale credit summary shows no misleading meter age")
  assert.equal(staleCreditView?.stale, true)

  // Remembered snapshot (kernel not yet answered / offline) marks even a credit summary stale.
  const rememberedCredit = accountUsageFreshness({
    provider: "codex",
    profile_id: "payg-remembered",
    label: "PAYG Remembered",
    account_id: "payg-remembered",
    auth_state: "authenticated",
    services: [],
    usage: { availability: "available", observed_at_ms: t0, meters: [] },
    summary: creditSummary,
  }, { remembered: true })
  assert.equal(isAccountUsageStale(rememberedCredit ?? undefined, t0 + 1_000), true)
})

test("row 2368: usage read withheld by device_locked does not retry while locked and refreshes once on unlock", async () => {
  const timers = manualTimers()
  let locked = true
  const { links, openViewLink } = linkFactory(() => {
    if (locked) return Object.assign(new Error("This device is locked."), { code: "device_locked", kernelRefused: true })
    return accountsReply()
  })
  const usage = providerUsageForNavigator(
    { kernels: kernelsOf(readyKernel("k", "Phone")), agents: createStore<AgentsState>({}), directoryPhase, accountIdentities, openViewLink },
    { storage: memoryStorage(), principal: "u" },
    { retryDelaysMs: [1_000, 2_000], schedule: timers.schedule },
  )
  usage.start()
  try {
    await settle()
    assert.equal(links.length, 1)
    assert.equal(links[0]!.requests.length, 1)
    assert.equal(usage.state.get().error, null, "device_locked does not surface a usage error")
    for (let i = 0; i < 5; i++) { timers.fire(); await settle() }
    assert.equal(links.length, 1, "openUsage does not tear down and reopen view links while locked")
    assert.equal(links[0]!.requests.length, 1, "no GetProviderUsageSnapshot retries while locked")
    locked = false
    links[0]!.emit({ event: "transport_resumed", session_id: "__kernel_resources__", resumed_from_event_id: null, source: "device_unlocked" } as never)
    await settle()
    assert.equal(links[0]!.requests.length, 2, "device_unlocked triggers one fresh usage read")
    assert.equal(usage.state.get().providers.length, 1)
  } finally { usage.close() }
})

test("row 2368: unlock overtaking an in-flight device_locked usage read immediately refreshes once the refusal settles", async () => {
  let rejectInFlight!: (error: Error) => void
  let calls = 0
  const link = new FakeLink(kernelId("k"))
  link.setStatus({ state: "ready", protocol: 1041 })
  link.answer = () => {
    calls++
    if (calls === 1) return new Promise((_, reject) => { rejectInFlight = reject })
    return accountsReply()
  }
  const usage = providerUsageReference(link)
  try {
    await settle()
    assert.equal(calls, 1)
    link.emit({ event: "transport_resumed", session_id: "__kernel_resources__", resumed_from_event_id: null, source: "device_unlocked" } as never)
    rejectInFlight(Object.assign(new Error("This device is locked."), { code: "device_locked", kernelRefused: true }))
    await settle()
    assert.equal(calls, 2, "unlock while in-flight triggers a fresh usage read after the stale refusal")
    assert.equal(usage.state.get().snapshot?.length, 1)
    assert.equal(usage.state.get().error, null)
  } finally { usage.close() }
})
