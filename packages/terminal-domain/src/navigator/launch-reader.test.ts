// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { announcesMissedEvents, kernelResourcesSentinel, uiSurfaceSentinel, type KernelEventRecord, type KernelLink } from "../platform/kernel-link.js"
import { recordedKernelReply } from "../kernel-wire/recorded-kernel-wire.fixture.js"
import type { KernelLaunch } from "./launch-store.js"
import { startLaunchReader } from "./launch-reader.js"
import { profileChoices } from "../prompt/profile-choices.js"
import { createWorktreeValue } from "../launch/new-room-form.js"

const catalogSnapshotReply = (revision: string) => {
  const reply = recordedKernelReply("client-catalog-snapshot")
  reply.ClientCatalogSnapshot.snapshot.revisions = { provider_accounts: revision, provider_catalog: revision, provider_commands: revision, terminal_commands: revision }
  reply.ClientCatalogSnapshot.snapshot.provider_catalog = { all: [], connected: [], default: {} }
  reply.ClientCatalogSnapshot.snapshot.provider_accounts = []
  return reply
}

const emptyProviderCatalogReply = () => {
  const reply = recordedKernelReply("provider-catalog")
  reply.ProviderCatalog.catalog = { all: [], connected: [], default: {} }
  return reply
}

const settle = () => new Promise<void>(resolve => setImmediate(resolve))

for (const launchWorkspace of [false, true]) test(`stale worktrees reconcile ${launchWorkspace ? "the launch workspace without shadowing it" : "another agent workspace on background warms"}`, async () => {
  let now = 0
  let current: KernelLaunch = { target: launchWorkspace ? { workspace_id: "workspace", directory: "/main" } : null, defaults: null, catalog: null, projects: null, worktrees: null }
  let paths = ["/main"]
  let release: (() => void) | undefined
  let gate: Promise<void> | undefined
  let reads = 0
  const link = { status: () => ({ state: "ready", protocol: 636 }), send: async (request: Record<string, unknown>) => {
    if ("ListWorkspaceWorktrees" in request) {
      reads++
      await gate
      return { WorkspaceWorktreesListed: { workspace_empty: false, workspace_id: "workspace", worktrees: paths.map(path => ({ path })) } }
    }
    return {}
  } } as unknown as KernelLink
  const reader = startLaunchReader({ link, now: () => now, schedule: () => () => {}, freshMs: 30_000, current: () => current, update: patch => { current = { ...current, ...patch } }, live: () => true })
  const choices = () => profileChoices(current, { workspaceId: "workspace" } as Parameters<typeof profileChoices>[1], "worktree").map(choice => choice.value).filter(value => value !== createWorktreeValue)
  reader.warm(undefined, "workspace"); await settle()
  assert.deepEqual(choices(), ["/main"])
  const firstReads = reads
  now = 29_999
  reader.warm(undefined, "workspace"); await settle()
  assert.equal(reads, firstReads, "reopening while fresh does not refetch")
  paths = ["/main", "/added"]
  now = 30_000
  gate = new Promise(resolve => { release = resolve })
  reader.warm()
  const refreshing = reads
  for (let i = 0; i < 10; i++) reader.warm(undefined, "workspace")
  assert.equal(reads, refreshing, "only one refresh runs per workspace")
  assert.deepEqual(choices(), ["/main"], "the cached choices survive the pending refresh")
  release!(); await settle()
  assert.deepEqual(choices(), ["/main", "/added"], "a workspace entry cannot hide the refreshed list")
  assert.equal(reads, firstReads + 1, "background warmth refreshes each stale workspace once")
  const freshReads = reads
  reader.warm(undefined, "workspace"); await settle()
  assert.equal(reads, freshReads)
})
test("the shared catalog warms account and workspace scopes once, then reconciles revisions without clearing data", async () => {
  let current: KernelLaunch = { target: null, defaults: null, catalog: null, projects: null, worktrees: null }
  let revision = "one", fail = false
  const requests: Record<string, unknown>[] = []
  const link = { status: () => ({ state: "ready", protocol: 636 }), send: async (request: Record<string, unknown>) => {
    requests.push(request)
    if (fail) throw new Error("offline")
    if ("ListWorkspaceWorktrees" in request) { const workspace = (request.ListWorkspaceWorktrees as { workspace_id: string }).workspace_id; return { WorkspaceWorktreesListed: { workspace_empty: false, workspace_id: workspace, worktrees: [{ path: "/" + workspace }] } } }
    if ("GetUserConfig" in request) return { UserConfig: { config: {} } }
    return catalogSnapshotReply(revision)
  } } as unknown as KernelLink
  const reader = startLaunchReader({ link, now: () => 1, schedule: () => () => {}, freshMs: 30_000, current: () => current, update: patch => { current = { ...current, ...patch } }, live: () => true })
  const scope = { provider: "codex", account: "work", workerKernelId: "worker" }
  reader.warm(scope, "workspace"); await settle()
  const count = requests.length
  reader.warm(scope, "workspace"); await settle()
  assert.equal(requests.length, count, "revisiting an agent does not refetch its catalog")
  const scoped = requests.filter(request => "GetClientCatalogSnapshot" in request).map(request => request.GetClientCatalogSnapshot as { scope: { execution_location: unknown } })
  assert.ok(scoped.some(request => JSON.stringify(request.scope.execution_location) === JSON.stringify({ kind: "worker", kernel_ref: "worker" })))
  assert.equal(current.workspaceWorktrees?.workspace?.list[0]?.path, "/workspace")
  const held = current.accountCatalogs!['["codex","work","worker"]']
  fail = true; reader.hear({ event: "client_catalog_changed" }); await settle()
  assert.ok(current.accountCatalogs!['["codex","work","worker"]'] === held, "a failed reconciliation keeps the known catalog")
  fail = false; revision = "two"; reader.hear({ event: "client_catalog_changed" }); await settle()
  assert.equal(current.accountCatalogs!['["codex","work","worker"]']?.revisions?.provider_catalog, "two")
  reader.warm(scope, "another"); await settle()
  assert.equal(current.workspaceWorktrees?.another?.list[0]?.path, "/another")
})

function failingKernel() {
  let answering = false
  const sent: Record<string, unknown>[] = []
  const link = { status: () => ({ state: "ready", protocol: 636 }), send: async (request: Record<string, unknown>) => {
    sent.push(request)
    if (!answering) throw new Error("unsupported provider `dev-stub`")
    if ("ListWorkspaceWorktrees" in request) return { WorkspaceWorktreesListed: { workspace_empty: false, workspace_id: "workspace", worktrees: [{ path: "/main" }] } }
    if ("GetUserConfig" in request) return { UserConfig: { config: {} } }
    return catalogSnapshotReply("a")
  } } as unknown as KernelLink
  let now = 0
  /** The clock runs only when a test moves it; timers fire in order as it passes them. */
  const timers: { at: number; run: () => void }[] = []
  const schedule = (run: () => void, delayMs: number) => { const timer = { at: now + delayMs, run }; timers.push(timer); return () => { const at = timers.indexOf(timer); if (at >= 0) timers.splice(at, 1) } }
  let current: KernelLaunch = { target: { workspace_id: "workspace", directory: "/main" }, defaults: null, catalog: null, projects: null, worktrees: null }
  const reader = startLaunchReader({ link, now: () => now, schedule, random: () => 0, freshMs: 30_000, current: () => current, update: patch => { current = { ...current, ...patch } }, live: () => true })
  const due = (end: number) => timers.filter(timer => timer.at <= end).sort((a, b) => a.at - b.at)[0]
  return {
    reader, sent, answer: () => { answering = true }, silence: () => { answering = false }, current: () => current,
    /** Moves the clock without any warm, so only timers the reader set for itself can read. */
    async advance(ms: number) {
      const end = now + ms
      for (let next = due(end); next; next = due(end)) { timers.splice(timers.indexOf(next), 1); now = Math.max(now, next.at); next.run(); await settle() }
      now = end
    },
    /** The shell warms on every Room snapshot and every prompt focus: ten times a second here. */
    async warmFor(ms: number, scope?: { provider: string; account: string }) {
      for (const end = now + ms; now < end; now += 100) { reader.warm(scope, "workspace"); await settle() }
    },
  }
}

test("a catalog read the kernel keeps refusing is not repeated on every warm", async () => {
  const kernel = failingKernel()
  const scope = { provider: "dev-stub", account: "default" }
  await kernel.warmFor(60_000, scope)
  const attempts = kernel.sent.length
  assert.ok(attempts <= 40, `${attempts} reads in a minute of warming; each part backs off, ${kernel.sent.map(r => Object.keys(r)[0]).join(",").slice(0, 200)}`)
  assert.ok(kernel.sent.filter(request => "GetClientCatalogSnapshot" in request).length >= 4, "it still tries again after each wait")
})

test("a refused catalog is read again within seconds of the kernel answering, and at once on a catalog change", async () => {
  const kernel = failingKernel()
  const scope = { provider: "dev-stub", account: "default" }
  await kernel.warmFor(30_000, scope)
  kernel.answer()
  const before = kernel.sent.length
  await kernel.warmFor(20_000, scope)
  assert.ok(kernel.current().accountCatalogs?.[JSON.stringify(["dev-stub", "default"])], "the scope is loaded once the kernel answers")
  assert.ok(kernel.sent.length > before)

  const again = failingKernel()
  await again.warmFor(30_000, scope)
  again.answer()
  again.reader.hear({ event: "client_catalog_changed" }); await settle()
  assert.ok(again.current().accountCatalogs?.[JSON.stringify(["dev-stub", "default"])], "a catalog change is read inside the wait")
})

test("a warm during the wait after a failed read leads to one read when the wait ends", async () => {
  const kernel = failingKernel()
  const scope = { provider: "dev-stub", account: "default" }
  kernel.reader.warm(scope, "workspace"); await settle()
  assert.equal(kernel.current().accountCatalogs?.[JSON.stringify(["dev-stub", "default"])], undefined)
  kernel.answer()
  await kernel.advance(100)
  kernel.reader.warm(scope, "workspace"); await settle()
  assert.equal(kernel.current().accountCatalogs?.[JSON.stringify(["dev-stub", "default"])], undefined, "the wait is still running")
  await kernel.advance(2_000)
  assert.ok(kernel.current().accountCatalogs?.[JSON.stringify(["dev-stub", "default"])], "the scope is read when the wait ends, without another warm")
  assert.ok(kernel.current().catalog && kernel.current().worktrees && kernel.current().defaults, "so are the catalog, the worktrees and the defaults")
})

test("a read that keeps failing is retried by the reader on pauses that grow to a ceiling, and goes on at the ceiling", async () => {
  const kernel = failingKernel()
  kernel.reader.warm(undefined, "workspace"); await settle()
  await kernel.advance(100)
  kernel.reader.warm(undefined, "workspace"); await settle()
  await kernel.advance(20_000)
  const sent = kernel.sent.length
  await kernel.advance(300_000)
  const later = kernel.sent.length - sent
  assert.ok(later >= 3 * 8, `${later} reads in five minutes: the reader must not stop asking while the kernel does not answer`)
  assert.ok(later <= 3 * 11, `${later} reads in five minutes: no faster than the 30 s ceiling for each of the three parts`)
})

// The owner's stalled kernel: SIGSTOP for 10, 15 and 30 s left the Prompt bar on wrong values for good, because the reader
// gave up after its third retry (about 7 s) and waited for a pointer move to warm it again.
test("a kernel silent for longer than the first retries is read again by itself once it answers, with no warm from outside", async () => {
  const kernel = failingKernel()
  kernel.reader.warm(); await settle()
  await kernel.advance(40_000)
  assert.equal(kernel.current().catalog, null)
  kernel.answer()
  await kernel.advance(35_000)
  assert.ok(kernel.current().catalog && kernel.current().defaults && kernel.current().worktrees, "the defaults, the catalog and the worktrees arrive within one ceiling pause of the answer")
})

test("a failed read leaves what the reader knew, and a kernel that did not answer is no kernel that answered with nothing", async () => {
  const kernel = failingKernel()
  kernel.answer(); kernel.reader.warm(); await settle()
  const known = kernel.current()
  assert.ok(known.catalog && known.defaults)
  kernel.silence(); kernel.reader.hear({ event: "client_catalog_changed" }); await settle()
  await kernel.advance(20_000)
  assert.equal(kernel.current().catalog, known.catalog, "the catalog read failed: the last one stays")
  assert.equal(kernel.current().defaults, known.defaults, "so do the defaults")
  const fresh = failingKernel()
  fresh.reader.warm(); await settle(); await fresh.advance(20_000)
  assert.equal(fresh.current().defaults, null, "a kernel that never answered has no defaults: nothing says it has no configured provider")
})

test("a link that is back reads at once what failed while it was away, not after the pause of its last failure", async () => {
  const kernel = failingKernel()
  kernel.reader.warm(); await settle()
  await kernel.advance(60_000)
  kernel.answer()
  kernel.reader.linkReturned(); await settle()
  assert.ok(kernel.current().catalog && kernel.current().defaults && kernel.current().worktrees, "everything is read at once")
})

test("a part the kernel failed to answer is read again by itself on its growing pause, with no other warm", async () => {
  let now = 0
  const timers: { readonly run: () => void; readonly delayMs: number; cancelled: boolean }[] = []
  let current: KernelLaunch = { target: null, defaults: null, catalog: null, projects: null, worktrees: null }
  let catalogReads = 0, failing = 2
  const link = { status: () => ({ state: "ready", protocol: 500 }), send: async (request: Record<string, unknown>) => {
    if ("GetUserConfig" in request) return { UserConfig: { config: { providers: { default: "codex" } } } }
    if ("GetProviderCatalog" in request) {
      catalogReads++
      if (failing > 0) { failing--; throw new Error("The machine did not answer in time.") }
      return emptyProviderCatalogReply()
    }
    return {}
  } } as unknown as KernelLink
  const reader = startLaunchReader({ link, now: () => now, random: () => 0, schedule: (run, delayMs) => { const timer = { run, delayMs, cancelled: false }; timers.push(timer); return () => { timer.cancelled = true } }, freshMs: 30_000, current: () => current, update: patch => { current = { ...current, ...patch } }, live: () => true })
  const fireNext = async () => {
    const next = timers.find(timer => !timer.cancelled)
    assert.ok(next, "a retry is waiting on a timer of its own")
    next.cancelled = true; now += next.delayMs; next.run(); await settle()
    return next.delayMs
  }
  reader.warm(); await settle()
  assert.equal(catalogReads, 1)
  assert.equal(current.catalog, null)
  assert.equal(await fireNext(), 1_000)
  assert.equal(catalogReads, 2, "the first pause ends and the part is read again")
  assert.equal(current.catalog, null)
  assert.equal(await fireNext(), 2_000, "each failure waits twice as long")
  assert.equal(catalogReads, 3)
  assert.ok(current.catalog, "once the kernel answers the part is there, and nothing is scheduled again")
  assert.equal(timers.filter(timer => !timer.cancelled).length, 0)
})

// The control socket of a stalled kernel can drop the answer to a read for good; a read nobody answers must not keep its part unread.
test("a read the kernel never answers is given up after a bound and read again on the pauses, with no warm from outside", async () => {
  let now = 0
  const timers: { readonly run: () => void; readonly delayMs: number; cancelled: boolean }[] = []
  let current: KernelLaunch = { target: null, defaults: null, catalog: null, projects: null, worktrees: null }
  let catalogReads = 0, silent = true
  const link = { status: () => ({ state: "ready", protocol: 500 }), send: (request: Record<string, unknown>) => {
    if ("GetUserConfig" in request) return Promise.resolve({ UserConfig: { config: { providers: { default: "codex" } } } })
    if ("GetProviderCatalog" in request) {
      catalogReads++
      return silent ? new Promise<never>(() => {}) : Promise.resolve(emptyProviderCatalogReply())
    }
    return Promise.resolve({})
  } } as unknown as KernelLink
  const reader = startLaunchReader({ link, now: () => now, random: () => 0, schedule: (run, delayMs) => { const timer = { run, delayMs, cancelled: false }; timers.push(timer); return () => { timer.cancelled = true } }, freshMs: 30_000, current: () => current, update: patch => { current = { ...current, ...patch } }, live: () => true })
  const fireNext = async () => {
    const next = timers.find(timer => !timer.cancelled)
    assert.ok(next, "the reader waits on a timer of its own")
    next.cancelled = true; now += next.delayMs; next.run(); await settle()
    return next.delayMs
  }
  reader.warm(); await settle()
  assert.equal(catalogReads, 1)
  const bound = await fireNext()
  assert.ok(bound >= 5_000 && bound <= 30_000, `the wait for an answer is bounded (${bound} ms)`)
  assert.equal(await fireNext(), 1_000, "a read nobody answered waits the first pause, like a failed one")
  assert.equal(catalogReads, 2)
  silent = false
  await fireNext()
  await fireNext()
  assert.ok(current.catalog, "once the kernel answers the part is there")
})

/**
 * A kernel whose answers take different times to fail, on a virtual clock that moves only when a test moves it.
 * Requests and the reader's timers complete in time order, so a read that fails at 2.1 s and one that fails at 0.3 s end
 * out of step, as they do against a real kernel, and the pauses between retries carry a different jitter each time.
 */
function staggeredKernel(seed: number) {
  let now = 0, state = seed
  const random = () => { state = (state * 1103515245 + 12345) % 2147483648; return state / 2147483648 }
  const sent: Record<string, unknown>[] = []
  const queue: { at: number; run: () => void }[] = []
  const enqueue = (delayMs: number, run: () => void) => { const item = { at: now + delayMs, run }; queue.push(item); return () => { const at = queue.indexOf(item); if (at >= 0) queue.splice(at, 1) } }
  const link = { status: () => ({ state: "ready", protocol: 636 }), send: (request: Record<string, unknown>) => {
    sent.push(request)
    return new Promise<never>((_resolve, reject) => { enqueue(50 + Math.floor(random() * 2_500), () => reject(new Error("The machine did not answer in time."))) })
  } } as unknown as KernelLink
  let current: KernelLaunch = { target: { workspace_id: "workspace", directory: "/main" }, defaults: null, catalog: null, projects: null, worktrees: null }
  const reader = startLaunchReader({ link, now: () => now, schedule: (run, delayMs) => enqueue(delayMs, run), random, freshMs: 30_000, current: () => current, update: patch => { current = { ...current, ...patch } }, live: () => true })
  return {
    reader, sent,
    /** Moves the clock without any warm, so only timers the reader set for itself can read. */
    async advance(ms: number) {
      const end = now + ms
      for (;;) {
        const next = queue.filter(item => item.at <= end).sort((a, b) => a.at - b.at)[0]
        if (!next) break
        queue.splice(queue.indexOf(next), 1); now = Math.max(now, next.at); next.run(); await settle()
      }
      now = end
    },
  }
}

for (const seed of [1, 7, 42, 2024]) test(`reads that fail at different times with jittered pauses keep their ceiling pace, whatever the order (seed ${seed})`, async () => {
  const kernel = staggeredKernel(seed)
  kernel.reader.warm({ provider: "dev-stub", account: "default" }, "workspace"); await settle()
  await kernel.advance(120_000)
  const spent = kernel.sent.length
  await kernel.advance(20 * 60_000)
  const later = kernel.sent.length - spent
  // Five things are read (defaults, catalog, worktrees, the workspace, the account's catalog): each at most once per ceiling pause (30 s).
  assert.ok(later <= 5 * (20 * 60 / 30) + 5, `${later} reads in twenty minutes for five parts, more than one per 30 s each`)
  assert.ok(later >= 5 * (20 * 60 / 40), `${later} reads in twenty minutes for five parts: the reader stopped asking while the kernel was silent`)
})

test("a warm from outside during a pause adds no read, and a replay gap gives every part its first pause again", async () => {
  const kernel = failingKernel()
  const requests = () => kernel.sent.length
  kernel.reader.warm(); await settle()
  await kernel.advance(8_000)
  assert.equal(requests(), 3 * 4, "the defaults, the catalog and the worktrees are each read at once and again after 1 s, 2 s and 4 s")
  const before = requests()
  kernel.reader.warm(); await settle()
  assert.equal(requests(), before, "the last failure's pause is still running")
  const later = requests()
  kernel.reader.hear({ event: "replay_gap" }); kernel.reader.warm(); await settle()
  assert.equal(requests() - later, 3, "a gap in the kernel's events reads each part again at once")
})

// Row 264: a carrier switch (relay <-> direct) moves the subscriptions and resumes them from their cursor, so nothing was missed and the
// reader keeps what it has. A resume without a cursor, a reconnect after a lost socket and a replay gap still confirm everything again.
test("a carrier switch resumed from its cursor does not re-read the catalog or worktrees; a lost link still does", async () => {
  let current: KernelLaunch = { target: null, defaults: null, catalog: null, projects: null, worktrees: null }
  const requests: Record<string, unknown>[] = []
  const link = { status: () => ({ state: "ready", protocol: 636 }), send: async (request: Record<string, unknown>) => {
    requests.push(request)
    if ("ListWorkspaceWorktrees" in request) { const workspace = (request.ListWorkspaceWorktrees as { workspace_id: string }).workspace_id; return { WorkspaceWorktreesListed: { workspace_empty: false, workspace_id: workspace, worktrees: [{ path: "/" + workspace }] } } }
    if ("GetUserConfig" in request) return { UserConfig: { config: {} } }
    return catalogSnapshotReply("one")
  } } as unknown as KernelLink
  const reader = startLaunchReader({ link, now: () => 1, schedule: () => () => {}, freshMs: 30_000, current: () => current, update: patch => { current = { ...current, ...patch } }, live: () => true })
  reader.warm({ provider: "codex", account: "work" }, "workspace"); await settle()
  const warmed = requests.length
  assert.ok(warmed > 0)
  reader.hear({ event: "transport_resumed", session_id: "session-1", resumed_from_event_id: 42, source: "carrier_switch" } as never); await settle()
  reader.warm({ provider: "codex", account: "work" }, "workspace"); await settle()
  assert.equal(requests.length, warmed, "a carrier switch resumed from its cursor reads nothing again")
  for (const event of [
    { event: "transport_resumed", session_id: "session-1", resumed_from_event_id: null, source: "carrier_switch" },
    { event: "transport_resumed", session_id: "session-1", resumed_from_event_id: 42, source: "client_reconnect" },
    { event: "transport_reconnect_completed", session_id: "session-1" },
    { event: "replay_gap" },
  ]) {
    const before = requests.length
    reader.hear(event as never); await settle()
    reader.warm({ provider: "codex", account: "work" }, "workspace"); await settle()
    assert.ok(requests.length > before, `${JSON.stringify(event)} confirms the catalog again`)
  }
})

test("failed worktree reads record workspaceWorktreeProblems and clear them on recovery", async () => {
  let current: KernelLaunch = { target: { workspace_id: "default-ws", directory: "/default" }, defaults: null, catalog: null, projects: null, worktrees: null }
  let fail = true
  const link = { status: () => ({ state: "ready", protocol: 636 }), send: async (request: Record<string, unknown>) => {
    if ("ListWorkspaceWorktrees" in request) {
      const workspace = (request.ListWorkspaceWorktrees as { workspace_id: string }).workspace_id
      if (fail) throw new Error(`failed:${workspace}`)
      return { WorkspaceWorktreesListed: { workspace_empty: false, workspace_id: workspace, worktrees: [{ path: workspace }] } }
    }
    if ("GetUserConfig" in request) return { UserConfig: { config: {} } }
    return catalogSnapshotReply("one")
  } } as unknown as KernelLink
  const reader = startLaunchReader({ link, now: () => 1, schedule: () => () => {}, freshMs: 30_000, current: () => current, update: patch => { current = { ...current, ...patch } }, live: () => true })
  reader.warm(undefined, "/other"); await settle()
  assert.equal(current.workspaceWorktreeProblems?.["default-ws"], "failed:default-ws")
  assert.equal(current.workspaceWorktreeProblems?.["/other"], "failed:/other")
  fail = false
  reader.worktreesChanged(); await settle()
  assert.equal(current.workspaceWorktreeProblems?.["default-ws"], undefined)
  assert.equal(current.workspaceWorktreeProblems?.["/other"], undefined)
  assert.equal(current.worktrees?.workspaceId, "default-ws")
  assert.equal(current.workspaceWorktrees?.["/other"]?.workspaceId, "/other")
})

test("provider_profile_unavailable stops retrying a dead scope, prunes stale cached scopes, and skips local scopes missing from loaded accounts", async () => {
  let now = 0
  const timers: { at: number; run: () => void }[] = []
  const schedule = (run: () => void, delayMs: number) => {
    const timer = { at: now + delayMs, run }
    timers.push(timer)
    return () => { const at = timers.indexOf(timer); if (at >= 0) timers.splice(at, 1) }
  }
  const staleKey = JSON.stringify(["opencode", "copy-c10da2ce"])
  let current: KernelLaunch = {
    target: null,
    defaults: null,
    catalog: null,
    projects: null,
    worktrees: null,
    accountCatalogs: {
      [staleKey]: {
        catalog: { all: [], connected: [], default: {} },
        accounts: null,
        revisions: { provider_accounts: "old", provider_catalog: "old", provider_commands: "old", terminal_commands: "old" },
      },
    },
  }
  const scopedRequests: { provider: string | null; account_profiles: Record<string, string> }[] = []
  const link = {
    status: () => ({ state: "ready", protocol: 1041 }),
    send: async (request: Record<string, unknown>) => {
      if ("GetUserConfig" in request) return { UserConfig: { config: {} } }
      if ("GetClientCatalogSnapshot" in request) {
        const scope = (request.GetClientCatalogSnapshot as { scope: { provider: string | null; account_profiles: Record<string, string> } }).scope
        if (scope.provider) {
          scopedRequests.push(scope)
          if (scope.provider === "opencode" && scope.account_profiles.opencode === "copy-c10da2ce") {
            throw Object.assign(
              new Error("account profile `copy-c10da2ce` is not registered for opencode on this kernel"),
              { code: "provider_profile_unavailable", retryable: false, kernelRefused: true },
            )
          }
        }
        const reply = recordedKernelReply("client-catalog-snapshot")
        reply.ClientCatalogSnapshot.snapshot.provider_accounts = [
          { owner_user_id: "u", provider: "claude", profile_id: "copy-c10da2ce", label: "Claude Copy", origin: "transferred", is_default: true, auth_state: "authenticated" },
          { owner_user_id: "u", provider: "opencode", profile_id: "default", label: "OpenCode", origin: "default", is_default: true, auth_state: "authenticated" },
        ]
        return reply
      }
      return {}
    },
  } as unknown as KernelLink
  const reader = startLaunchReader({ link, now: () => now, schedule, random: () => 0, freshMs: 30_000, current: () => current, update: patch => { current = { ...current, ...patch } }, live: () => true })
  const advance = async (ms: number) => {
    const end = now + ms
    for (;;) {
      const next = timers.filter(timer => timer.at <= end).sort((a, b) => a.at - b.at)[0]
      if (!next) break
      timers.splice(timers.indexOf(next), 1)
      now = Math.max(now, next.at)
      next.run()
      await settle()
    }
    now = end
  }

  // First warm before catalog.accounts arrives hits provider_profile_unavailable once, then drops the stale cached scope permanently.
  reader.warm({ provider: "opencode", account: "copy-c10da2ce" }); await settle()
  assert.equal(scopedRequests.length, 1, "first attempt tries once before catalog accounts were known")
  assert.equal(current.accountCatalogs?.[staleKey], undefined, "stale cached scope is pruned after provider_profile_unavailable")

  // Repeated warms, timers over 5 minutes, linkReturned, and client_catalog_changed must NEVER hammer the kernel with that mismatched scope.
  for (let i = 0; i < 5; i++) { reader.warm({ provider: "opencode", account: "copy-c10da2ce" }); await settle() }
  await advance(300_000)
  reader.linkReturned(); await settle()
  reader.hear({ event: "client_catalog_changed" }); await settle()
  reader.warm({ provider: "opencode", account: "copy-c10da2ce" }); await settle()
  assert.equal(scopedRequests.length, 1, "unavailable/mismatched scope is never retried in a loop")

  // A valid local scope registered for claude still warms normally.
  reader.warm({ provider: "claude", account: "copy-c10da2ce" }); await settle()
  assert.equal(scopedRequests.filter(s => s.provider === "claude" && s.account_profiles.claude === "copy-c10da2ce").length, 1)
})

test("a scope refused as provider_profile_unavailable recovers after an account is added during disconnect and reconnect refreshes inventory", async () => {
  let accountAdded = false
  let current: KernelLaunch = { target: null, defaults: null, catalog: null, projects: null, worktrees: null }
  const scopedRequests: { provider: string | null; account_profiles: Record<string, string> }[] = []
  const link = {
    status: () => ({ state: "ready", protocol: 1041 }),
    send: async (request: Record<string, unknown>) => {
      if ("GetUserConfig" in request) return { UserConfig: { config: {} } }
      if ("GetClientCatalogSnapshot" in request) {
        const scope = (request.GetClientCatalogSnapshot as { scope: { provider: string | null; account_profiles: Record<string, string> } }).scope
        const reply = recordedKernelReply("client-catalog-snapshot")
        reply.ClientCatalogSnapshot.snapshot.revisions.provider_accounts = accountAdded ? "a2" : "a1"
        reply.ClientCatalogSnapshot.snapshot.revisions.provider_catalog = accountAdded ? "c2" : "c1"
        reply.ClientCatalogSnapshot.snapshot.provider_accounts = accountAdded
          ? [
              { owner_user_id: "u", provider: "opencode", profile_id: "default", label: "OpenCode", origin: "default", is_default: true, auth_state: "authenticated" },
              { owner_user_id: "u", provider: "opencode", profile_id: "added-later", label: "Added Later", origin: "transferred", is_default: false, auth_state: "authenticated" },
            ]
          : [
              { owner_user_id: "u", provider: "opencode", profile_id: "default", label: "OpenCode", origin: "default", is_default: true, auth_state: "authenticated" },
            ]
        if (scope.provider) {
          scopedRequests.push(scope)
          if (!accountAdded && scope.account_profiles.opencode === "added-later") {
            throw Object.assign(
              new Error("account profile `added-later` is not registered for opencode on this kernel"),
              { code: "provider_profile_unavailable", retryable: false, kernelRefused: true },
            )
          }
        }
        return reply
      }
      return {}
    },
  } as unknown as KernelLink
  const reader = startLaunchReader({ link, now: () => 1, schedule: () => () => {}, freshMs: 30_000, current: () => current, update: patch => { current = { ...current, ...patch } }, live: () => true })

  // Refused before the account exists.
  reader.warm({ provider: "opencode", account: "added-later" }); await settle()
  assert.equal(scopedRequests.length, 1)
  assert.equal(current.accountCatalogs?.[JSON.stringify(["opencode", "added-later"])], undefined)

  // Account is added while disconnected; reconnect emits transport_reconnect_completed (no client_catalog_changed).
  accountAdded = true
  reader.hear({ event: "transport_reconnect_completed" }); await settle()
  reader.warm({ provider: "opencode", account: "added-later" }); await settle()
  assert.equal(scopedRequests.length, 2, "explicit warm after reconnect retries the now-registered account")
  assert.ok(current.accountCatalogs?.[JSON.stringify(["opencode", "added-later"])], "scoped catalog loads once the account is present")
})

test("row 2335: device unlock keeps confirmed catalog and defaults quiet, retries withheld reads, and ignores ui_surface and non-unlock kernel_resources resumes", async () => {
  assert.equal(announcesMissedEvents({ event: "transport_resumed", session_id: uiSurfaceSentinel, resumed_from_event_id: null } as KernelEventRecord), false)
  assert.equal(announcesMissedEvents({ event: "transport_resumed", session_id: kernelResourcesSentinel, resumed_from_event_id: null } as KernelEventRecord), false)
  assert.equal(announcesMissedEvents({ event: "transport_resumed", session_id: "__room_list__", resumed_from_event_id: null, source: "device_unlocked" } as KernelEventRecord), false)
  assert.equal(announcesMissedEvents({ event: "transport_resumed", session_id: kernelResourcesSentinel, resumed_from_event_id: null, source: "device_unlocked" } as KernelEventRecord), true)

  let current: KernelLaunch = { target: { workspace_id: "ws-1", directory: "/ws-1" }, defaults: null, catalog: null, projects: null, worktrees: null }
  const requests: string[] = []
  let locked = false
  const link = {
    status: () => ({ state: "ready", protocol: 1100 }),
    send: async (request: Record<string, unknown>) => {
      const kind = Object.keys(request)[0]!
      requests.push(kind)
      if (locked) throw Object.assign(new Error("This device is locked."), { code: "device_locked" })
      if (kind === "ListWorkspaceWorktrees") return { WorkspaceWorktreesListed: { workspace_empty: false, workspace_id: "ws-1", worktrees: [{ path: "/ws-1" }] } }
      if (kind === "GetUserConfig") return { UserConfig: { config: {} } }
      return catalogSnapshotReply("one")
    },
  } as unknown as KernelLink
  const reader = startLaunchReader({ link, now: () => 1_000, schedule: () => () => {}, freshMs: 30_000, current: () => current, update: patch => { current = { ...current, ...patch } }, live: () => true })
  reader.warm({ provider: "codex", account: "work" }, "ws-1"); await settle()
  const afterInitial = requests.length
  assert.ok(afterInitial > 0)

  // Unlock after normal lock must not re-read already-confirmed catalog, defaults, scopes or fresh worktrees.
  reader.hear({ event: "transport_resumed", session_id: kernelResourcesSentinel, resumed_from_event_id: null, source: "device_unlocked" } as KernelEventRecord)
  reader.warm({ provider: "codex", account: "work" }, "ws-1"); await settle()
  assert.equal(requests.length, afterInitial, "confirmed launch data must stay quiet across device unlock")

  // Counter-check: reads withheld by device_locked at boot must recover immediately on unlock.
  let bootLaunch: KernelLaunch = { target: { workspace_id: "ws-1", directory: "/ws-1" }, defaults: null, catalog: null, projects: null, worktrees: null }
  const bootRequests: string[] = []
  locked = true
  const bootLink = {
    ...link,
    send: async (request: Record<string, unknown>) => {
      bootRequests.push(Object.keys(request)[0]!)
      return link.send(request)
    },
  } as unknown as KernelLink
  const bootReader = startLaunchReader({ link: bootLink, now: () => 1_000, schedule: () => () => {}, freshMs: 30_000, current: () => bootLaunch, update: patch => { bootLaunch = { ...bootLaunch, ...patch } }, live: () => true })
  bootReader.warm(); await settle()
  assert.equal(bootLaunch.catalog, null)
  const failedAtBoot = bootRequests.length
  locked = false
  bootReader.hear({ event: "transport_resumed", session_id: kernelResourcesSentinel, resumed_from_event_id: null, source: "device_unlocked" } as KernelEventRecord)
  bootReader.warm(); await settle()
  assert.ok(bootRequests.length > failedAtBoot && bootLaunch.catalog !== null, "withheld boot reads recover immediately on unlock")

  // Re-subscribing room_list after unlock re-emits client_catalog_changed with the same revision; must stay quiet until revision advances.
  reader.hear({ event: "client_catalog_changed", revision: 1 } as KernelEventRecord); await settle()
  const afterRev1 = requests.length
  reader.hear({ event: "client_catalog_changed", revision: 1 } as KernelEventRecord); await settle()
  assert.equal(requests.length, afterRev1, "same client_catalog_changed revision must not re-read catalog or defaults")
  reader.hear({ event: "client_catalog_changed", revision: 2 } as KernelEventRecord); await settle()
  assert.ok(requests.length > afterRev1, "higher client_catalog_changed revision must refresh catalog")

  // After a link reconnect (e.g. kernel restart while locked), process-local revision 1 must be accepted again.
  reader.linkReturned(); await settle()
  const afterLinkReturn = requests.length
  reader.hear({ event: "client_catalog_changed", revision: 1 } as KernelEventRecord); await settle()
  assert.ok(requests.length > afterLinkReturn, "linkReturned resets lastCatalogRevision so a restarted kernel's revision 1 refreshes")
})

test("row 2368: launch reads withheld by device_locked do not schedule retries while locked and resume on unlock", async () => {
  let locked = true
  const sent: Record<string, unknown>[] = []
  const link = {
    status: () => ({ state: "ready", protocol: 1041 }),
    send: async (request: Record<string, unknown>) => {
      sent.push(request)
      if (locked) throw Object.assign(new Error("This device is locked."), { code: "device_locked", kernelRefused: true })
      if ("ListWorkspaceWorktrees" in request) return { WorkspaceWorktreesListed: { workspace_empty: false, workspace_id: "workspace", worktrees: [{ path: "/main" }] } }
      if ("GetUserConfig" in request) return { UserConfig: { config: {} } }
      return catalogSnapshotReply("a")
    },
  } as unknown as KernelLink
  let now = 0
  const timers: { at: number; run: () => void }[] = []
  const schedule = (run: () => void, delayMs: number) => {
    const timer = { at: now + delayMs, run }
    timers.push(timer)
    return () => { const at = timers.indexOf(timer); if (at >= 0) timers.splice(at, 1) }
  }
  let current: KernelLaunch = { target: { workspace_id: "workspace", directory: "/main" }, defaults: null, catalog: null, projects: null, worktrees: null }
  const reader = startLaunchReader({ link, now: () => now, schedule, random: () => 0, freshMs: 30_000, current: () => current, update: patch => { current = { ...current, ...patch } }, live: () => true })
  reader.warm({ provider: "codex", account: "work" }, "workspace")
  await settle()
  const initialCount = sent.length
  assert.ok(initialCount > 0)
  assert.equal(timers.length, 0, "device_locked must not arm backoff retry timers")
  assert.equal(current.accountCatalogProblems, undefined, "device_locked does not record an account catalog problem")
  assert.equal(current.workspaceWorktreeProblems, undefined, "device_locked does not record a worktree problem")
  locked = false
  reader.hear({ event: "transport_resumed", session_id: "__kernel_resources__", resumed_from_event_id: null, source: "device_unlocked" } as never)
  reader.warm({ provider: "codex", account: "work" }, "workspace")
  await settle()
  assert.ok(sent.length > initialCount, "unlock resumes launch reads")
  assert.ok(current.catalog !== null && current.worktrees !== null)
})

test("row 2368: unlock overtaking in-flight defaults/catalog device_locked refusals re-reads them once refusals settle", async () => {
  let locked = true
  const pendingRejects: Array<(error: Error) => void> = []
  let catalogReads = 0, defaultsReads = 0
  const link = {
    status: () => ({ state: "ready", protocol: 1041 }),
    send: async (request: Record<string, unknown>) => {
      if ("GetUserConfig" in request) {
        defaultsReads++
        if (locked) return new Promise((_, reject) => { pendingRejects.push(reject) })
        return { UserConfig: { config: {} } }
      }
      if ("GetClientCatalogSnapshot" in request) {
        catalogReads++
        if (locked) return new Promise((_, reject) => { pendingRejects.push(reject) })
        return catalogSnapshotReply("u1")
      }
      return {}
    },
  } as unknown as KernelLink
  let current: KernelLaunch = { target: null, defaults: null, catalog: null, projects: null, worktrees: null }
  const reader = startLaunchReader({ link, now: () => 0, schedule: () => () => {}, random: () => 0, freshMs: 30_000, current: () => current, update: patch => { current = { ...current, ...patch } }, live: () => true })
  reader.warm()
  await settle()
  assert.equal(defaultsReads, 1)
  assert.equal(catalogReads, 1)
  // Unlock arrives while both reads are still in flight.
  locked = false
  reader.hear({ event: "transport_resumed", session_id: "__kernel_resources__", resumed_from_event_id: null, source: "device_unlocked" } as never)
  for (const reject of pendingRejects) reject(Object.assign(new Error("This device is locked."), { code: "device_locked", kernelRefused: true }))
  await settle()
  assert.equal(defaultsReads, 2, "in-flight defaults re-reads after unlock overtakes device_locked")
  assert.equal(catalogReads, 2, "in-flight catalog re-reads after unlock overtakes device_locked")
  assert.ok(current.catalog !== null)
})

test("row 3194: catalog read failure records catalogProblem and clears it on forced retry and success", async () => {
  let mode: "fail" | "locked" | "ok" = "locked"
  const link = {
    status: () => ({ state: "ready", protocol: 1041 }),
    send: async (request: Record<string, unknown>) => {
      if ("GetUserConfig" in request) return { UserConfig: { config: {} } }
      if ("GetClientCatalogSnapshot" in request) {
        if (mode === "locked") throw Object.assign(new Error("This device is locked."), { code: "device_locked", kernelRefused: true })
        if (mode === "fail") throw new Error("catalog timed out")
        return catalogSnapshotReply("r1")
      }
      return {}
    },
  } as unknown as KernelLink
  let current: KernelLaunch = { target: null, defaults: null, catalog: null, projects: null, worktrees: null }
  const reader = startLaunchReader({
    link,
    now: () => 100,
    schedule: () => () => {},
    random: () => 0,
    freshMs: 30_000,
    current: () => current,
    update: patch => { current = { ...current, ...patch } },
    live: () => true,
  })
  reader.warm()
  await settle()
  assert.equal(current.catalogProblem ?? null, null, "device_locked does not record catalogProblem")

  mode = "fail"
  reader.warm(undefined, undefined, { force: true })
  await settle()
  assert.equal(current.catalog, null)
  assert.equal(current.catalogProblem, "catalog timed out", "failed catalog read records catalogProblem")

  mode = "ok"
  reader.warm(undefined, undefined, { force: true })
  assert.equal(current.catalogProblem, null, "forced retry clears catalogProblem immediately while reading")
  await settle()
  assert.ok(current.catalog !== null, "catalog populates after retry")
  assert.equal(current.catalogProblem, null, "successful catalog read keeps catalogProblem cleared")
})

test("row 3194: linkReturned and forced Try again overtake an in-flight catalog failure without flashing catalogProblem", async () => {
  let status: "ready" | "connecting" = "ready"
  let catalogAttempts = 0
  let pendingCatalogReject: ((error: Error) => void) | null = null
  let pendingCatalogResolve: ((reply: unknown) => void) | null = null
  const link = {
    status: () => (status === "ready" ? { state: "ready", protocol: 1041 } : { state: "connecting" }),
    send: (request: Record<string, unknown>) => {
      if ("GetUserConfig" in request) return Promise.resolve({ UserConfig: { config: {} } })
      if ("GetClientCatalogSnapshot" in request) {
        catalogAttempts += 1
        return new Promise((resolve, reject) => {
          pendingCatalogResolve = resolve
          pendingCatalogReject = reject
        })
      }
      return Promise.resolve({})
    },
  } as unknown as KernelLink
  let current: KernelLaunch = { target: null, defaults: null, catalog: null, projects: null, worktrees: null }
  const reader = startLaunchReader({
    link,
    now: () => 100,
    schedule: () => () => {},
    random: () => 0,
    freshMs: 30_000,
    current: () => current,
    update: patch => { current = { ...current, ...patch } },
    live: () => true,
  })

  // 1) Break during first load and reconnect before the stale pre-break catalog read rejects.
  reader.warm()
  await settle()
  assert.equal(catalogAttempts, 1)
  assert.ok(current.defaults !== null, "defaults already arrived while catalog is still in flight")
  const firstReject = pendingCatalogReject!
  pendingCatalogReject = null
  status = "connecting"
  status = "ready"
  reader.linkReturned()
  firstReject(new Error("connection closed"))
  await settle()
  assert.equal(catalogAttempts, 2, "returned link immediately starts a fresh catalog read after stale flight fails")
  assert.equal(current.catalog, null)
  assert.equal(current.catalogProblem ?? null, null, "superseded pre-reconnect failure does not set catalogProblem")
  assert.equal(current.refreshing, true, "launch stays refreshing while the post-reconnect catalog read is in flight")

  // 2) Forced Try again while a read is already in flight overtakes its failure cleanly too.
  const secondReject = pendingCatalogReject!
  pendingCatalogReject = null
  reader.warm(undefined, undefined, { force: true })
  secondReject(new Error("stale background retry failed"))
  await settle()
  assert.equal(catalogAttempts, 3, "forced retry queues a fresh catalog read after superseded flight fails")
  assert.equal(current.catalogProblem ?? null, null, "superseded pre-click failure does not flash catalogProblem")

  pendingCatalogResolve!(catalogSnapshotReply("r1"))
  await settle()
  assert.ok(current.catalog !== null, "catalog arrives cleanly once the fresh read resolves")
  assert.equal(current.catalogProblem ?? null, null)
  assert.equal(current.refreshing, false)
})

test("row 3194: transport_resumed followed by link loss still records catalogProblem so Try again appears", async () => {
  let status: "ready" | "reconnecting" = "ready"
  let catalogAttempts = 0
  let pendingCatalogReject: ((error: Error) => void) | null = null
  let pendingCatalogResolve: ((reply: unknown) => void) | null = null
  const link = {
    status: () => (status === "ready" ? { state: "ready", protocol: 1041 } : { state: "reconnecting", reason: "lost" }),
    send: (request: Record<string, unknown>) => {
      if ("GetUserConfig" in request) return Promise.resolve({ UserConfig: { config: {} } })
      if ("GetClientCatalogSnapshot" in request) {
        catalogAttempts += 1
        return new Promise((resolve, reject) => {
          pendingCatalogResolve = resolve
          pendingCatalogReject = reject
        })
      }
      return Promise.resolve({})
    },
  } as unknown as KernelLink
  let current: KernelLaunch = { target: null, defaults: null, catalog: null, projects: null, worktrees: null }
  const reader = startLaunchReader({
    link,
    now: () => 100,
    schedule: () => () => {},
    random: () => 0,
    freshMs: 30_000,
    current: () => current,
    update: patch => { current = { ...current, ...patch } },
    live: () => true,
  })

  reader.warm()
  await settle()
  assert.equal(catalogAttempts, 1)
  // Event lane connects shortly after control lane and emits transport_resumed while the first catalog read is still in flight.
  reader.hear({ event: "transport_resumed" } as never)
  // Link then drops before the first catalog read settles.
  status = "reconnecting"
  pendingCatalogReject!(new Error("The machine did not answer in time."))
  await settle()
  assert.equal(catalogAttempts, 1, "cannot start a replacement read while disconnected")
  assert.equal(current.catalogProblem, "The machine did not answer in time.", "records catalogProblem so Could not load / Try again appears while disconnected")

  // Link returns later -> clears catalogProblem and immediately starts the fresh catalog read.
  status = "ready"
  reader.linkReturned()
  await settle()
  assert.equal(current.catalogProblem ?? null, null, "linkReturned clears catalogProblem immediately")
  assert.equal(catalogAttempts, 2, "linkReturned starts a fresh catalog read")
  pendingCatalogResolve!(catalogSnapshotReply("r1"))
  await settle()
  assert.ok(current.catalog !== null, "catalog settles cleanly after reconnect")
  assert.equal(current.catalogProblem ?? null, null)
})
