// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"

import type { KernelId } from "../platform/kernel-link.js"
import { agentsPanelChoicesOf, agentsPanelCollapsedStatusesOf, defaultAgentsPanelChoices, noAgentsPanelFilters, type AgentsPanelChoices } from "./agents-panel-state.js"
import { agentsPanelView, hitsByAgent, narrowFilters } from "./agents-panel-view.js"
import { agentsSearchResource } from "./agents-search.js"
import { conversationHits, matchLine, searchConversations } from "./agents-search-request.js"
import { personAgents, type PersonAgentRow, type PersonAgents } from "./person-agents.js"

const mac = "mac" as KernelId, b3 = "b3" as KernelId
const agent = (kernel: KernelId, room: string, id: string, status: PersonAgentRow["status"], extra: Partial<PersonAgentRow> = {}): PersonAgentRow => ({
  kernel_id: kernel, room_id: room, agent_id: id, name: id, status, provider: "codex", worktree: null, machine: kernel === mac ? "Mac" : "b3",
  project: { id: kernel === mac ? "chariox" : "infra", name: kernel === mac ? "Chariox" : "Infra" }, room_name: room, activity_line: null, last_said: null, last_active_ms: null,
  hidden: false, unreachable: false, ...extra,
})
const rows = [agent(mac, "Panel", "Builder", "idle"), agent(mac, "Panel", "Watcher", "working"), agent(mac, "Notes", "Scribe", "done", { project: null }), agent(b3, "Server", "Fixer", "waiting"), agent(b3, "Server", "Shy", "working", { hidden: true })]
const agents: PersonAgents = {
  rows,
  totals: { working: 1, waiting: 1, blocked: 0, done: 1, idle: 1 },
  groups: {
    machines: [{ id: mac, name: "Mac" }, { id: b3, name: "b3" }],
    projects: [{ kernel_id: mac, id: "chariox", name: "Chariox" }, { kernel_id: b3, id: "infra", name: "Infra" }],
    rooms: [{ kernel_id: mac, room_id: "Panel", name: "Panel", project_id: "chariox" }, { kernel_id: mac, room_id: "Notes", name: "Notes", project_id: null }, { kernel_id: b3, room_id: "Server", name: "Server", project_id: "infra" }],
  },
}
const noSearch = { query: "", hits: new Map() }
const names = (view: ReturnType<typeof agentsPanelView>) => view.sections.map(section => `${section.label}: ${section.rows.map(entry => entry.row.agent_id).join(",")}`)

test("grouped by status: sections in order with Blocked last below Idle, hidden agents folded after, rows in the aggregator's order", () => {
  const withBlocked: PersonAgents = {
    ...agents,
    rows: [agent(mac, "Panel", "Stuck", "blocked"), ...agents.rows],
    totals: { ...agents.totals, blocked: 1 },
  }
  assert.deepEqual(names(agentsPanelView(withBlocked, noAgentsPanelFilters, "status", noSearch)), ["Working: Watcher", "Waiting: Fixer", "Done: Scribe", "Idle: Builder", "Blocked: Stuck", "Hidden: Shy"])
  const withUnreachable: PersonAgents = { ...agents, rows: agents.rows.map(row => row.agent_id === "Watcher" ? { ...row, unreachable: true } : row) }
  assert.deepEqual(names(agentsPanelView(withUnreachable, noAgentsPanelFilters, "status", noSearch)), ["Waiting: Fixer", "Done: Scribe", "Idle: Builder", "Offline: Watcher", "Hidden: Shy"])
})

test("grouped by Room: one section per Room, carrying the Room for its header actions; the Room leaves the rows", () => {
  const view = agentsPanelView(agents, noAgentsPanelFilters, "room", noSearch)
  assert.deepEqual(names(view), ["Panel: Builder,Watcher", "Notes: Scribe", "Server: Fixer", "Hidden: Shy"])
  assert.deepEqual(view.sections[0]!.room, { kernel_id: mac, room_id: "Panel", name: "Panel" })
  assert.equal(view.show.room, false)
  assert.equal(view.show.machine, true)
})

test("grouped by Room or Project, a place with no agents keeps its header (it opens from there); a search or a filter that leaves it out drops it", () => {
  const withEmpty: PersonAgents = { ...agents, groups: {
    ...agents.groups,
    projects: [...agents.groups.projects, { kernel_id: b3, id: "spare", name: "Spare" }],
    rooms: [...agents.groups.rooms, { kernel_id: b3, room_id: "Lobby", name: "Lobby", project_id: "infra" }],
  } }
  const byRoom = agentsPanelView(withEmpty, noAgentsPanelFilters, "room", noSearch)
  assert.deepEqual(names(byRoom), ["Panel: Builder,Watcher", "Notes: Scribe", "Server: Fixer", "Lobby: ", "Hidden: Shy"])
  assert.deepEqual(byRoom.sections.find(section => section.key === "b3/Lobby")?.room, { kernel_id: b3, room_id: "Lobby", name: "Lobby" })
  assert.ok(byRoom.offered.rooms.some(choice => choice.value === "b3/Lobby"), "the Room filter offers it too")
  const byProject = agentsPanelView(withEmpty, noAgentsPanelFilters, "project", noSearch)
  assert.deepEqual(names(byProject), ["Chariox: Builder,Watcher", "Infra: Fixer", "Spare: ", "No Project: Scribe", "Hidden: Shy"])
  assert.deepEqual(byProject.sections.find(section => section.label === "Spare")?.project, { kernel_id: b3, project_id: "spare", name: "Spare" })
  assert.deepEqual(names(agentsPanelView(withEmpty, noAgentsPanelFilters, "room", { query: "fix", hits: new Map() })), ["Server: Fixer"], "while searching only matches")
  assert.deepEqual(names(agentsPanelView(withEmpty, { machines: ["mac"], projects: [], rooms: [] }, "room", noSearch)), ["Panel: Builder,Watcher", "Notes: Scribe"], "another machine's empty Room is filtered out")
  assert.deepEqual(names(agentsPanelView(withEmpty, noAgentsPanelFilters, "status", noSearch)), names(agentsPanelView(agents, noAgentsPanelFilters, "status", noSearch)), "status sections stay agents only")
})

test("Machine = b3 leaves only b3's agents and offers only its Projects and Rooms; a stale Room choice is dropped", () => {
  const filters = { machines: [b3 as string], projects: [], rooms: ["mac/Panel"] }
  const narrowed = narrowFilters(agents, filters)
  assert.deepEqual(narrowed, { machines: ["b3"], projects: [], rooms: [] })
  const view = agentsPanelView(agents, narrowed, "status", noSearch)
  assert.deepEqual(names(view), ["Waiting: Fixer", "Hidden: Shy"])
  assert.deepEqual(view.offered.projects.map(choice => choice.label), ["Infra"])
  assert.deepEqual(view.offered.rooms.map(choice => choice.label), ["Server"])
  assert.equal(view.show.machine, false, "one machine left: the rows stop naming it")
})

test("a filter that leaves nothing, a search that finds nothing, and no agents at all are told apart", () => {
  assert.equal(agentsPanelView(agents, { machines: ["gone"], projects: [], rooms: [] }, "status", noSearch).empty, "filters")
  assert.equal(agentsPanelView(agents, noAgentsPanelFilters, "status", { query: "zzz", hits: new Map() }).empty, "search")
  assert.equal(agentsPanelView({ ...agents, rows: [] }, noAgentsPanelFilters, "status", noSearch).empty, "none")
})

test("search: a name or Room matches, and a conversation line puts its agent in the list with the line under it", () => {
  const hits = hitsByAgent([{ kernel: b3, hits: [
    { room_id: "Server", agent_id: "Fixer", sequence: 4, timestamp_ms: 10, line: "older purple line" },
    { room_id: "Server", agent_id: "Fixer", sequence: 9, timestamp_ms: 20, line: "the purple elephant" },
  ] }])
  assert.deepEqual(names(agentsPanelView(agents, noAgentsPanelFilters, "status", { query: "build", hits: new Map() })), ["Idle: Builder"])
  const found = agentsPanelView(agents, noAgentsPanelFilters, "status", { query: "purple", hits })
  assert.deepEqual(names(found), ["Waiting: Fixer"])
  assert.equal(found.sections[0]!.rows[0]!.hit!.sequence, 9, "the newest line")
  assert.deepEqual(names(agentsPanelView(agents, noAgentsPanelFilters, "status", { query: "pu", hits })), [], "two letters search names only")
})

test("a machine's search answer keeps its conversation lines and their places; other events are left out", () => {
  const reply = { RecallEvents: { next_sequence: null, events: [
    { kind: "provider_output", session_id: "r1", agent_id: "a1", sequence: 3, timestamp_ms: 5, content: "first line\nwe ship the Purple build today\nlast" },
    { kind: "provider_tool", session_id: "r1", agent_id: "a1", sequence: 4, timestamp_ms: 6, content: "purple tool output" },
    { kind: "user_prompt", session_id: "r1", agent_id: "a2", sequence: 8, timestamp_ms: 9, content: "is purple ready?" },
  ] } }
  assert.deepEqual(conversationHits(reply, "purple"), [
    { room_id: "r1", agent_id: "a2", sequence: 8, timestamp_ms: 9, line: "is purple ready?" },
    { room_id: "r1", agent_id: "a1", sequence: 3, timestamp_ms: 5, line: "we ship the Purple build today" },
  ])
  assert.throws(() => conversationHits({ Error: { message: "denied" } }, "purple"), /denied/)
  const long = `${"word ".repeat(80)}needle${" tail".repeat(80)}`
  assert.ok(matchLine(long, "needle")!.includes("needle"))
  assert.ok(matchLine(long, "needle")!.length <= 240)
})

/** A machine's recall as the pinned kernel answers `SearchRecall`: no Room only for its owner, one exact kind, ascending by sequence,
 *  at most 500 events, and `next_sequence` only when the page is full. */
function recallMachine(events: readonly { kind: string; session_id: string; agent_id: string; sequence: number; timestamp_ms: number; content: string }[], owner: boolean) {
  const sent: { query: string; session_id: string | null; kind: string | null; after_sequence: number | null; limit: number | null }[] = []
  const requestKernel = async (_kernel: KernelId, request: unknown): Promise<Record<string, unknown>> => {
    const search = (request as { SearchRecall: (typeof sent)[number] }).SearchRecall
    sent.push(search)
    if (search.session_id === null && !owner) return { Error: { message: "recall without a room: every room's history is the machine owner's" } }
    const limit = Math.min(Math.max(search.limit ?? 100, 1), 500)
    const page = events.filter(event => (search.session_id === null || event.session_id === search.session_id) && (!search.kind || event.kind === search.kind)
      && event.sequence > (search.after_sequence ?? 0) && event.content.toLowerCase().includes(search.query.toLowerCase())).slice(0, limit)
    return { RecallEvents: { events: page, next_sequence: page.length === limit ? page[page.length - 1]!.sequence : null } }
  }
  return { sent, navigator: { requestKernel } }
}
const said = (sequence: number, room: string, agent: string, content: string, kind = "provider_output") => ({ kind, session_id: room, agent_id: agent, sequence, timestamp_ms: sequence * 10, content })

test("search: a Private Room's member who does not own the machine gets their Room's lines; every request names a Room", async () => {
  const machine = recallMachine([said(1, "private-room", "a1", "the purple plan"), said(2, "other-room", "a2", "purple elsewhere")], false)
  const hits = await searchConversations(machine.navigator, b3, " purple ", ["private-room"])
  assert.deepEqual(hits, [{ room_id: "private-room", agent_id: "a1", sequence: 1, timestamp_ms: 10, line: "the purple plan" }])
  assert.ok(machine.sent.length > 0 && machine.sent.every(search => search.session_id === "private-room" && search.query === "purple"))
  assert.deepEqual(await searchConversations(machine.navigator, b3, "purple", []), [], "no Room listed, nothing asked")
  assert.equal(agentsSearchResource.cache, "memory", "conversation text is never stored")
})

test("search: paging past other events finds a later conversation line, and each agent keeps its newest line", async () => {
  const events = [
    ...Array.from({ length: 1200 }, (_, index) => said(index + 1, "r1", "a1", `purple tool output ${index}`, "provider_tool")),
    said(1300, "r1", "a2", "purple at last"),
    ...Array.from({ length: 700 }, (_, index) => said(2000 + index, "r1", "a1", `purple answer ${index}`)),
    said(3000, "r1", "a1", "the newest purple word", "user_prompt"),
  ]
  const machine = recallMachine(events, true)
  const hits = await searchConversations(machine.navigator, mac, "purple", ["r1"])
  assert.deepEqual(hits, [
    { room_id: "r1", agent_id: "a1", sequence: 3000, timestamp_ms: 30000, line: "the newest purple word" },
    { room_id: "r1", agent_id: "a2", sequence: 1300, timestamp_ms: 13000, line: "purple at last" },
  ])
  assert.ok(machine.sent.every(search => search.limit === 500), "pages of the kernel's most")
})

test("search: a Room is paged by its cursor to its end, so a match only on a late page is found and is the agent's newest line", async () => {
  // Past the ten pages of 500 a search once stopped at: a2's only line and a1's newest are on the 13th page.
  const events = [
    said(1, "r1", "a1", "an old purple answer"),
    ...Array.from({ length: 6000 }, (_, index) => said(index + 2, "r1", "a1", `purple tool output ${index}`, "provider_tool")),
    said(6100, "r1", "a2", "purple, finally"),
    said(6200, "r1", "a1", "the newest purple word", "user_prompt"),
  ]
  const machine = recallMachine(events, true)
  const hits = await searchConversations(machine.navigator, mac, "purple", ["r1"])
  assert.deepEqual(hits.map(hit => [hit.agent_id, hit.sequence, hit.line]), [["a1", 6200, "the newest purple word"], ["a2", 6100, "purple, finally"]])
  assert.equal(machine.sent.length, 13, "every page to the end, each once")
  assert.deepEqual(machine.sent.slice(0, 3).map(search => search.after_sequence), [null, 500, 1000], "each page after the last one's cursor")
})

test("search: a slow Room does not hold back another Room's lines: each Room's lines are passed on as it completes", async () => {
  const machine = recallMachine([said(1, "fast", "a1", "purple here"), said(2, "slow", "a2", "purple there")], true)
  let answerSlow = () => {}
  const slowAnswered = new Promise<void>(resolve => { answerSlow = resolve })
  const requestKernel: typeof machine.navigator.requestKernel = async (kernel, request) => {
    if ((request as { SearchRecall: { session_id: string } }).SearchRecall.session_id === "slow") await slowAnswered
    return machine.navigator.requestKernel(kernel, request)
  }
  const published: string[][] = []
  let passedOn = () => {}
  const fastPassedOn = new Promise<void>(resolve => { passedOn = resolve })
  const search = searchConversations({ requestKernel }, mac, "purple", ["slow", "fast"], { onRoom: (room, hits) => { published.push([room, ...hits.map(hit => hit.agent_id)]); passedOn() } })
  await Promise.race([fastPassedOn, new Promise(resolve => setTimeout(resolve, 200))])
  assert.deepEqual(published, [["fast", "a1"]], "the fast Room's line, while the slow Room has not answered")
  answerSlow()
  assert.deepEqual((await search).map(hit => hit.agent_id), ["a2", "a1"])
  assert.deepEqual(published, [["fast", "a1"], ["slow", "a2"]], "then the slow Room's own lines")
})

test("search: a replaced search asks for no further page and passes nothing on", async () => {
  const machine = recallMachine(Array.from({ length: 1600 }, (_, index) => said(index + 1, "r1", "a1", `purple ${index}`)), true)
  const replaced = new AbortController()
  const requestKernel: typeof machine.navigator.requestKernel = async (kernel, request) => {
    const reply = await machine.navigator.requestKernel(kernel, request)
    replaced.abort() // the text changed while the first page was in flight
    return reply
  }
  const published: unknown[] = []
  const outcome = await searchConversations({ requestKernel }, mac, "purple", ["r1"], { onRoom: (_room, hits) => published.push(hits), signal: replaced.signal })
    .then(() => null, (error: unknown) => error)
  assert.equal(machine.sent.length, 1, "no page after the one in flight")
  assert.equal(published.length, 0, "nothing passed on")
  assert.equal((outcome as Error | null)?.name, "AbortError", "the search ends with the abort")
})

test("search: a Room that refuses is reported and the others still answer; when every Room refuses the machine's search fails", async () => {
  const machine = recallMachine([said(1, "r1", "a1", "purple one")], false)
  const refused: unknown[] = []
  const requestKernel: typeof machine.navigator.requestKernel = async (kernel, request) =>
    (request as { SearchRecall: { session_id: string } }).SearchRecall.session_id === "gone" ? { Error: { message: "not a member" } } : machine.navigator.requestKernel(kernel, request)
  assert.deepEqual((await searchConversations({ requestKernel }, b3, "purple", ["r1", "gone"], { onRoomFailure: error => refused.push(error) })).map(hit => hit.agent_id), ["a1"])
  assert.match(String(refused[0]), /not a member/)
  await assert.rejects(searchConversations({ requestKernel }, b3, "purple", ["gone"]), /not a member/)
})

test("the panel's filters and grouping are read from the layout section, each field the default unless the panel knows its shape", () => {
  const section = (fields: Record<string, unknown>) => ({ dock: { apps: {} }, ...fields }) as Parameters<typeof agentsPanelChoicesOf>[0]
  const state: AgentsPanelChoices = { group: "room", filters: { machines: ["b3"], projects: ["b3/infra"], rooms: [] } }
  assert.deepEqual(agentsPanelChoicesOf(section({ panelGrouping: state.group, panelFilters: state.filters })), state)
  assert.deepEqual(agentsPanelChoicesOf(null), defaultAgentsPanelChoices, "no document yet")
  assert.deepEqual(agentsPanelChoicesOf(section({ panelGrouping: "size", panelFilters: state.filters })), { ...state, group: "status" }, "an unknown grouping")
  assert.deepEqual(agentsPanelChoicesOf(section({ panelGrouping: "room", panelFilters: { machines: ["b3"] } })), { group: "room", filters: noAgentsPanelFilters }, "filters missing a list")
})

test("Row 1077: collapsed status groups are read from the layout section, ignoring unknown values", () => {
  const section = (fields: Record<string, unknown>) => ({ dock: { apps: {} }, ...fields }) as Parameters<typeof agentsPanelCollapsedStatusesOf>[0]
  assert.deepEqual(agentsPanelCollapsedStatusesOf(null), [])
  assert.deepEqual(agentsPanelCollapsedStatusesOf(section({})), [])
  assert.deepEqual(agentsPanelCollapsedStatusesOf(section({ panelCollapsedStatuses: ["idle", "blocked", "bogus", "idle"] })), ["idle", "blocked"])
  assert.deepEqual(agentsPanelCollapsedStatusesOf(section({ panelCollapsedStatuses: "idle" })), [])
})

test("the aggregator's empty answer lists nothing and counts nothing", () => {
  const empty = personAgents({ outline: [], kernels: { order: [], byId: {} }, inboxes: new Map() })
  assert.equal(agentsPanelView(empty, noAgentsPanelFilters, "status", noSearch).empty, "none")
  assert.deepEqual(empty.totals, { working: 0, waiting: 0, blocked: 0, done: 0, idle: 0 })
})
