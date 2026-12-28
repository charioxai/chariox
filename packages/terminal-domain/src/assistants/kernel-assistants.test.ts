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
