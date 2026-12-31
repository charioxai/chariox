// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { createKernelAssistantsController } from "./kernel-assistants.js"
import { assistantKey, defaultAssistantOf, type AssistantView } from "./assistants.js"
import { assistantsRequest, readAssistantsResult } from "../requests/assistants.js"
import { assistantsMinimumProtocolVersion, kernelEntrySupportsAssistants } from "../requests/assistants-support.js"
import { startNavigator } from "../navigator/navigator.js"
import { FakeDirectory, FakeLink, kernelId, reply, settle, snapshot } from "../navigator/test-support.js"
import type { KernelEventRecord } from "../platform/kernel-link.js"

const sampleView = (overrides: Partial<AssistantView> = {}): AssistantView => ({
  assistant_id: "assistant-0123456789abcdef0123456789abcdef",
  name: "Chief",
  provider: "claude",
  model: "claude-opus-5-5",
  account_profile: "work",
  effort: null,
  is_default: true,
  default_since_ms: 1_797_240_000_000,
  thread: { session_id: "hidden-18f0aa", agent_id: "agent-1" },
  machine_alias: "Studio",
  activity: "idle",
  created_at_ms: 1_797_239_000_000,
  ...overrides,
})

test("row 1134/1135: assistantsRequest and readAssistantsResult match protocol 1041 shape", () => {
  assert.equal(assistantsMinimumProtocolVersion, 1041)
  assert.deepEqual(assistantsRequest({ action: "list" }), { Assistants: { action: "list" } })
  assert.deepEqual(
    assistantsRequest({ action: "ensure_default", provider: "claude", model: "claude-opus-5-5" }),
    { Assistants: { action: "ensure_default", provider: "claude", model: "claude-opus-5-5" } },
  )
  const parsed = readAssistantsResult({ Assistants: { result: { kind: "ensured", assistant: sampleView(), created: true } } })
  assert.equal(parsed?.kind, "ensured")
  assert.equal(parsed?.kind === "ensured" && parsed.created, true)
  assert.equal(kernelEntrySupportsAssistants({ connectivity: { state: "connected", protocol: 1040 } }), false)
  assert.equal(kernelEntrySupportsAssistants({ connectivity: { state: "connected", protocol: 1041 } }), true)
})

test("row 1134/1135: Navigator populates assistants from RoomListSnapshot and room_list_rows_changed without listing hidden threads as Rooms", async () => {
  const k1 = kernelId("k1")
  const k2 = kernelId("k2")
  const directory = new FakeDirectory()
  directory.entries = [
    { kernelId: k1, displayName: "Studio", issuer: "cloud", presence: "online" },
    { kernelId: k2, displayName: "Buildbox", issuer: "cloud", presence: "online" },
  ]
  const links = new Map<string, FakeLink>()
  const k1Chief = sampleView({ assistant_id: "a-chief", name: "Chief", default_since_ms: 100, thread: { session_id: "hidden-chief", agent_id: "ag-chief" } })
  const k2Ops = sampleView({ assistant_id: "a-ops", name: "Ops", machine_alias: "Buildbox", default_since_ms: 200, activity: "working", thread: { session_id: "hidden-ops", agent_id: "ag-ops" } })

  const nav = startNavigator({
    directory,
    openKernelLink: kernelId => {
      const link = new FakeLink(kernelId)
      link.answer = request => {
        if ("GetRoomListSnapshot" in request) {
          return reply({
            ...snapshot([{ id: `room-${kernelId}`, alias: "Visible Room" }]),
            assistants: kernelId === k1 ? [k1Chief] : [k2Ops],
          })
        }
        return {}
      }
      links.set(kernelId, link)
      return link
    },
  })
  const controller = createKernelAssistantsController(nav)
  try {
    await settle()
    links.get(k1)!.setStatus({ state: "ready", protocol: 1041 })
    links.get(k2)!.setStatus({ state: "ready", protocol: 1041 })
    await settle()

    const rows = controller.rows.get()
    assert.equal(rows.length, 2)
    assert.equal(defaultAssistantOf(rows)?.name, "Ops", "newest default_since_ms across machines wins")
    // Hidden assistant threads must never appear in Room lists.
    assert.deepEqual(nav.rooms.get()[k1]?.rooms.map(r => r.id), [`room-${k1}`])
    assert.deepEqual(nav.rooms.get()[k2]?.rooms.map(r => r.id), [`room-${k2}`])

    // Live cross-client update via room_list_rows_changed without a second GetRoomListSnapshot read.
    const readsBefore = links.get(k1)!.requests.filter(r => "GetRoomListSnapshot" in r).length
    const added = sampleView({
      assistant_id: "a-research",
      name: "Research",
      is_default: false,
      default_since_ms: null,
      activity: "waiting",
      thread: { session_id: "hidden-research", agent_id: "ag-research" },
    })
    links.get(k1)!.emit({
      event: "room_list_rows_changed",
      inventory_version: "v2",
      structural_version: "s2",
      activity_revision: "a2",
      schema_version: 14,
      sessions: [],
      removed_session_ids: [],
      projects: [],
      removed_project_ids: [],
      assistants: [added],
      removed_assistant_ids: [],
    } as unknown as KernelEventRecord)
    await settle()
    assert.equal(links.get(k1)!.requests.filter(r => "GetRoomListSnapshot" in r).length, readsBefore)
    assert.deepEqual(controller.rows.get().map(r => r.name).sort(), ["Chief", "Ops", "Research"])

    // Removal via room_list_rows_changed.
    links.get(k1)!.emit({
      event: "room_list_rows_changed",
      inventory_version: "v3",
      structural_version: "s3",
      activity_revision: "a3",
      schema_version: 14,
      sessions: [],
      removed_session_ids: [],
      projects: [],
      removed_project_ids: [],
      assistants: [],
      removed_assistant_ids: ["a-research"],
    } as unknown as KernelEventRecord)
    await settle()
    assert.deepEqual(controller.rows.get().map(r => r.name).sort(), ["Chief", "Ops"])
  } finally {
    controller.dispose()
    await nav.close()
  }
})

test("row 1134/1135: kernel assistants controller executes ensure_default, create, set_default, rename, delete and guards < 1041 machines", async () => {
  const k1 = kernelId("k1")
  const kOld = kernelId("k-old")
  const directory = new FakeDirectory()
  directory.entries = [
    { kernelId: k1, displayName: "Studio", issuer: "cloud", presence: "online" },
    { kernelId: kOld, displayName: "Legacy", issuer: "cloud", presence: "online" },
  ]
  const links = new Map<string, FakeLink>()
  const stored: AssistantView[] = []
  let seq = 0
  let stamp = 1000

  const nav = startNavigator({
    directory,
    openKernelLink: kernelId => {
      const link = new FakeLink(kernelId)
      link.answer = request => {
        if ("GetRoomListSnapshot" in request) return reply({ ...snapshot([]), assistants: kernelId === k1 ? stored : [] })
        if ("Assistants" in request) {
          const action = (request as { Assistants: Record<string, unknown> }).Assistants
          if (action.action === "ensure_default") {
            const created = sampleView({
              assistant_id: `a-${++seq}`,
              name: "Assistant",
              provider: String(action.provider),
              model: typeof action.model === "string" ? action.model : null,
              account_profile: typeof action.account_profile === "string" ? action.account_profile : null,
              is_default: true,
              default_since_ms: ++stamp,
              thread: { session_id: `hidden-${seq}`, agent_id: `agent-${seq}` },
            })
            stored.push(created)
            return { Assistants: { result: { kind: "ensured", assistant: created, created: true } } }
          }
          if (action.action === "create") {
            const created = sampleView({
              assistant_id: `a-${++seq}`,
              name: String(action.name ?? `Assistant ${seq}`),
              provider: String(action.provider),
              is_default: action.make_default === true,
              default_since_ms: action.make_default === true ? ++stamp : null,
              thread: { session_id: `hidden-${seq}`, agent_id: `agent-${seq}` },
            })
            stored.push(created)
            return { Assistants: { result: { kind: "created", assistant: created } } }
          }
          if (action.action === "set_default") {
            const target = stored.find(item => item.assistant_id === action.assistant_id)!
            const updated: AssistantView = { ...target, is_default: true, default_since_ms: ++stamp }
            return { Assistants: { result: { kind: "updated", assistant: updated } } }
          }
          if (action.action === "rename") {
            const target = stored.find(item => item.assistant_id === action.assistant_id)!
            const updated: AssistantView = { ...target, name: String(action.name) }
            return { Assistants: { result: { kind: "updated", assistant: updated } } }
          }
          if (action.action === "delete") {
            return { Assistants: { result: { kind: "deleted", assistant_id: String(action.assistant_id) } } }
          }
        }
        return {}
      }
      links.set(kernelId, link)
      return link
    },
  })
  const controller = createKernelAssistantsController(nav)
  try {
    await settle()
    links.get(k1)!.setStatus({ state: "ready", protocol: 1041 })
    links.get(kOld)!.setStatus({ state: "ready", protocol: 1040 })
    await settle()

    // Old machine (< 1041, including L20 protocol 1040) refuses cleanly without sending the request.
    await assert.rejects(
      () => Promise.resolve(controller.create({ kernelId: kOld, machineName: "Legacy", provider: "claude" })),
      /Update this machine to use assistants\./,
    )
    assert.equal(links.get(kOld)!.requests.filter(r => "Assistants" in r).length, 0)

    const ensured = await controller.ensureDefault({ kernelId: k1, machineName: "Studio", provider: "codex", model: "gpt-0-demo", accountProfile: "work" })
    assert.equal(ensured.created, true)
    assert.equal(ensured.assistant.provider, "codex")
    assert.equal(ensured.assistant.session_id, "hidden-1")
    assert.equal(controller.rows.get().length, 1)

    const second = await controller.create({ kernelId: k1, machineName: "Studio", name: "Ops", provider: "claude", makeDefault: false })
    assert.equal(second.name, "Ops")
    assert.equal(controller.rows.get().length, 2)

    await controller.setDefault(assistantKey(second))
    assert.equal(defaultAssistantOf(controller.rows.get())?.id, second.id)

    await controller.rename(assistantKey(second), "Release Ops")
    assert.equal(controller.rows.get().find(r => r.id === second.id)?.name, "Release Ops")

    await controller.remove(assistantKey(second))
    assert.equal(controller.rows.get().length, 1)
  } finally {
    controller.dispose()
    await nav.close()
  }
})

test("row 2739: chosen default stays the default while its machine is away for a minute and does not jump to an older machine default", async () => {
  const k1 = kernelId("k1")
  const k2 = kernelId("k2")
  const directory = new FakeDirectory()
  directory.entries = [
    { kernelId: k1, displayName: "Studio", issuer: "cloud", presence: "online" },
    { kernelId: k2, displayName: "Buildbox", issuer: "cloud", presence: "online" },
  ]
  const links = new Map<string, FakeLink>()
  const k1Chief = sampleView({ assistant_id: "a-chief", name: "Chief", default_since_ms: 100, thread: { session_id: "hidden-chief", agent_id: "ag-chief" } })
  const k2Orch = sampleView({ assistant_id: "a-orch", name: "Orchestrator", machine_alias: "Buildbox", default_since_ms: 200, thread: { session_id: "hidden-orch", agent_id: "ag-orch" } })

  const nav = startNavigator({
    directory,
    openKernelLink: kernelId => {
      const link = new FakeLink(kernelId)
      link.answer = request => {
        if ("GetRoomListSnapshot" in request) {
          return reply({
            ...snapshot([{ id: `room-${kernelId}`, alias: "Visible Room" }]),
            assistants: kernelId === k1 ? [k1Chief] : [k2Orch],
          })
        }
        return {}
      }
      links.set(kernelId, link)
      return link
    },
  })
  const controller = createKernelAssistantsController(nav)
  try {
    await settle()
    links.get(k1)!.setStatus({ state: "ready", protocol: 1041 })
    links.get(k2)!.setStatus({ state: "ready", protocol: 1041 })
    await settle()
    assert.equal(defaultAssistantOf(controller.rows.get())?.id, "a-orch")

    // k2 restarts and drops briefly from the directory.
    directory.entries = [
      { kernelId: k1, displayName: "Studio", issuer: "cloud", presence: "online" },
    ]
    directory.changed()
    await settle()

    const duringOutage = defaultAssistantOf(controller.rows.get())
    assert.equal(duringOutage?.id, "a-orch", "default mark must stay on Orchestrator while Buildbox is away for a short time")
    assert.equal(duringOutage?.unreachable, true, "away default must be marked unreachable during outage")

    // k2 returns online.
    directory.entries = [
      { kernelId: k1, displayName: "Studio", issuer: "cloud", presence: "online" },
      { kernelId: k2, displayName: "Buildbox", issuer: "cloud", presence: "online" },
    ]
    directory.changed()
    await settle()
    links.get(k2)!.setStatus({ state: "ready", protocol: 1041 })
    await settle()
    const restored = defaultAssistantOf(controller.rows.get())
    assert.equal(restored?.id, "a-orch")
    assert.equal(restored?.unreachable, false)

    // Clearing the default clears Buildbox's default and Studio's stale default without promoting another assistant.
    const k1Cleared: string[] = []
    const k2Cleared: string[] = []
    for (const [id, cleared, list] of [[k1, k1Cleared, [k1Chief]], [k2, k2Cleared, [k2Orch]]] as const) {
      const link = links.get(id)!
      const prevAnswer = link.answer
      link.answer = request => {
        if ("Assistants" in request) {
          const req = (request as { Assistants: { action?: string; assistant_id?: string } }).Assistants
          if (req.action === "clear_default") {
            cleared.push(String(req.assistant_id))
            const base = list.find(item => item.assistant_id === req.assistant_id)!
            return { Assistants: { result: { kind: "updated", assistant: { ...base, is_default: false, default_since_ms: null } } } }
          }
        }
        return prevAnswer(request)
      }
    }
    await controller.clearDefault!(assistantKey(restored!))
    assert.deepEqual(k2Cleared, ["a-orch"])
    assert.deepEqual(k1Cleared, ["a-chief"])
    assert.equal(defaultAssistantOf(controller.rows.get()), null, "clearing default leaves no assistant marked default")
  } finally {
    controller.dispose()
    await nav.close()
  }
})

test("row 2739: away default grace window expires if the machine stays gone past the grace period", async () => {
  const k1 = kernelId("k1")
  const k2 = kernelId("k2")
  const directory = new FakeDirectory()
  directory.entries = [
    { kernelId: k1, displayName: "Studio", issuer: "cloud", presence: "online" },
    { kernelId: k2, displayName: "Buildbox", issuer: "cloud", presence: "online" },
  ]
  const links = new Map<string, FakeLink>()
  const k1Chief = sampleView({ assistant_id: "a-chief", name: "Chief", default_since_ms: 100 })
  const k2Orch = sampleView({ assistant_id: "a-orch", name: "Orchestrator", machine_alias: "Buildbox", default_since_ms: 200 })

  const nav = startNavigator({
    directory,
    openKernelLink: kernelId => {
      const link = new FakeLink(kernelId)
      link.answer = request => ("GetRoomListSnapshot" in request
        ? reply({ ...snapshot([]), assistants: kernelId === k1 ? [k1Chief] : [k2Orch] })
        : {})
      links.set(kernelId, link)
      return link
    },
  })
  let fakeNow = 10_000
  const timers: (() => void)[] = []
  const controller = createKernelAssistantsController(nav, {
    now: () => fakeNow,
    awayGraceMs: 60_000,
    schedule: run => { timers.push(run); return () => {} },
  })
  try {
    await settle()
    links.get(k1)!.setStatus({ state: "ready", protocol: 1041 })
    links.get(k2)!.setStatus({ state: "ready", protocol: 1041 })
    await settle()
    assert.equal(defaultAssistantOf(controller.rows.get())?.id, "a-orch")

    directory.entries = [{ kernelId: k1, displayName: "Studio", issuer: "cloud", presence: "online" }]
    directory.changed()
    await settle()
    assert.equal(defaultAssistantOf(controller.rows.get())?.id, "a-orch", "held inside grace window")
    assert.equal(timers.length, 1, "expiry timer scheduled")

    fakeNow += 60_000
    timers[0]!()
    assert.equal(defaultAssistantOf(controller.rows.get())?.id, "a-chief", "released after grace window expires")
  } finally {
    controller.dispose()
    await nav.close()
  }
})

test("row2739: clearDefault reports when clearing an older default on another connected machine fails", async () => {
  const k1 = kernelId("k-1")
  const k2 = kernelId("k-2")
  const k1Chief = sampleView({ assistant_id: "a-chief", name: "Chief", is_default: true, default_since_ms: 100, thread: { session_id: "hidden-chief", agent_id: "ag-chief" } })
  const k2Orch = sampleView({ assistant_id: "a-orch", name: "Orch", machine_alias: "Desk", is_default: true, default_since_ms: 200, thread: { session_id: "hidden-orch", agent_id: "ag-orch" } })
  const directory = new FakeDirectory()
  directory.entries = [
    { kernelId: k1, displayName: "Studio", issuer: "cloud", presence: "online" },
    { kernelId: k2, displayName: "Desk", issuer: "cloud", presence: "online" },
  ]
  const links = new Map<string, FakeLink>()

  const nav = startNavigator({
    directory,
    openKernelLink: kid => {
      const link = new FakeLink(kid)
      link.answer = request => {
        if ("GetRoomListSnapshot" in request) {
          return reply({ ...snapshot([]), assistants: kid === k1 ? [k1Chief] : [k2Orch] })
        }
        if ("Assistants" in request) {
          if (kid === k2) {
            return {
              Assistants: {
                result: {
                  kind: "updated",
                  assistant: sampleView({ assistant_id: "a-orch", name: "Orch", machine_alias: "Desk", is_default: false, default_since_ms: null, thread: { session_id: "hidden-orch", agent_id: "ag-orch" } }),
                },
              },
            }
          }
          throw new Error("temporary network drop")
        }
        return {}
      }
      links.set(kid, link)
      return link
    },
  })
  const controller = createKernelAssistantsController(nav)
  try {
    await settle()
    links.get(k1)!.setStatus({ state: "ready", protocol: 1127 })
    links.get(k2)!.setStatus({ state: "ready", protocol: 1127 })
    await settle()
    await assert.rejects(
      async () => { await controller.clearDefault?.(`${k2}/a-orch`) },
      /could not clear an older default on Studio/i,
    )
  } finally {
    controller.dispose()
    await nav.close()
  }
})

test("row 2739: clearing default while another machine is offline persists across reconnect, deletion, clock skew, 24h West absence, and older East", async () => {
  const west = kernelId("k-west")
  const east = kernelId("k-east")

  // Scenario A: West Juniper (2000), East Rowan (1000); East offline; clear on West -> East returns -> nobody (and propagates to East so West away for 24h still stays nobody).
  let westAssistants: AssistantView[] = [sampleView({ assistant_id: "a-juniper", name: "Juniper", machine_alias: "West", is_default: true, default_since_ms: 2_000 })]
  let westClearedAt: number | null = null
  let eastAssistants: AssistantView[] = [sampleView({ assistant_id: "a-rowan", name: "Rowan", machine_alias: "East", is_default: true, default_since_ms: 1_000 })]
  let eastClearedAt: number | null = null
  const eastClearCalls: Record<string, unknown>[] = []
  let westClock = 3_000

  const directory = new FakeDirectory()
  directory.entries = [
    { kernelId: west, displayName: "West", issuer: "cloud", presence: "online" },
    { kernelId: east, displayName: "East", issuer: "cloud", presence: "online" },
  ]
  const links = new Map<string, FakeLink>()

  const makeNav = () => startNavigator({
    directory,
    openKernelLink: kid => {
      const link = new FakeLink(kid)
      link.answer = request => {
        if ("GetRoomListSnapshot" in request) {
          return reply({
            ...snapshot([]),
            assistants: kid === west ? westAssistants : eastAssistants,
            ...((kid === west ? westClearedAt : eastClearedAt) !== null
              ? { assistant_default_cleared_at_ms: kid === west ? westClearedAt : eastClearedAt }
              : {}),
          } as ReturnType<typeof snapshot>)
        }
        if ("Assistants" in request) {
          const req = (request as { Assistants: Record<string, unknown> }).Assistants
          if (req.action === "clear_default") {
            if (kid === west) {
              const after = typeof req.after_ms === "number" ? req.after_ms : 0
              const localMax = westAssistants.reduce((m, item) => Math.max(m, item.default_since_ms ?? 0), 0)
              const floor = Math.max(localMax, westClearedAt ?? 0, after)
              westClearedAt = floor > 0 ? Math.max(westClock, floor + 1) : Math.max(westClock, 1)
              westAssistants = westAssistants.map(item => ({ ...item, is_default: false, default_since_ms: null }))
              const target = typeof req.assistant_id === "string"
                ? westAssistants.find(item => item.assistant_id === req.assistant_id) ?? null
                : null
              return { Assistants: { result: { kind: "default_cleared", ...(target ? { assistant: target } : {}), default_cleared_at_ms: westClearedAt } } }
            }
            eastClearCalls.push(req)
            if (typeof req.sync_cleared_at_ms === "number") {
              const synced = req.sync_cleared_at_ms
              eastClearedAt = Math.max(eastClearedAt ?? 0, synced)
              eastAssistants = eastAssistants.map(item => ((item.default_since_ms ?? 0) <= synced ? { ...item, is_default: false, default_since_ms: null } : item))
              return { Assistants: { result: { kind: "default_cleared", default_cleared_at_ms: eastClearedAt } } }
            }
            const after = typeof req.after_ms === "number" ? req.after_ms : 0
            eastClearedAt = Math.max(westClock, eastClearedAt ?? 0, after + 1)
            eastAssistants = eastAssistants.map(item => ({ ...item, is_default: false, default_since_ms: null }))
            const target = typeof req.assistant_id === "string"
              ? eastAssistants.find(item => item.assistant_id === req.assistant_id) ?? null
              : null
            return { Assistants: { result: { kind: "default_cleared", ...(target ? { assistant: target } : {}), default_cleared_at_ms: eastClearedAt } } }
          }
          if (req.action === "set_default" && kid === west) {
            const after = typeof req.after_ms === "number" ? req.after_ms : 0
            const floor = Math.max(westClearedAt ?? 0, after)
            const stamp = floor > 0 ? Math.max(westClock, floor + 1) : Math.max(westClock, 1)
            westAssistants = westAssistants.map(item => (item.assistant_id === req.assistant_id
              ? { ...item, is_default: true, default_since_ms: stamp }
              : { ...item, is_default: false, default_since_ms: null }))
            return { Assistants: { result: { kind: "updated", assistant: westAssistants.find(item => item.assistant_id === req.assistant_id)! } } }
          }
          if (req.action === "delete" && kid === west) {
            westAssistants = westAssistants.filter(item => item.assistant_id !== req.assistant_id)
            return { Assistants: { result: { kind: "deleted", assistant_id: req.assistant_id } } }
          }
        }
        return {}
      }
      links.set(kid, link)
      return link
    },
  })

  let fakeNow = 100_000
  const timers: (() => void)[] = []
  const nav = makeNav()
  const controller = createKernelAssistantsController(nav, {
    now: () => fakeNow,
    awayGraceMs: 5 * 60_000,
    schedule: run => { timers.push(run); return () => {} },
  })
  try {
    await settle()
    links.get(west)!.setStatus({ state: "ready", protocol: 1134 })
    links.get(east)!.setStatus({ state: "ready", protocol: 1134 })
    await settle()
    assert.equal(defaultAssistantOf(controller.rows.get())?.id, "a-juniper")

    // East goes offline.
    directory.entries = [{ kernelId: west, displayName: "West", issuer: "cloud", presence: "online" }]
    directory.changed()
    await settle()

    // Clear default on West while East is offline.
    await controller.clearDefault!(`${west}/a-juniper`)
    assert.equal(defaultAssistantOf(controller.rows.get()), null, "cleared on West while East offline")
    assert.equal(westClearedAt, 3_000)

    // Delete Juniper on West so West now has 0 assistants, yet keeps westClearedAt=3000.
    await controller.remove(`${west}/a-juniper`)
    assert.equal(westAssistants.length, 0)

    // East returns online with stale Rowan (default_since_ms: 1000).
    directory.entries = [
      { kernelId: west, displayName: "West", issuer: "cloud", presence: "online" },
      { kernelId: east, displayName: "East", issuer: "cloud", presence: "online" },
    ]
    directory.changed()
    await settle()
    links.get(east)!.setStatus({ state: "ready", protocol: 1134 })
    await settle()
    await settle()

    assert.equal(defaultAssistantOf(controller.rows.get()), null, "Rowan must NOT resurface when East returns after West cleared and deleted Juniper")
    assert.ok(eastClearCalls.some(call => call.sync_cleared_at_ms === 3_000), "seeing East and West together propagates the clear timestamp to East")
    assert.equal(eastClearedAt, 3_000, "East durably records West's clear timestamp")
    assert.equal(eastAssistants[0]!.is_default, false, "East clears stale Rowan default")

    // Gap #2: West now goes away for a full day (24h >> 5m grace); East alone must STILL stay nobody.
    directory.entries = [{ kernelId: east, displayName: "East", issuer: "cloud", presence: "online" }]
    directory.changed()
    await settle()
    fakeNow += 24 * 60 * 60_000
    for (const run of timers.splice(0)) run()
    await settle()
    assert.equal(defaultAssistantOf(controller.rows.get()), null, "East stays cleared 24h after West leaves because East & West were seen together once")
  } finally {
    controller.dispose()
    await nav.close()
  }
})

test("row 2739: different clocks (East ahead of West) — clear and subsequent set carry highest seen timestamp", async () => {
  const west = kernelId("k-west-skew")
  const east = kernelId("k-east-skew")
  const westClock = 100_000
  let westAssistants: AssistantView[] = [sampleView({ assistant_id: "a-juniper", name: "Juniper", machine_alias: "West", is_default: false, default_since_ms: null })]
  let westClearedAt: number | null = null
  const eastAssistants: AssistantView[] = [sampleView({ assistant_id: "a-rowan", name: "Rowan", machine_alias: "East", is_default: true, default_since_ms: 900_000 })]
  const sentToWest: Record<string, unknown>[] = []

  const directory = new FakeDirectory()
  directory.entries = [
    { kernelId: west, displayName: "West", issuer: "cloud", presence: "online" },
    { kernelId: east, displayName: "East", issuer: "cloud", presence: "online" },
  ]
  const links = new Map<string, FakeLink>()
  const nav = startNavigator({
    directory,
    openKernelLink: kid => {
      const link = new FakeLink(kid)
      link.answer = request => {
        if ("GetRoomListSnapshot" in request) {
          return reply({
            ...snapshot([]),
            assistants: kid === west ? westAssistants : eastAssistants,
            ...(kid === west && westClearedAt !== null ? { assistant_default_cleared_at_ms: westClearedAt } : {}),
          } as ReturnType<typeof snapshot>)
        }
        if ("Assistants" in request && kid === west) {
          const req = (request as { Assistants: Record<string, unknown> }).Assistants
          sentToWest.push(req)
          if (req.action === "set_default") {
            const after = typeof req.after_ms === "number" ? req.after_ms : 0
            const floor = Math.max(westClearedAt ?? 0, after)
            const stamp = floor > 0 ? Math.max(westClock, floor + 1) : westClock
            westAssistants = westAssistants.map(item => ({ ...item, is_default: true, default_since_ms: stamp }))
            return { Assistants: { result: { kind: "updated", assistant: westAssistants[0]! } } }
          }
          if (req.action === "clear_default") {
            const after = typeof req.after_ms === "number" ? req.after_ms : 0
            const localMax = westAssistants.reduce((m, item) => Math.max(m, item.default_since_ms ?? 0), 0)
            const floor = Math.max(localMax, westClearedAt ?? 0, after)
            westClearedAt = Math.max(westClock, floor + 1)
            westAssistants = westAssistants.map(item => ({ ...item, is_default: false, default_since_ms: null }))
            return { Assistants: { result: { kind: "default_cleared", assistant: westAssistants[0]!, default_cleared_at_ms: westClearedAt } } }
          }
        }
        return {}
      }
      links.set(kid, link)
      return link
    },
  })
  const controller = createKernelAssistantsController(nav)
  try {
    await settle()
    links.get(west)!.setStatus({ state: "ready", protocol: 1134 })
    links.get(east)!.setStatus({ state: "ready", protocol: 1134 })
    await settle()
    assert.equal(defaultAssistantOf(controller.rows.get())?.id, "a-rowan")

    // Set Juniper default on West whose clock (100_000) is behind East (900_000): must pass after_ms=900_000 -> stamp 900_001.
    await controller.setDefault(`${west}/a-juniper`)
    assert.equal(sentToWest[0]?.after_ms, 900_000, "setDefault passes highest seen decision timestamp")
    assert.equal(defaultAssistantOf(controller.rows.get())?.id, "a-juniper")

    // East goes offline; clear default on West: must pass after_ms=900_001 -> cleared_at 900_002.
    directory.entries = [{ kernelId: west, displayName: "West", issuer: "cloud", presence: "online" }]
    directory.changed()
    await settle()
    await controller.clearDefault!(`${west}/a-juniper`)
    assert.equal(sentToWest[1]?.after_ms, 900_001, "clearDefault passes highest seen decision timestamp")
    assert.equal(westClearedAt, 900_002)

    // East comes back with Rowan (900_000): 900_002 > 900_000 -> nobody.
    directory.entries = [
      { kernelId: west, displayName: "West", issuer: "cloud", presence: "online" },
      { kernelId: east, displayName: "East", issuer: "cloud", presence: "online" },
    ]
    directory.changed()
    await settle()
    links.get(east)!.setStatus({ state: "ready", protocol: 1134 })
    await settle()
    assert.equal(defaultAssistantOf(controller.rows.get()), null, "clear with after_ms beats East's ahead clock")

    // Set Juniper default again on West (still clock 100_000): must pass after_ms=900_002 -> stamp 900_003 -> Juniper wins!
    await controller.setDefault(`${west}/a-juniper`)
    assert.equal(sentToWest[2]?.after_ms, 900_002, "setDefault after clear passes newest clear timestamp")
    assert.equal(defaultAssistantOf(controller.rows.get())?.id, "a-juniper")
  } finally {
    controller.dispose()
    await nav.close()
  }
})

test("row 2739: older East (< 1134) is suppressed by 1134 West clear and receives assistant_id clear_default", async () => {
  const west = kernelId("k-west-new")
  const east = kernelId("k-east-old")
  const westClearedAt = 5_000
  let eastAssistants: AssistantView[] = [sampleView({ assistant_id: "a-rowan", name: "Rowan", machine_alias: "East", is_default: true, default_since_ms: 1_000 })]
  const eastCalls: Record<string, unknown>[] = []

  const directory = new FakeDirectory()
  directory.entries = [
    { kernelId: west, displayName: "West", issuer: "cloud", presence: "online" },
    { kernelId: east, displayName: "East", issuer: "cloud", presence: "online" },
  ]
  const links = new Map<string, FakeLink>()
  const nav = startNavigator({
    directory,
    openKernelLink: kid => {
      const link = new FakeLink(kid)
      link.answer = request => {
        if ("GetRoomListSnapshot" in request) {
          return reply({
            ...snapshot([]),
            assistants: kid === west ? [] : eastAssistants,
            ...(kid === west ? { assistant_default_cleared_at_ms: westClearedAt } : {}),
          } as ReturnType<typeof snapshot>)
        }
        if ("Assistants" in request && kid === east) {
          const req = (request as { Assistants: Record<string, unknown> }).Assistants
          eastCalls.push(req)
          eastAssistants = eastAssistants.map(item => ({ ...item, is_default: false, default_since_ms: null }))
          return { Assistants: { result: { kind: "updated", assistant: eastAssistants[0]! } } }
        }
        return {}
      }
      links.set(kid, link)
      return link
    },
  })
  const controller = createKernelAssistantsController(nav)
  try {
    await settle()
    links.get(west)!.setStatus({ state: "ready", protocol: 1134 })
    links.get(east)!.setStatus({ state: "ready", protocol: 1127 })
    await settle()
    await settle()
    assert.equal(defaultAssistantOf(controller.rows.get()), null, "1134 West clear suppresses older 1127 East default")
    assert.deepEqual(eastCalls, [{ action: "clear_default", assistant_id: "a-rowan" }], "older 1127 East gets legacy assistant_id clear_default without 1134 fields")
  } finally {
    controller.dispose()
    await nav.close()
  }
})

test("row 2739: held clear holds across short West outage when East was never seen together, then releases after grace", async () => {
  const west = kernelId("k-west-grace")
  const east = kernelId("k-east-grace")
  const directory = new FakeDirectory()
  directory.entries = [{ kernelId: west, displayName: "West", issuer: "cloud", presence: "online" }]
  const links = new Map<string, FakeLink>()
  const nav = startNavigator({
    directory,
    openKernelLink: kid => {
      const link = new FakeLink(kid)
      link.answer = request => ("GetRoomListSnapshot" in request
        ? reply({
            ...snapshot([]),
            assistants: kid === west
              ? []
              : [sampleView({ assistant_id: "a-rowan", name: "Rowan", machine_alias: "East", is_default: true, default_since_ms: 1_000 })],
            ...(kid === west ? { assistant_default_cleared_at_ms: 3_000 } : {}),
          } as ReturnType<typeof snapshot>)
        : {})
      links.set(kid, link)
      return link
    },
  })
  let fakeNow = 50_000
  const timers: (() => void)[] = []
  const controller = createKernelAssistantsController(nav, {
    now: () => fakeNow,
    awayGraceMs: 5 * 60_000,
    schedule: run => { timers.push(run); return () => {} },
  })
  try {
    await settle()
    links.get(west)!.setStatus({ state: "ready", protocol: 1134 })
    await settle()
    assert.equal(defaultAssistantOf(controller.rows.get()), null)

    // West leaves before East ever connects; East comes back within 5 minutes -> held clear still suppresses Rowan.
    directory.entries = [{ kernelId: east, displayName: "East", issuer: "cloud", presence: "online" }]
    directory.changed()
    await settle()
    links.get(east)!.setStatus({ state: "ready", protocol: 1134 })
    await settle()
    assert.equal(defaultAssistantOf(controller.rows.get()), null, "held clear suppresses East's older default during 5m grace")

    // After 5m grace expires without West returning alongside East, East's older mark surfaces (no cross-kernel traffic invented).
    fakeNow += 5 * 60_000
    for (const run of timers.splice(0)) run()
    await settle()
    assert.equal(defaultAssistantOf(controller.rows.get())?.id, "a-rowan", "after grace expires with never-seen-together East, East's own mark shows")
  } finally {
    controller.dispose()
    await nav.close()
  }
})

test("row 2739: setDefault on slower East during heldClear grace carries heldClear floor in after_ms", async () => {
  const west = kernelId("k-west-held-floor")
  const east = kernelId("k-east-held-floor")
  const baseMs = 200_000
  const westClearMs = baseMs + 10_000 // West clock 10s ahead of East
  const eastClockMs = baseMs
  const directory = new FakeDirectory()
  directory.entries = [{ kernelId: west, displayName: "West", issuer: "cloud", presence: "online" }]
  const links = new Map<string, FakeLink>()
  let eastAssistants = [
    sampleView({ assistant_id: "a-east", name: "EastBot", machine_alias: "East", is_default: false, default_since_ms: null }),
  ]
  let setDefaultAfterMs: number | undefined
  const nav = startNavigator({
    directory,
    openKernelLink: kid => {
      const link = new FakeLink(kid)
      link.answer = request => {
        if ("GetRoomListSnapshot" in request) {
          return reply({
            ...snapshot([]),
            assistants: kid === west ? [] : eastAssistants,
            ...(kid === west ? { assistant_default_cleared_at_ms: westClearMs } : {}),
          } as ReturnType<typeof snapshot>)
        }
        if (kid === east && "Assistants" in request) {
          const req = (request as { Assistants: { action: string; after_ms?: number } }).Assistants
          if (req.action === "set_default") {
            setDefaultAfterMs = req.after_ms
            const stamped = req.after_ms ? Math.max(eastClockMs, req.after_ms + 1) : eastClockMs
            eastAssistants = eastAssistants.map(item => ({ ...item, is_default: true, default_since_ms: stamped }))
            return { Assistants: { result: { kind: "updated", assistant: eastAssistants[0]! } } }
          }
        }
        return {}
      }
      links.set(kid, link)
      return link
    },
  })
  const controller = createKernelAssistantsController(nav, {
    now: () => baseMs,
    awayGraceMs: 5 * 60_000,
    schedule: () => () => {},
  })
  try {
    await settle()
    links.get(west)!.setStatus({ state: "ready", protocol: 1134 })
    await settle()
    assert.equal(defaultAssistantOf(controller.rows.get()), null)

    // West disconnects and is forgotten while heldClear holds westClearMs across the 5m grace window.
    directory.entries = [{ kernelId: east, displayName: "East", issuer: "cloud", presence: "online" }]
    directory.changed()
    await settle()
    links.get(east)!.setStatus({ state: "ready", protocol: 1134 })
    await settle()

    // User clicks "Set as default" on East during the heldClear grace window.
    await controller.setDefault(`${east}/a-east`)
    await settle()

    assert.equal(
      setDefaultAfterMs,
      westClearMs,
      "setDefault during heldClear grace must pass heldClear.clearedAtMs in after_ms",
    )
    assert.equal(
      defaultAssistantOf(controller.rows.get())?.id,
      "a-east",
      "East's newly chosen default must remain active (not suppressed by heldClear)",
    )
  } finally {
    controller.dispose()
    await nav.close()
  }
})
