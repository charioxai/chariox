// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { createStore } from "../store.js"
import type { AgentsState, AgentSummary } from "../navigator/agents-store.js"
import type { AssistantsState } from "../navigator/assistants-store.js"
import type { KernelItem, KernelsState } from "../navigator/kernels-store.js"
import { kernelId } from "../navigator/test-support.js"
import type { AgentRef } from "../prompt-target.js"
import type { PromptFailure } from "./prompt-failure.js"
import { StopScopeChanged, StopUnconfirmed, turnOnlyStop, type PendingUserPrompt, type StopScope } from "./prompt-service.js"
import { readStopEnds, startStopTurns, stopEndsOf, stopTurnOf } from "./stop-turns.js"

type Receipt = { readonly startedNext: boolean; readonly cancelledPromptId: string | null }
const k1 = kernelId("k1")
const agentA: AgentRef = { kernelId: k1, sessionId: "r", agentId: "a" }
const agentB: AgentRef = { ...agentA, agentId: "b" }

const listing = (agent: AgentRef, working: boolean): AgentSummary => ({ kernelId: agent.kernelId, roomId: agent.sessionId, id: agent.agentId, agentRef: agent.agentId, name: agent.agentId, provider: null, model: null, role: "regular", status: working ? "working" : "idle", working, unread: false, hidden: false, location: null, slice: null, runsOnKernelId: null, createdAtMs: 0, lastPromptAtMs: null })
const kernelItem = (up: boolean): KernelItem => ({
  id: k1, name: "Kernel one", machineName: null, issuer: "cloud", presence: "online", machinePresence: "unknown",
  link: up ? { state: "ready", protocol: 700 } : { state: "reconnecting", reason: "link lost" },
  heartbeatAt: null, heardAt: null, lastSeenAt: null, failedSince: null, failedAttempts: 0, droppedAt: null,
  // A lost transport keeps its green indicator during the central health grace period.
  connectivity: { state: "connected", protocol: 700 },
})

function harness() {
  const agents = createStore<AgentsState>({ k1: { r: [listing(agentA, true), listing(agentB, true)] } })
  const kernels = createStore<KernelsState>({ order: [k1], byId: { k1: kernelItem(true) } })
  const failures = createStore<readonly PromptFailure[]>([])
  const pending = createStore<readonly PendingUserPrompt[]>([])
  const requests: { readonly agent: AgentRef; readonly scope: StopScope; readonly resolve: (receipt: Receipt) => void; readonly reject: (error: Error) => void }[] = []
  const kernel = { active: null as { id: string; status: string } | null, readsFail: false, reads: 0 }
  const timers = new Set<() => void>()
  const stops = startStopTurns({
    request: (agent, scope) => new Promise<Receipt>((resolve, reject) => { requests.push({ agent, scope, resolve, reject }) }),
    prompts: {
      failures, pending,
      activePrompt: async () => { kernel.reads++; if (kernel.readsFail) throw new Error("The machine is not answering"); return kernel.active },
      fail: failure => failures.update(rows => [...rows, failure]),
      dismissFailure: (agent, action) => failures.update(rows => rows.filter(row => !(row.agent.agentId === agent.agentId && (action === undefined || row.action === action)))),
    },
    agents, kernels,
    schedule: run => { timers.add(run); return () => { timers.delete(run) } },
    ends: createStore({}),
  })
  const flush = () => new Promise<void>(resolve => setImmediate(resolve))
  const said = () => failures.get().map(failure => failure.cause.kind === "refused" ? failure.cause.reason : failure.cause.kind)
  const turn = (agent = agentA) => stopTurnOf(stops.turns.get(), agent)
  const phase = (agent = agentA) => turn(agent)?.phase ?? null
  /** A Room list read: every read hands out new agent objects, as the Navigator does. */
  const list = (working: boolean, agent = agentA) => agents.update(state => ({ k1: { r: (state.k1!.r!).map(row => row.id === agent.agentId ? listing(agent, working) : { ...row }) } }))
  const link = (up: boolean) => kernels.update(() => ({ order: [k1], byId: { k1: kernelItem(up) } }))
  const settleTimer = async () => { for (const run of [...timers]) { timers.delete(run); run() } await flush() }
  return { stops, requests, kernel, failures, pending, said, turn, phase, list, link, flush, settleTimer, timers, agents, kernels }
}
const lose = (request: { reject(error: Error): void }, promptId: string) => request.reject(new StopUnconfirmed(promptId, new Error("websocket closed")))

test("row 2067 a Stop during the start stays Stopping… while the Room list calls the agent idle, however long the start takes, and ends with it", async () => {
  const h = harness()
  h.pending.update(() => [{ id: "row", agent: agentA, text: "Add up the list", attachments: [], state: "sending", sentAtMs: 0 }])
  h.list(false)
  h.stops.stop(agentA, { turn: true, ends: [] })
  h.list(false)
  assert.equal(h.phase(), "asking")
  await h.settleTimer()
  await h.settleTimer()
  assert.equal(h.phase(), "asking")
  assert.deepEqual(h.said(), [], "a start that takes long is no Stop that failed")
  h.pending.update(() => [])
  h.requests[0]!.resolve({ startedNext: false, cancelledPromptId: null })
  await h.flush()
  assert.equal(h.phase(), null)
  assert.deepEqual(h.said(), [])
})

test("UX-STOP-TURN a Stop shows asking until the kernel answers, then accepted until the Room list reports the agent idle", async () => {
  const h = harness()
  h.stops.stop(agentA, turnOnlyStop)
  assert.equal(h.phase(), "asking")
  h.stops.stop(agentA, turnOnlyStop)
  assert.equal(h.requests.length, 1, "a second Stop for the same agent is not sent while one is open")
  h.kernel.active = { id: "p-1", status: "Cancelling" }
  h.requests[0]!.resolve({ startedNext: false, cancelledPromptId: "p-1" })
  await h.flush()
  assert.equal(h.phase(), "accepted")
  h.list(true)
  await h.flush()
  assert.equal(h.phase(), "accepted", "a Room list read that changes nothing leaves the Stop accepted")
  h.list(false)
  assert.equal(h.phase(), null, "the idle listing ends it")
})

test("UX-STOP-TURN a successor the kernel starts after a Stop ends the attempt without an idle snapshot", async () => {
  const h = harness()
  h.kernel.active = { id: "p-1", status: "Cancelling" }
  h.stops.stop(agentA, turnOnlyStop)
  h.requests[0]!.resolve({ startedNext: false, cancelledPromptId: "p-1" })
  await h.flush()
  h.kernel.active = { id: "p-2", status: "Running" }
  h.list(true)
  await h.flush()
  assert.equal(h.phase(), null, "the button is Stop again for the new turn")
  await h.settleTimer()
  assert.deepEqual(h.said(), [], "no claim that the cancelled turn is still running")
  h.stops.stop(agentA, turnOnlyStop)
  assert.equal(h.requests.length, 2, "Stop works on the new turn at once")
})

test("UX-STOP-TURN a queued prompt the kernel started in the receipt ends the attempt", async () => {
  const h = harness()
  h.stops.stop(agentA, turnOnlyStop)
  h.requests[0]!.resolve({ startedNext: true, cancelledPromptId: "p-1" })
  await h.flush()
  assert.equal(h.phase(), null)
})

test("UX-STOP-TURN the settle timer checks for a successor before saying the turn is still running", async () => {
  const h = harness()
  h.kernel.active = { id: "p-1", status: "Cancelling" }
  h.stops.stop(agentA, turnOnlyStop)
  h.requests[0]!.resolve({ startedNext: false, cancelledPromptId: "p-1" })
  await h.flush()
  h.kernel.active = { id: "p-2", status: "Running" }
  await h.settleTimer()
  assert.deepEqual([h.phase(), h.said()], [null, []])
})

test("UX-STOP-TURN no timer decides the outcome while the link is down, and the link's return resolves a Stop the kernel completed", async () => {
  const h = harness()
  h.stops.stop(agentA, turnOnlyStop)
  h.link(false)
  assert.equal(h.kernels.get().byId.k1?.connectivity.state, "connected", "the status dot keeps the grace period")
  assert.equal(h.turn()?.linkDown, true)
  assert.equal(h.timers.size, 0, "no timer runs while the link is down")
  lose(h.requests[0]!, "p-1")
  await h.flush()
  assert.deepEqual([h.phase(), h.said(), h.kernel.reads], ["asking", [], 0], "still waiting for the kernel, not decided, and not asked")
  h.kernel.active = null
  h.link(true)
  await h.flush()
  assert.deepEqual([h.phase(), h.said()], ["accepted", []], "the kernel has no such turn any more: the Stop took")
  assert.ok(h.kernel.reads > 0)
})

test("UX-STOP-TURN a Stop the kernel never took ends as an error with Stop available again when the link returns", async () => {
  const h = harness()
  h.kernel.active = { id: "p-1", status: "Running" }
  h.stops.stop(agentA, turnOnlyStop)
  h.link(false)
  lose(h.requests[0]!, "p-1")
  await h.flush()
  h.link(true)
  await h.flush()
  assert.equal(h.phase(), null)
  assert.match(h.said().at(-1) ?? "", /did not take the Stop and this turn is still running/)
  h.stops.stop(agentA, turnOnlyStop)
  assert.equal(h.requests.length, 2, "Stop can be pressed again")
})

test("UX-STOP-TURN a turn the kernel is still ending when the link returns gets one settle window, then an error", async () => {
  const h = harness()
  h.kernel.active = { id: "p-1", status: "Cancelling" }
  h.stops.stop(agentA, turnOnlyStop)
  h.link(false)
  lose(h.requests[0]!, "p-1")
  await h.flush()
  h.link(true)
  await h.flush()
  assert.deepEqual([h.phase(), h.said()], ["accepted", []])
  await h.settleTimer()
  assert.match(h.said().at(-1) ?? "", /took the Stop but this turn is still running/)
  assert.equal(h.phase(), null)
})

test("UX-STOP-TURN a read that fails when the link returns keeps the state and asks again", async () => {
  const h = harness()
  h.stops.stop(agentA, turnOnlyStop)
  h.link(false)
  lose(h.requests[0]!, "p-1")
  await h.flush()
  h.kernel.readsFail = true
  h.link(true)
  await h.flush()
  assert.deepEqual([h.phase(), h.said()], ["asking", []], "nothing is decided by a failed read")
  h.kernel.readsFail = false
  await h.settleTimer()
  assert.deepEqual([h.phase(), h.said()], ["accepted", []], "the retry found the turn over")
})

test("UX-STOP-TURN a Stop whose request is still unanswered when the link drops is not called refused or still running", async () => {
  const h = harness()
  h.stops.stop(agentA, turnOnlyStop)
  h.link(false)
  await h.settleTimer()
  assert.deepEqual([h.phase(), h.said(), h.kernel.reads], ["asking", [], 0])
})

test("UX-STOP-TURN a request error other than an unanswered Stop ends the attempt so Stop can be pressed again", async () => {
  const h = harness()
  h.stops.stop(agentA, turnOnlyStop)
  h.requests[0]!.reject(new Error("The kernel refused"))
  await h.flush()
  assert.equal(h.phase(), null)
})

test("UX-STOP-TURN one agent's Stop does not disturb another's, and each keeps its own timer", async () => {
  const h = harness()
  h.kernel.active = { id: "p-b", status: "Cancelling" }
  h.stops.stop(agentA, turnOnlyStop)
  h.stops.stop(agentB, turnOnlyStop)
  h.requests[1]!.resolve({ startedNext: false, cancelledPromptId: "p-b" })
  await h.flush()
  h.requests[0]!.reject(new Error("The provider is not answering"))
  await h.flush()
  assert.deepEqual([h.phase(agentA), h.phase(agentB)], [null, "accepted"])
  await h.settleTimer()
  assert.match(h.said().at(-1) ?? "", /still running/)
})

test("UX-STOP-TURN an ended reconciliation keeps the stopped prompt so a successor is seen before any idle listing", async () => {
  const h = harness()
  h.stops.stop(agentA, turnOnlyStop)
  h.link(false)
  lose(h.requests[0]!, "p-1")
  await h.flush()
  h.kernel.active = null
  h.link(true)
  await h.flush()
  assert.equal(h.phase(), "accepted", "the kernel has no active turn; the list still says working")
  h.kernel.active = { id: "p-2", status: "Running" }
  h.list(true)
  await h.flush()
  assert.equal(h.phase(), null, "the new turn is offered Stop")
  h.stops.stop(agentA, turnOnlyStop)
  assert.equal(h.requests.length, 2, "and a Stop for it is sent")
})

test("UX-STOP-TURN an unconfirmed Stop survives its view and is read back by id on reconnect", async () => {
  const h = harness()
  h.kernel.active = { id: "p-1", status: "Running" }
  h.stops.stop(agentA, turnOnlyStop)
  h.link(false)
  // The person selects another agent and closes the inspector: views only read `turns`, nothing is released.
  assert.equal(h.phase(agentB), null)
  lose(h.requests[0]!, "p-1")
  await h.flush()
  assert.equal(h.phase(agentA), "asking", "the Stop is still open for its agent")
  h.link(true)
  await h.flush()
  assert.equal(h.phase(agentA), null)
  assert.match(h.said().at(-1) ?? "", /did not take the Stop and this turn is still running/, "returning to the agent shows what became of the Stop")
  assert.equal(h.failures.get()[0]!.agent.agentId, "a")
})

test("UX-STOP-TURN an idle listing dismisses a Stop failure, and closing drops every attempt", async () => {
  const h = harness()
  h.kernel.active = { id: "p-1", status: "Running" }
  h.stops.stop(agentA, turnOnlyStop)
  h.link(false)
  lose(h.requests[0]!, "p-1")
  await h.flush()
  h.link(true)
  await h.flush()
  assert.equal(h.failures.get().length, 1)
  h.list(false)
  assert.deepEqual(h.failures.get(), [])
  h.list(true)
  h.stops.stop(agentA, turnOnlyStop)
  h.stops.close()
  assert.deepEqual([h.stops.turns.get(), h.timers.size], [[], 0])
})

test("UX-STOP-TURN a Stop of a waiting agent, which no turn runs for, is over once the kernel has ended what it waited on", async () => {
  const h = harness()
  h.list(false)
  h.stops.stop(agentA, turnOnlyStop)
  assert.equal(h.phase(), "asking")
  h.requests[0]!.resolve({ startedNext: false, cancelledPromptId: null })
  await h.flush()
  assert.equal(h.phase(), null, "no turn is left to see end")
  assert.equal(h.kernel.reads, 0, "no turn is read back")
  assert.deepEqual(h.said(), [])
})

test("UX-STOP-TURN what a Stop ends is read per agent from the open Rooms' liveness", () => {
  const ends = readStopEnds([{ kernelId: k1, roomId: "r", agents: [
    { id: "a", name: "a", provider: "codex", model: "", status: "waiting", unread: false, hidden: false, banners: [], liveness: { stalled: false, events: [], stopEnds: [{ kind: "sub_agent", label: "sub-agent reviewer" }] } },
    { id: "b", name: "b", provider: "codex", model: "", status: "idle", unread: false, hidden: false, banners: [] },
  ] }])
  assert.deepEqual(stopEndsOf(ends, agentA), [{ kind: "sub_agent", label: "sub-agent reviewer" }])
  assert.deepEqual(stopEndsOf(ends, agentB), [])
  assert.deepEqual(stopEndsOf(ends, null), [])
})

test("UX-STOP-TURN row 868 a Stop the kernel's read puts outside what the person approved ends quietly and hands back what to confirm now", async () => {
  const h = harness()
  h.list(false)
  const asked: StopScope[] = []
  const ends = [{ kind: "sub_agent", label: "sub-agent reviewer" }] as const
  h.stops.stop(agentA, { turn: false, ends }, scope => { asked.push(scope) })
  assert.deepEqual(h.requests[0]!.scope, { turn: false, ends }, "the approved scope goes with the request")
  h.requests[0]!.reject(new StopScopeChanged({ turn: false, ends: [...ends, { kind: "command", label: "cargo build" }] }))
  await h.flush()
  assert.equal(h.phase(), null)
  assert.deepEqual(asked, [{ turn: false, ends: [...ends, { kind: "command", label: "cargo build" }] }])
  assert.deepEqual(h.said(), [], "no failure: the person is asked again")
})

test("UX-STOP-TURN row 868 a changed scope that no view can ask about again is a failure, not a Stop that silently did nothing", async () => {
  const h = harness()
  h.stops.stop(agentA, turnOnlyStop)
  h.requests[0]!.reject(new StopScopeChanged({ turn: false, ends: [{ kind: "declared", label: "wait deploy finishes" }] }))
  await h.flush()
  assert.equal(h.phase(), null, "Stop can be pressed again")
  assert.deepEqual(h.said(), ["what this agent is doing changed since Stop was pressed, so nothing was stopped"])
})

test("UX-STOP-TURN row 868 a view that takes no action on a changed scope gets a failure, even before the Room list shows the turn the kernel says started", async () => {
  const h = harness()
  h.list(false)
  const ends = [{ kind: "declared", label: "wait deploy finishes" }] as const
  h.stops.stop(agentA, { turn: false, ends }, () => false)
  h.requests[0]!.reject(new StopScopeChanged({ turn: true, ends }))
  await h.flush()
  assert.equal(h.phase(), null)
  assert.deepEqual(h.said(), ["what this agent is doing changed again before the machine took the Stop, so nothing was stopped"])
  h.list(true)
  assert.equal(h.said().length, 1, "it stays while the turn runs")
})

test("row 2951 an Assistant absent from the Room list clears accepted on idle and allows Stop on fresh prompts (2nd, 3rd, and on another machine)", async () => {
  const k2 = kernelId("k2")
  const asst1: AgentRef = { kernelId: k1, sessionId: "hidden-1", agentId: "helper-1" }
  const asst2: AgentRef = { kernelId: k2, sessionId: "hidden-1", agentId: "helper-1" }
  const agents = createStore<AgentsState>({})
  const assistants = createStore<AssistantsState>({
    [k1]: [{ assistant_id: "a1", name: "Alpha", provider: "claude", is_default: true, thread: { session_id: "hidden-1", agent_id: "helper-1" }, created_at_ms: 1, activity: "working" }],
    [k2]: [{ assistant_id: "a2", name: "Remote", provider: "claude", is_default: true, thread: { session_id: "hidden-1", agent_id: "helper-1" }, created_at_ms: 2, activity: "working" }],
  })
  const kernels = createStore<KernelsState>({
    order: [k1, k2],
    byId: { [k1]: kernelItem(true), [k2]: { ...kernelItem(true), id: k2, name: "Kernel two" } },
  })
  const failures = createStore<readonly PromptFailure[]>([])
  const pending = createStore<readonly PendingUserPrompt[]>([])
  const requests: { readonly agent: AgentRef; readonly resolve: (receipt: Receipt) => void }[] = []
  const activeByKernel: Record<string, { id: string; status: string } | null> = { [k1]: { id: "p-1", status: "Cancelling" }, [k2]: { id: "r-1", status: "Cancelling" } }
  const stops = startStopTurns({
    request: agent => new Promise<Receipt>(resolve => { requests.push({ agent, resolve }) }),
    prompts: {
      failures, pending,
      activePrompt: async agent => activeByKernel[agent.kernelId] ?? null,
      fail: failure => failures.update(rows => [...rows, failure]),
      dismissFailure: (agent, action) => failures.update(rows => rows.filter(row => !(row.agent.kernelId === agent.kernelId && row.agent.agentId === agent.agentId && (action === undefined || row.action === action)))),
    },
    agents, assistants, kernels,
    schedule: () => () => {},
    ends: createStore({}),
  })
  const flush = () => new Promise<void>(resolve => setImmediate(resolve))
  const phase = (agent: AgentRef) => stopTurnOf(stops.turns.get(), agent)?.phase ?? null
  const setActivity = (k: typeof k1, activity: "working" | "idle") => assistants.update(state => ({
    ...state,
    [k]: state[k]!.map(row => ({ ...row, activity })),
  }))

  // 1st Stop on k1: accepted while assistant still working, clears as soon as assistant becomes idle.
  stops.stop(asst1, turnOnlyStop)
  requests[0]!.resolve({ startedNext: false, cancelledPromptId: "p-1" })
  await flush()
  assert.equal(phase(asst1), "accepted")
  setActivity(k1, "idle")
  await flush()
  assert.equal(phase(asst1), null, "idle assistant clears accepted so fresh prompt can be stopped")

  // 2nd prompt & Stop on k1 (fresh prompt starts working, Stop works again; clears via successor without idle snapshot).
  activeByKernel[k1] = { id: "p-2", status: "Cancelling" }
  setActivity(k1, "working")
  stops.stop(asst1, turnOnlyStop)
  assert.equal(requests.length, 2, "2nd Stop is sent for fresh prompt")
  requests[1]!.resolve({ startedNext: false, cancelledPromptId: "p-2" })
  await flush()
  assert.equal(phase(asst1), "accepted")
  activeByKernel[k1] = { id: "p-3", status: "Running" }
  setActivity(k1, "working")
  await flush()
  assert.equal(phase(asst1), null, "successor on working assistant clears accepted")

  // 3rd Stop on k1.
  activeByKernel[k1] = { id: "p-3", status: "Cancelling" }
  stops.stop(asst1, turnOnlyStop)
  assert.equal(requests.length, 3, "3rd Stop is sent")
  requests[2]!.resolve({ startedNext: false, cancelledPromptId: "p-3" })
  await flush()
  setActivity(k1, "idle")
  await flush()
  assert.equal(phase(asst1), null)

  // Assistant on another machine (k2) with identical hidden thread id clears independently while k1 stays working.
  setActivity(k1, "working")
  stops.stop(asst2, turnOnlyStop)
  requests[3]!.resolve({ startedNext: false, cancelledPromptId: "r-1" })
  await flush()
  assert.equal(phase(asst2), "accepted")
  setActivity(k2, "idle")
  await flush()
  assert.equal(phase(asst2), null, "remote assistant clears accepted independently of k1")
  activeByKernel[k2] = { id: "r-2", status: "Running" }
  setActivity(k2, "working")
  stops.stop(asst2, turnOnlyStop)
  assert.equal(requests.length, 5, "remote assistant accepts Stop on its fresh prompt")
  stops.close()
})
