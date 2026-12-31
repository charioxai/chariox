// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"

import { applySnapshot as applyAgents, noAgents } from "../navigator/agents-store.js"
import { advanceConnectivity, applyDirectory, applyLinkStatus, kernelConnectivity, noKernels } from "../navigator/kernels-store.js"
import { noAssistants, personAssistantRows } from "../navigator/assistants-store.js"
import { navigatorOutline } from "../navigator/outline.js"
import { applySnapshot as applyRooms, noRooms } from "../navigator/rooms-store.js"
import { entry, kernelId, snapshot } from "../navigator/test-support.js"
import { personInboxResource, type PersonInbox } from "../notification-center/person-inbox.js"
import type { RoomInteraction } from "../room/room-state.js"
import { agentsPanelView } from "./agents-panel-view.js"
import { noAgentsPanelFilters } from "./agents-panel-state.js"
import { personAgentKey, personAgents, waitingForText } from "./person-agents.js"

const mac = kernelId("mac"), b3 = kernelId("b3")
const now = 10_000_000

const macList = snapshot([
  { id: "r1", alias: "Panel", project: "p1", agents: [
    { id: "a-work", alias: "Builder", working: true, prompted: 9_000_000, provider: "claude" },
    { id: "a-wait", alias: "Watcher", waiting: true },
    { id: "a-card", alias: "Asker", working: true },
    { id: "a-ask", alias: "Questioner" },
    { id: "a-done", alias: "Finisher", unread: true },
    { id: "a-idle", alias: "Sleeper" },
    { id: "a-hidden", alias: "Shy", working: true, hidden: true },
  ] },
  { id: "r-empty", alias: "Notes", project: "p1" },
], [{ id: "p1", name: "Chariox" }])
const b3List = snapshot([{ id: "r9", alias: "Server", project: "p9", agents: [{ id: "a-err", alias: "Broken", error: true }] }], [{ id: "p9", name: "Infra" }])

function card(roomId: string, agentId: string, title: string): PersonInbox["cards"][number] {
  const interaction = { id: `i-${agentId}`, agentId, shownInAgentId: agentId, askerName: null, kind: "permission", level: "warning", title, message: "", requestedAtMs: 1, choices: [], customChoice: null } as RoomInteraction
  return {
    cardId: `c-${agentId}`,
    roomId,
    snoozedUntilMs: null,
    origin: { kind: "room_agent", label: "Agent", appId: null, appName: null, agentId, agentName: null, roomTitle: null, itemTarget: { kind: "open_room", sessionId: roomId, agentId } },
    delivery: "banner_and_sound",
    kind: "needs_you",
    interaction,
  }
}

function world(b3Reachable: boolean) {
  let kernels = applyDirectory(noKernels, [entry("mac", { displayName: "Mac" }), entry("b3", { displayName: "b3", ...(b3Reachable ? {} : { presence: "offline" }) })], now)
  kernels = applyLinkStatus(kernels, mac, { state: "ready", protocol: 1022 }, now)
  if (b3Reachable) kernels = applyLinkStatus(kernels, b3, { state: "ready", protocol: 1022 }, now)
  const rooms = applyRooms(applyRooms(noRooms, mac, macList), b3, b3List)
  const agents = applyAgents(applyAgents(noAgents, mac, macList), b3, b3List)
  return { outline: navigatorOutline(kernels, rooms, agents), kernels }
}

const inboxes = new Map([[mac, { cards: [card("r1", "a-card", "Allow git push?"), card("r1", "a-ask", "Ship it?")], mutes: [], appRules: [] }]])

test("Row 1212: each agent's status comes from the kernel's activity; an active turn is working, a card the person owes keeps an agent between turns waiting, an error blocks it", () => {
  const { rows } = personAgents({ ...world(true), inboxes })
  const status = Object.fromEntries(rows.map(row => [row.agent_id, row.status]))
  assert.deepEqual(status, { "a-work": "working", "a-wait": "waiting", "a-card": "working", "a-ask": "waiting", "a-done": "done", "a-idle": "idle", "a-hidden": "working", "a-err": "blocked" })
  assert.equal(rows.find(row => row.agent_id === "a-card")!.activity_line, "Allow git push?", "the question it asks is what it does now")
  assert.equal(rows.find(row => row.agent_id === "a-ask")!.activity_line, "Ship it?", "the question it waits on is what it does now")
})

test("totals: working, waiting, blocked, done = unread; hidden agents are not counted", () => {
  assert.deepEqual(personAgents({ ...world(true), inboxes }).totals, { working: 2, waiting: 2, blocked: 1, done: 1, idle: 1 })
})

test("row 2448: Assistants (hosted in hidden Rooms) count in totals identically to Room agents, skip unreachable machines, and never double-count", () => {
  const base = world(true)
  const assistants = {
    [mac]: [
      {
        assistant_id: "asst-work",
        name: "Assistant",
        provider: "claude",
        is_default: true,
        thread: { session_id: "hidden-asst-work", agent_id: "ag-asst-work" },
        created_at_ms: 1,
        activity: "working" as const,
      },
      {
        assistant_id: "asst-wait",
        name: "Ops",
        provider: "claude",
        is_default: false,
        thread: { session_id: "hidden-asst-wait", agent_id: "ag-asst-wait" },
        created_at_ms: 2,
        activity: "waiting" as const,
      },
      {
        assistant_id: "asst-card",
        name: "Asker",
        provider: "claude",
        is_default: false,
        thread: { session_id: "hidden-asst-card", agent_id: "ag-asst-card" },
        created_at_ms: 3,
        activity: "idle" as const,
      },
      {
        assistant_id: "asst-idle",
        name: "Quiet",
        provider: "claude",
        is_default: false,
        thread: { session_id: "hidden-asst-idle", agent_id: "ag-asst-idle" },
        created_at_ms: 4,
        activity: "idle" as const,
      },
    ],
    [b3]: [
      {
        assistant_id: "asst-off",
        name: "Remote",
        provider: "claude",
        is_default: false,
        thread: { session_id: "hidden-asst-off", agent_id: "ag-asst-off" },
        created_at_ms: 5,
        activity: "working" as const,
      },
    ],
  }
  const withAssistantCard = new Map([
    [mac, { cards: [...inboxes.get(mac)!.cards, card("hidden-asst-card", "ag-asst-card", "Approve assistant action?")], mutes: [], appRules: [] }],
  ])

  const reachable = personAgents({ ...base, inboxes: withAssistantCard, assistants })
  // Room agents (2 working, 2 waiting, 1 blocked, 1 done, 1 idle)
  // + mac assistants (1 working, 2 waiting [1 activity=waiting + 1 inbox card], 1 idle)
  // + b3 assistant (1 working)
  assert.deepEqual(reachable.totals, { working: 4, waiting: 4, blocked: 1, done: 1, idle: 2 })

  // When b3 is offline, b3's working assistant is excluded just like b3's blocked Room agent.
  const offlineB3 = personAgents({ ...world(false), inboxes: withAssistantCard, assistants })
  assert.deepEqual(offlineB3.totals, { working: 3, waiting: 4, blocked: 0, done: 1, idle: 2 })

  // If an assistant's thread agent is already visible in the Room outline, it is never double-counted.
  const overlappingAssistants = {
    [mac]: [
      ...assistants[mac],
      {
        assistant_id: "asst-dup",
        name: "Builder",
        provider: "claude",
        is_default: false,
        thread: { session_id: "r1", agent_id: "a-work" },
        created_at_ms: 6,
        activity: "working" as const,
      },
    ],
    [b3]: assistants[b3],
  }
  assert.deepEqual(
    personAgents({ ...base, inboxes: withAssistantCard, assistants: overlappingAssistants }).totals,
    reachable.totals,
  )

  // Row 2995: a working assistant with an open inbox card still counts as Working (never Waiting);
  // once its turn ends (activity -> waiting), the counts shift from Working to Waiting.
  const withWorkingAssistantCard = new Map([
    [
      mac,
      {
        cards: [
          ...withAssistantCard.get(mac)!.cards,
          card("hidden-asst-work", "ag-asst-work", "Continue with branch?"),
        ],
        mutes: [],
        appRules: [],
      },
    ],
  ])
  assert.deepEqual(
    personAgents({ ...base, inboxes: withWorkingAssistantCard, assistants }).totals,
    reachable.totals,
  )
  const afterWorkingAssistantTurnEnds = {
    ...assistants,
    [mac]: assistants[mac].map(item =>
      item.assistant_id === "asst-work" ? { ...item, activity: "waiting" as const } : item,
    ),
  }
  assert.deepEqual(
    personAgents({ ...base, inboxes: withWorkingAssistantCard, assistants: afterWorkingAssistantTurnEnds }).totals,
    { ...reachable.totals, working: reachable.totals.working - 1, waiting: reachable.totals.waiting + 1 },
  )

  // Row 2995: a parsed needs_you kernel question from a helper (`agent_id: null`,
  // `related_agent_id: helper`, `shown_in_agent_id: root`, `origin.agent_id: helper`) stays
  // visible in the Inbox while leaving the idle root Assistant counted as Idle (not Waiting).
  const parsedHelperInbox = personInboxResource.sanitize({
    cards: [
      {
        card_id: "work-blocked-helper-99",
        session_id: "hidden-asst-idle",
        snoozed_until_ms: null,
        origin: {
          kind: "assistant",
          label: "Quiet",
          agent_id: "ag-helper-99",
          agent_name: "Quiet",
          room_title: "Quiet",
          item_target: { kind: "open_assistant", session_id: "hidden-asst-idle" },
        },
        body: {
          needs_you: {
            interaction: {
              surface: "card",
              card_type: "Question",
              id: "work-blocked-helper-99",
              kernel_operation_id: "work-blocked-helper-99",
              related_agent_id: "ag-helper-99",
              shown_in_agent_id: "ag-asst-idle",
              kind: "choice",
              level: "warning",
              title: "Question",
              message: "Helper asks which file to edit?",
              requested_at_ms: 500,
              choices: [{ id: "dismiss", label: "Dismiss" }],
            },
          },
        },
      },
    ],
    mutes: [],
  })
  assert.ok(parsedHelperInbox && parsedHelperInbox.cards.length === 1, "helper card stays visible in Inbox")
  const helperCard = parsedHelperInbox.cards[0]!
  assert.equal(helperCard.kind, "needs_you")
  assert.equal(helperCard.interaction.agentId, null)
  assert.equal(helperCard.interaction.relatedAgentId, "ag-helper-99")
  assert.equal(helperCard.interaction.shownInAgentId, "ag-asst-idle")
  assert.equal(helperCard.origin.agentId, "ag-helper-99")
  const withHelperCard = new Map([
    [mac, { cards: [...withAssistantCard.get(mac)!.cards, helperCard], mutes: [], appRules: [] }],
  ])
  assert.deepEqual(
    personAgents({ ...base, inboxes: withHelperCard, assistants }).totals,
    reachable.totals,
    "a helper's card displayed at the idle root assistant must not count the root as Waiting",
  )
})

test("a row carries the plan's shape: machine, project, Room, worktree, provider and last activity", () => {
  const row = personAgents({ ...world(true), inboxes }).rows.find(each => each.agent_id === "a-work")!
  assert.equal(personAgentKey(row), "mac/r1/a-work")
  assert.equal(row.name, "Builder")
  assert.equal(row.machine, "Mac")
  assert.deepEqual(row.project, { id: "p1", name: "Chariox" })
  assert.equal(row.room_name, "Panel")
  assert.equal(row.provider, "claude")
  assert.equal(row.last_active_ms, 9_000_000)
  assert.equal(row.unreachable, false)
})

test("an unreachable machine keeps its rows, marked unreachable and out of the totals", () => {
  const { rows, totals } = personAgents({ ...world(false), inboxes })
  const broken = rows.find(row => row.agent_id === "a-err")!
  assert.equal(broken.unreachable, true)
  assert.equal(broken.status, "blocked", "what was last known stays")
  assert.deepEqual(totals, { working: 2, waiting: 2, blocked: 0, done: 1, idle: 1 })
})

test("groups list every machine, Project and Room, with agents or not, in the outline's order", () => {
  const shown = world(true)
  const { groups } = personAgents({ ...shown, inboxes })
  const order = shown.outline.map(kernel => kernel.name)
  assert.deepEqual(groups.machines.map(machine => machine.name), order)
  assert.deepEqual(groups.projects.map(project => project.name), order.map(name => name === "Mac" ? "Chariox" : "Infra"))
  assert.deepEqual(groups.rooms.map(room => room.name), shown.outline.flatMap(kernel => kernel.projects.flatMap(project => project.rooms.map(entry => entry.room.title))), "a Room with no agents yet is still a place the person reaches")
  assert.ok(groups.rooms.some(room => room.name === "Notes"), "Notes has no agents")
})

test("rows keep the outline's order whatever their status: a report never reorders them", () => {
  const first = personAgents({ ...world(true), inboxes }).rows.map(row => row.agent_id)
  const later = personAgents({ ...world(true), inboxes: new Map() }).rows.map(row => row.agent_id)
  assert.deepEqual(later, first)
})

test("Row 1020: Start totals count waiting and blocked separately, matching the agents panel sections", () => {
  const agentsFixture = [
    ...Array.from({ length: 3 }, (_, i) => ({ id: `w-${i}`, alias: `Waiter ${i}`, waiting: true })),
    ...Array.from({ length: 10 }, (_, i) => ({ id: `b-${i}`, alias: `Blocked ${i}`, error: i < 5 })),
  ]
  const list = snapshot([{ id: "r1", alias: "Panel", project: "p1", agents: agentsFixture }], [{ id: "p1", name: "Chariox" }])
  let kernels = applyDirectory(noKernels, [entry("mac", { displayName: "Mac" })], now)
  kernels = applyLinkStatus(kernels, mac, { state: "ready", protocol: 1022 }, now)
  const rooms = applyRooms(noRooms, mac, list)
  const agents = applyAgents(noAgents, mac, list)
  const cardInboxes = new Map([[mac, {
    cards: Array.from({ length: 5 }, (_, i) => card("r1", `b-${i + 5}`, `Approve ${i}?`)),
    mutes: [],
    appRules: [],
  }]])
  const result = personAgents({ outline: navigatorOutline(kernels, rooms, agents), kernels, inboxes: cardInboxes })
  const view = agentsPanelView(result, noAgentsPanelFilters, "status", { query: "", hits: new Map() })
  const bySection = Object.fromEntries(view.sections.map(section => [section.key, section.rows.length]))
  // Row 1212: the five agents between turns with a card the person owes wait on that answer; the five in error are blocked.
  assert.deepEqual(bySection, { waiting: 8, blocked: 5 })
  assert.equal(result.totals.waiting, bySection.waiting, "waiting total must match the Waiting section")
  assert.equal(result.totals.blocked, bySection.blocked, "blocked total must match the Blocked section")
})

test("Row 1020: blocked-work question cards with null agentId and related_agent_id (shownInAgentId) mark the agent as waiting on the person (row 1212)", () => {
  const list = snapshot([{
    id: "r1", alias: "Work", project: "p1",
    agents: [
      { id: "w1", alias: "Waiter", waiting: true },
      { id: "b1", alias: "BlockerA", waiting: true },
    ],
  }], [{ id: "p1", name: "App" }])
  let kernels = applyDirectory(noKernels, [entry("mac", { displayName: "Mac" })], now)
  kernels = applyLinkStatus(kernels, mac, { state: "ready", protocol: 1026 }, now)
  const rooms = applyRooms(noRooms, mac, list)
  const agents = applyAgents(noAgents, mac, list)
  const workBlockedCard: PersonInbox["cards"][number] = {
    cardId: "work-blocked-prompt-1-2",
    roomId: "r1",
    snoozedUntilMs: null,
    origin: { kind: "room_agent", label: "BlockerA · Work", appId: null, appName: null, agentId: "b1", agentName: "BlockerA", roomTitle: "Work", itemTarget: { kind: "open_room", sessionId: "r1", agentId: "b1" } },
    delivery: "banner_and_sound",
    kind: "needs_you",
    interaction: {
      cardType: "Question",
      id: "work-blocked-prompt-1-2",
      agentId: null,
      shownInAgentId: "b1",
      askerName: null,
      kind: "choice",
      level: "warning",
      title: "Question",
      message: "BlockerA: Which branch should I use?",
      requestedAtMs: 500,
      choices: [{ id: "cancel", label: "Dismiss", style: null, requiresPasskey: false, unlock: null }],
      customChoice: null,
    } as RoomInteraction,
  }
  const result = personAgents({
    outline: navigatorOutline(kernels, rooms, agents),
    kernels,
    inboxes: new Map([[mac, { cards: [workBlockedCard], mutes: [], appRules: [] }]]),
  })
  assert.equal(result.totals.waiting, 2)
  assert.equal(result.totals.blocked, 0)
  assert.equal(result.rows.find(row => row.agent_id === "b1")?.status, "waiting")
  assert.equal(result.rows.find(row => row.agent_id === "b1")?.activity_line, "Question", "the question it waits on is what it does now")
  assert.equal(result.rows.find(row => row.agent_id === "w1")?.status, "waiting")
})

test("Row 1396: waiting_on from Room list carries into PersonAgentRow and formats 'Waiting for <what> · <elapsed>'", () => {
  const list = snapshot([{
    id: "r1", alias: "Builds", project: "p1",
    agents: [
      { id: "a-proc", alias: "p2l191", waiting: true, waitingOn: { kind: "background_command", detail: "cargo test", since_ms: now - 4 * 60_000 } },
      { id: "a-timer", alias: "stt1", waiting: true, waitingOn: { kind: "timer", detail: "check review", since_ms: now - 90_000, due_at_ms: now + 60_000 } },
      { id: "a-sub", alias: "orch", waiting: true, waitingOn: { kind: "source", detail: "agent opus1", since_ms: now - 35_000 } },
      { id: "a-old", alias: "legacy", waiting: true },
      { id: "a-prov", alias: "provider-only", waitingOn: { kind: "provider", detail: "", since_ms: now - 10_000 } },
      { id: "a-work", alias: "busy", working: true, waitingOn: { kind: "background_command", detail: "cargo build", since_ms: now - 10_000 } },
    ],
  }], [{ id: "p1", name: "Chariox" }])
  let kernels = applyDirectory(noKernels, [entry("mac", { displayName: "Mac" })], now)
  kernels = applyLinkStatus(kernels, mac, { state: "ready", protocol: 1041 }, now)
  const rooms = applyRooms(noRooms, mac, list)
  const agents = applyAgents(noAgents, mac, list)
  const { rows } = personAgents({ outline: navigatorOutline(kernels, rooms, agents), kernels, inboxes: new Map() })
  const byId = (id: string) => rows.find(row => row.agent_id === id)!

  assert.equal(byId("a-proc").status, "waiting")
  assert.equal(waitingForText(byId("a-proc").waiting_on, now), "Waiting for cargo test · 4 min")
  assert.equal(waitingForText(byId("a-timer").waiting_on, now), "Waiting for check review · 1 min")
  assert.equal(waitingForText(byId("a-sub").waiting_on, now), "Waiting for reply from opus1 · 35 s")
  assert.equal(waitingForText(byId("a-old").waiting_on, now), "Waiting")
  assert.equal(byId("a-prov").status, "idle", "provider wait kind is an active turn, not a between-turns wait")
  assert.equal(byId("a-prov").waiting_on, null)
  assert.equal(byId("a-work").status, "working")
  assert.equal(byId("a-work").waiting_on, null, "working turn never shows a waiting_on line")
})

test("Row 2363: personAgents and personAssistantRows carry kernelConnectivity while a machine is reconnecting", () => {
  let kernels = applyDirectory(noKernels, [entry("mac", { displayName: "Mac" }), entry("b3", { displayName: "b3" })], now)
  kernels = applyLinkStatus(kernels, mac, { state: "ready", protocol: 1100 }, now)
  kernels = applyLinkStatus(kernels, b3, { state: "ready", protocol: 1100 }, now)
  kernels = applyLinkStatus(kernels, b3, { state: "reconnecting", reason: "connection lost" }, now + 5_000)
  kernels = advanceConnectivity(kernels, now + 15_000)
  const rooms = applyRooms(applyRooms(noRooms, mac, macList), b3, b3List)
  const agents = applyAgents(applyAgents(noAgents, mac, macList), b3, b3List)
  const outline = navigatorOutline(kernels, rooms, agents)

  const expectedB3 = kernelConnectivity(kernels.byId[b3]!)
  assert.equal(expectedB3.state, "reconnecting")

  const { rows: agentRows } = personAgents({ outline, kernels, inboxes: new Map() })
  const b3Agent = agentRows.find(row => row.kernel_id === b3)!
  const macAgent = agentRows.find(row => row.kernel_id === mac)!
  assert.deepEqual((b3Agent as { connectivity?: unknown }).connectivity, expectedB3)
  assert.equal((macAgent as { connectivity?: { state: string } }).connectivity?.state, "connected")

  const assistants = {
    ...noAssistants,
    [mac]: [{ assistant_id: "asst-mac", name: "Alpha", provider: "codex", is_default: true, thread: { session_id: "s1", agent_id: "a1" }, created_at_ms: now }],
    [b3]: [{ assistant_id: "asst-b3", name: "Beta", provider: "codex", is_default: true, thread: { session_id: "s2", agent_id: "a2" }, created_at_ms: now }],
  }
  const assistantRows = personAssistantRows(assistants, kernels)
  const b3Asst = assistantRows.find(row => row.kernel_id === b3)!
  const macAsst = assistantRows.find(row => row.kernel_id === mac)!
  assert.deepEqual((b3Asst as { connectivity?: unknown }).connectivity, expectedB3)
  assert.equal((macAsst as { connectivity?: { state: string } }).connectivity?.state, "connected")
})
