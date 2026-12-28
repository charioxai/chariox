// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"
import { JSDOM } from "jsdom"
import { readLiveness, liveActivityStep, type AgentRef, type KernelId, type Navigator, type RoomAgent, type RoomLiveness, type RoomSession, type RoomState, type RoomTranscript as Transcript, type RoomWaitEvent } from "@chariox/terminal-domain"
import { AgentPane } from "./agent-pane.js"
import { PinnedWaitRow, PaneWaitContext, WaitLine } from "./pane-activity.js"
import { paneStyles } from "./pane-styles.js"
import { phoneAssistantStyles } from "./phone-assistant-styles.js"
import { RoomTranscript } from "./room-transcript.js"
import { sendAgentPaneCommand } from "./agent-pane-commands.js"

const store = <T,>(value: T) => ({ get: () => value, subscribe: () => () => {} })
const navigator = { kernels: store({ byId: {}, order: [] }) } as unknown as Navigator

function setupDom(t: test.TestContext) {
  const dom = new JSDOM('<!doctype html><div id="app"></div>', { pretendToBeVisual: true })
  Object.assign(globalThis, { window: dom.window, document: dom.window.document, IS_REACT_ACT_ENVIRONMENT: true })
  const root = createRoot(dom.window.document.getElementById("app")!)
  t.after(async () => {
    await act(async () => root.unmount())
    dom.window.close()
  })
  return { dom, doc: dom.window.document, root }
}

function makeSession() {
  const cancelledWaits: Array<{ taskId: string; startedAtMs: number }> = []
  const cancelledWakes: string[] = []
  const session = {
    stops: store({ waits: [], wakes: [] }),
    cancelWait: async (taskId: string, startedAtMs: number) => {
      cancelledWaits.push({ taskId, startedAtMs })
      return { done: true }
    },
    cancelWake: async (wakeId: string) => {
      cancelledWakes.push(wakeId)
      return { done: true }
    },
  } as unknown as RoomSession
  return { session, cancelledWaits, cancelledWakes }
}

const now = Date.now()
const makeTask = (i: number, taskId = "work-1"): RoomWaitEvent => ({
  id: `wake-task-${i}`,
  label: `timer check-${i}`,
  kind: "timer",
  sinceMs: now - (i + 1) * 1000,
  taskId,
  waitStartedAtMs: now - 10_000,
  cancelWakeId: `wake-task-${i}`,
})

const makeSubAgent = (i: number, taskId = "work-1", label = `sub-agent worker-${i}`): RoomWaitEvent => ({
  id: `sub-reg-${i}`,
  label,
  kind: "sub_agent" as RoomWaitEvent["kind"],
  sinceMs: now - (i + 1) * 1000,
  taskId,
  waitStartedAtMs: now - 10_000,
})

test("row 2725 (Cause #1 RED on main): ending all waits and starting a new wait must start collapsed, never auto-expanded", async t => {
  const { doc, root } = setupDom(t)
  const { session } = makeSession()
  const agent: AgentRef = { kernelId: "k1" as KernelId, sessionId: "r1", agentId: "orch21" }

  await act(async () => root.render(<PinnedWaitRow navigator={navigator} agent={agent} events={[makeTask(1), makeTask(2)]} liveness={undefined} session={session} />))
  const trigger = doc.querySelector<HTMLButtonElement>("[data-wait-row] button[aria-expanded]")
  assert.ok(trigger, "wait toggle button should render")
  assert.equal(trigger.getAttribute("aria-expanded"), "false", "must start collapsed")

  // Person clicks to expand the list
  await act(async () => { trigger.click() })
  assert.equal(doc.querySelector("[data-wait-row] button[aria-expanded]")?.getAttribute("aria-expanded"), "true")
  assert.ok(doc.querySelector(".ap-wait-events"), "expanded list should render after click")

  // All waits end -> row renders null
  await act(async () => root.render(<PinnedWaitRow navigator={navigator} agent={agent} events={[]} liveness={undefined} session={session} />))
  assert.equal(doc.querySelector("[data-wait-row]") === null, true, "no row when no waits")

  // A new wait arrives later -> MUST start collapsed, NEVER pop open!
  await act(async () => root.render(<PinnedWaitRow navigator={navigator} agent={agent} events={[makeTask(3), makeTask(4)]} liveness={undefined} session={session} />))
  assert.equal(
    doc.querySelector("[data-wait-row] button[aria-expanded]")?.getAttribute("aria-expanded"),
    "false",
    "new wait after empty gap must start collapsed",
  )
  assert.equal(doc.querySelector(".ap-wait-events") === null, true, "expanded list must stay closed until person clicks")
})

test("row 2725 (Wanted 3): leaving pane, switching agent, or reconnecting collapses an opened Waiting list", async t => {
  const { doc, root } = setupDom(t)
  const { session } = makeSession()
  const orch: AgentRef = { kernelId: "k1" as KernelId, sessionId: "r1", agentId: "orch21" }
  const other: AgentRef = { kernelId: "k1" as KernelId, sessionId: "r1", agentId: "agent-2" }
  const tasks = [makeTask(1), makeTask(2)]

  // 1) Pane left (active: true -> false -> true) collapses
  await act(async () => root.render(<PinnedWaitRow navigator={navigator} agent={orch} events={tasks} liveness={undefined} session={session} {...{ active: true, deskActive: true, ready: true } as object} />))
  await act(async () => { doc.querySelector<HTMLButtonElement>("[data-wait-row] button[aria-expanded]")!.click() })
  assert.ok(doc.querySelector(".ap-wait-events"), "opened by person click")
  await act(async () => root.render(<PinnedWaitRow navigator={navigator} agent={orch} events={tasks} liveness={undefined} session={session} {...{ active: false, deskActive: true, ready: true } as object} />))
  await act(async () => root.render(<PinnedWaitRow navigator={navigator} agent={orch} events={tasks} liveness={undefined} session={session} {...{ active: true, deskActive: true, ready: true } as object} />))
  assert.equal(doc.querySelector(".ap-wait-events") === null, true, "returning after leaving pane must be collapsed")

  // 2) Switching agent on reused PinnedWaitRow collapses
  await act(async () => { doc.querySelector<HTMLButtonElement>("[data-wait-row] button[aria-expanded]")!.click() })
  assert.ok(doc.querySelector(".ap-wait-events"))
  await act(async () => root.render(<PinnedWaitRow navigator={navigator} agent={other} events={tasks} liveness={undefined} session={session} {...{ active: true, deskActive: true, ready: true } as object} />))
  assert.equal(doc.querySelector(".ap-wait-events") === null, true, "changing agent must collapse list")

  // 3) Reconnect (ready: true -> false -> true) collapses
  await act(async () => { doc.querySelector<HTMLButtonElement>("[data-wait-row] button[aria-expanded]")!.click() })
  assert.ok(doc.querySelector(".ap-wait-events"))
  await act(async () => root.render(<PinnedWaitRow navigator={navigator} agent={other} events={tasks} liveness={undefined} session={session} {...{ active: true, deskActive: true, ready: false } as object} />))
  await act(async () => root.render(<PinnedWaitRow navigator={navigator} agent={other} events={tasks} liveness={undefined} session={session} {...{ active: true, deskActive: true, ready: true } as object} />))
  assert.equal(doc.querySelector(".ap-wait-events") === null, true, "reconnect must collapse list")

  // 4) New wait arriving while the list is open collapses back to 1 line
  await act(async () => { doc.querySelector<HTMLButtonElement>("[data-wait-row] button[aria-expanded]")!.click() })
  assert.equal(doc.querySelector("[data-wait-row] button[aria-expanded]")?.getAttribute("aria-expanded"), "true")
  await act(async () => root.render(<PinnedWaitRow navigator={navigator} agent={other} events={[...tasks, makeTask(3)]} liveness={undefined} session={session} {...{ active: true, deskActive: true, ready: true } as object} />))
  assert.equal(doc.querySelector("[data-wait-row] button[aria-expanded]")?.getAttribute("aria-expanded"), "false", "a new wait arriving must collapse the list")

  // 5) Removing one item while open (e.g. clicking individual X) keeps the list open for further actions
  await act(async () => { doc.querySelector<HTMLButtonElement>("[data-wait-row] button[aria-expanded]")!.click() })
  assert.equal(doc.querySelector("[data-wait-row] button[aria-expanded]")?.getAttribute("aria-expanded"), "true")
  await act(async () => root.render(<PinnedWaitRow navigator={navigator} agent={other} events={tasks} liveness={undefined} session={session} {...{ active: true, deskActive: true, ready: true } as object} />))
  assert.equal(doc.querySelector("[data-wait-row] button[aria-expanded]")?.getAttribute("aria-expanded"), "true", "cancelling one wait item does not forcibly close the open list")
})

test("row 2725 (Wanted 1, 2, 7): excludes waits strictly by kind 'sub_agent', never by label prefix", async t => {
  const { doc, root } = setupDom(t)
  const { session } = makeSession()
  const agent: AgentRef = { kernelId: "k1" as KernelId, sessionId: "r1", agentId: "orch21" }

  // (a) 60 sub_agent waits and 0 tasks -> NO Waiting row at all
  const sixtySubAgents = Array.from({ length: 60 }, (_, i) => makeSubAgent(i + 1))
  const subOnlyLiveness = {
    stalled: false,
    waitingOn: { kind: "sub_agent", detail: "sub-agent worker-1", sinceMs: now - 5_000 },
    events: sixtySubAgents.map(e => ({ id: e.id, kind: "sub_agent", label: e.label, sinceMs: e.sinceMs! })),
  } as unknown as RoomLiveness
  await act(async () => root.render(<PinnedWaitRow navigator={navigator} agent={agent} events={sixtySubAgents} liveness={subOnlyLiveness} session={session} />))
  assert.equal(doc.querySelector("[data-wait-row]") === null, true, "60 sub-agents with 0 tasks must render NO Waiting row")

  // (b1) 60 sub_agent waits + 1 task -> 1-line row with only the 1 task (no 'and 60 more', no arrow)
  const oneTask = makeTask(1)
  await act(async () => root.render(<PinnedWaitRow navigator={navigator} agent={agent} events={[...sixtySubAgents, oneTask]} liveness={subOnlyLiveness} session={session} />))
  const row1 = doc.querySelector("[data-wait-row]")
  assert.ok(row1, "1 task alongside 60 sub-agents must show the Waiting row")
  assert.doesNotMatch(row1.textContent ?? "", /and \d+ more/, "sub-agents must not appear in 'and N more'")
  assert.match(row1.textContent ?? "", /^Waiting for check-1/)
  assert.equal(doc.querySelector("[data-wait-row] button[aria-expanded]") === null, true, "1 task shows no redundant expand toggle")

  // (b2) 60 sub_agent waits + 12 tasks -> collapsed with 'and 11 more', 12 items when expanded
  const twelveTasks = Array.from({ length: 12 }, (_, i) => makeTask(i + 1))
  await act(async () => root.render(<PinnedWaitRow navigator={navigator} agent={agent} events={[]} liveness={undefined} session={session} />))
  await act(async () => root.render(<PinnedWaitRow navigator={navigator} agent={agent} events={[...sixtySubAgents, ...twelveTasks]} liveness={subOnlyLiveness} session={session} />))
  assert.equal(doc.querySelector(".ap-wait-events") === null, true, "12 tasks must start collapsed")
  assert.match(doc.querySelector("[data-wait-row]")?.textContent ?? "", /and 11 more/)
  await act(async () => { doc.querySelector<HTMLButtonElement>("[data-wait-row] button[aria-expanded]")!.click() })
  assert.equal(doc.querySelectorAll("[data-wait-event]").length, 12, "expanded list must contain only the 12 tasks")

  // (7) Strictly by KIND, never by label prefix:
  // - kind 'sub_agent' whose label does NOT start with 'sub-agent ' is STILL excluded
  // - kind 'timer' whose label DOES start with 'sub-agent ' is STILL kept
  const unprefixedSub = makeSubAgent(99, "work-1", "worker-99")
  const prefixedTimer: RoomWaitEvent = { ...makeTask(99), label: "sub-agent cleanup timer" }
  await act(async () => root.render(<PinnedWaitRow navigator={navigator} agent={agent} events={[unprefixedSub, prefixedTimer]} liveness={undefined} session={session} />))
  assert.match(doc.querySelector("[data-wait-row]")?.textContent ?? "", /sub-agent cleanup timer/, "timer with 'sub-agent ' label must stay because its kind is timer")
  assert.doesNotMatch(doc.querySelector("[data-wait-row]")?.textContent ?? "", /worker-99/, "kind 'sub_agent' must be excluded even without 'sub-agent ' prefix")
})

test("row 2725 (Wanted 4): outer X stops only shown tasks via cancelWake when sharing taskId with a sub-agent", async t => {
  const { doc, root } = setupDom(t)
  const { session, cancelledWaits, cancelledWakes } = makeSession()
  const agent: AgentRef = { kernelId: "k1" as KernelId, sessionId: "r1", agentId: "orch21" }

  const sharedEvents = [makeSubAgent(1, "work-shared"), makeTask(1, "work-shared"), makeTask(2, "work-shared")]
  await act(async () => root.render(<PinnedWaitRow navigator={navigator} agent={agent} events={sharedEvents} liveness={undefined} session={session} />))
  const stopAllBtn = doc.querySelector<HTMLButtonElement>('[data-action="cancel-waits"]')
  assert.ok(stopAllBtn, "outer X must be present for stoppable tasks")
  await act(async () => { stopAllBtn.click() })
  const confirmBtn = doc.querySelector<HTMLButtonElement>('[data-action="confirm-cancel-waits"]')
  assert.ok(confirmBtn, "confirm dialog must appear")
  await act(async () => { confirmBtn.click() })
  assert.equal(cancelledWaits.length, 0, "must NEVER call cancelWait on a taskId that also carries a sub_agent wait")
  assert.deepEqual(cancelledWakes, ["wake-task-1", "wake-task-2"], "must cancel only the shown task wakes")
})

test("row 2725 (Wanted 6): Waiting row uses running tool-call classes, moving shimmer, no stripe background/border, and 1/3 cap", async t => {
  const { doc, root } = setupDom(t)
  const { session } = makeSession()
  const agent: AgentRef = { kernelId: "k1" as KernelId, sessionId: "r1", agentId: "orch21" }

  await act(async () => root.render(<PinnedWaitRow navigator={navigator} agent={agent} events={[makeTask(1), makeTask(2)]} liveness={undefined} session={session} />))
  const section = doc.querySelector<HTMLElement>("[data-wait-row]")
  assert.ok(section, "wait section should render")
  assert.ok(section.classList.contains("ap-step"), "must use ap-step class")
  assert.ok(section.classList.contains("live"), "active Waiting row must have live class for running tool-call shimmer")
  const directStepRow = section.querySelector(":scope > .ap-step-row")
  assert.ok(directStepRow, ".ap-step-row must be a direct child of .ap-step.live so tool-call shimmer, reduced-motion, and battery-saving rules apply directly")
  assert.ok(directStepRow.querySelector(".ap-what"), ".ap-what must sit inside direct .ap-step-row")
  assert.ok(directStepRow.querySelector(".icon-chevron"), "chevron must sit inside direct .ap-step-row")

  assert.doesNotMatch(paneStyles, /\.ap-step\.ap-wait\.live\s*>\s*\.ap-step-row\s+\.ap-what\s*\{\s*animation:\s*none/, "shimmer-disabling rule on line 144 must be deleted")
  assert.doesNotMatch(paneStyles, /\.ap-wait-pinned\s*\{[^}]*background:\s*var\(--panel\)/, "pinned Waiting row must not use stripe background var(--panel)")
  assert.doesNotMatch(paneStyles, /\.ap-wait-pinned\s*\{[^}]*background:\s*var\(--ap-surface\)/, "pinned Waiting row must not double-blend var(--ap-surface) over Opal glass")
  assert.match(paneStyles, /\.ap-wait-pinned\s*\{[^}]*background:\s*transparent/, "pinned Waiting row must use transparent background like a running tool call")
  assert.doesNotMatch(paneStyles, /\.ap-wait-pinned\s*\{[^}]*border-top:\s*var\(--rule\)/, "pinned Waiting row must not draw a stripe border-top line")
  assert.doesNotMatch(paneStyles, /\.ap-wait-pinned\s*\{[^}]*position:\s*sticky/, "pinned Waiting row sits below .agent-terminal and must not float with position: sticky")
  assert.doesNotMatch(paneStyles, /\.ap-wait-pinned\s*\{[^}]*z-index:/, "pinned Waiting row sits below .agent-terminal and needs no z-index")
  assert.match(paneStyles, /\.ap-wait-pinned\s*\{[^}]*margin:\s*0 auto;/, "pinned Waiting row must stack with zero extra top margin below a running tool line")
  assert.match(paneStyles, /\.ap-step\.live\s*>\s*\.ap-step-row\s+\.ap-what\.ap-wait-summary,\s*\.ap-wait-summary\s*\{\s*display:\s*inline-flex;/, "live Waiting summary must keep inline-flex so 'and N more' never clips on narrow phone panes")
  assert.match(paneStyles, /@container\s*\(max-width:\s*440px\)/, "narrow-pane wait container query must use a valid CSS length (no var() inside @container)")
  assert.match(paneStyles, /\.ap-wait-pinned\s*>\s*\.ap-steps\s*\{[^}]*overflow-y:\s*auto/, "expanded wait list must scroll inside")

  const twelveTasks = Array.from({ length: 12 }, (_, i) => ({
    ...makeTask(i + 1),
    label: i === 0 ? "timer check CI build" : `timer task ${i + 1}`,
    sinceMs: Date.now() - 30_000,
    dueAtMs: undefined,
  }))
  await act(async () => root.render(<PinnedWaitRow navigator={navigator} agent={agent} events={twelveTasks} liveness={undefined} session={session} />))
  const text = doc.querySelector("[data-wait-row]")?.textContent ?? ""
  assert.match(text, /^Waiting for check CI build \(\d+ s\) and 11 more$/, "collapsed summary must use 'Waiting for <name> (<age>) and N more' without 'timer' or repeated 'waiting'")
  assert.doesNotMatch(text, /Waiting on|\btimer\b|\(waiting /, "must not use 'Waiting on', 'timer' prefix, or double 'waiting'")
})

test("row 2725 (version skew): new page + old v0.1.3 'source' stays collapsed; old parser ignores unknown 'sub_agent' without throwing or empty lines", async t => {
  const { doc, root } = setupDom(t)
  const { session } = makeSession()
  const agent: AgentRef = { kernelId: "k1" as KernelId, sessionId: "r1", agentId: "orch21" }

  // (a) Old v0.1.3 kernel sends sub-agents as kind: "source" -> new page still keeps it collapsed
  const oldKernelEvents: RoomWaitEvent[] = Array.from({ length: 12 }, (_, i) => ({
    id: `old-sub-${i}`,
    label: `sub-agent worker-${i}`,
    kind: "source",
    sinceMs: now - (i + 1) * 1000,
    taskId: "work-old",
    waitStartedAtMs: now - 10_000,
  }))
  await act(async () => root.render(<PinnedWaitRow navigator={navigator} agent={agent} events={oldKernelEvents} liveness={undefined} session={session} />))
  assert.equal(doc.querySelector("[data-wait-row] button[aria-expanded]")?.getAttribute("aria-expanded"), "false", "old kernel source list must still start collapsed")
  assert.equal(doc.querySelector(".ap-wait-events") === null, true, "old kernel source list must not auto-expand")

  // (b) readLiveness with unknown/sub_agent kind must never throw or emit empty labels
  const parsed = readLiveness({
    stalled: false,
    waiting_on: { kind: "sub_agent", detail: "sub-agent a1", since_ms: now - 5_000 },
    waiting_events: [{ id: "e1", kind: "sub_agent", label: "sub-agent a1", since_ms: now - 5_000 }],
  })
  assert.ok(parsed !== undefined, "new readLiveness must accept kind 'sub_agent'")
  assert.equal(parsed.events.length, 1)
  assert.equal(parsed.events[0]!.kind, "sub_agent")
  assert.equal(parsed.waitingOn?.kind, "sub_agent")

  // Simulate an unknown future kind (matching what v0.1.3 readLiveness does when receiving 'sub_agent')
  const oldParserSim = readLiveness({
    stalled: false,
    waiting_on: { kind: "future_unknown_kind", detail: "sub-agent a1", since_ms: now - 5_000 },
    waiting_events: [{ id: "e1", kind: "future_unknown_kind", label: "sub-agent a1", since_ms: now - 5_000 }],
  })
  assert.equal(oldParserSim, undefined, "older parser drops unknown wait kind cleanly without crashing or producing an empty line")
})

test("row 2725 (1 task = no arrow): a single task shows no expand chevron or toggle button while keeping its summary and outer X", async t => {
  const { doc, root } = setupDom(t)
  const { session } = makeSession()
  const agent: AgentRef = { kernelId: "k1" as KernelId, sessionId: "r1", agentId: "orch21" }

  await act(async () => root.render(<PinnedWaitRow navigator={navigator} agent={agent} events={[makeTask(1)]} liveness={undefined} session={session} />))
  const row = doc.querySelector("[data-wait-row]")
  assert.ok(row, "single-task wait row should render")
  assert.equal(row.querySelector("button[aria-expanded]") === null, true, "single task must not render an expand toggle")
  assert.equal(row.querySelector(".icon-chevron") === null, true, "single task must not render a chevron arrow")
  assert.equal(row.querySelector('[data-action="cancel-waits"]') !== null, true, "single task keeps its outer X")
  assert.match(row.textContent ?? "", /^Waiting for check-1/)

  await act(async () => root.render(<PinnedWaitRow navigator={navigator} agent={agent} events={[makeTask(1), makeTask(2)]} liveness={undefined} session={session} />))
  assert.equal(doc.querySelector("[data-wait-row] button[aria-expanded]")?.getAttribute("aria-expanded"), "false", "2+ tasks keep collapsed expand toggle")
  assert.equal(doc.querySelector("[data-wait-row] .icon-chevron") !== null, true, "2+ tasks show chevron arrow")
})

test("row 2725 (ONE wording everywhere): 'Waiting for <name>', open list shows only clean name + time, watches/jobs/unnamed never leak internal IDs", async t => {
  const { doc, root } = setupDom(t)
  const { session } = makeSession()
  const agent: AgentRef = { kernelId: "k1" as KernelId, sessionId: "r1", agentId: "orch21" }
  const t0 = Date.now()
  const mixedTasks: RoomWaitEvent[] = [
    { id: "w1", label: "timer check CI build", kind: "timer", sinceMs: t0 - 30_000, taskId: "t1", waitStartedAtMs: t0 - 30_000, cancelWakeId: "wk1" },
    { id: "w2", label: "watcher ci-status", kind: "source", sinceMs: t0 - 25_000, taskId: "t1", waitStartedAtMs: t0 - 30_000, cancelWakeId: "wk2" },
    { id: "w3", label: "job release-build", kind: "source", sinceMs: t0 - 20_000, taskId: "t1", waitStartedAtMs: t0 - 30_000, cancelWakeId: "wk3" },
    { id: "w4", label: "reg-8f3c91a0b2c4", kind: "source", sinceMs: t0 - 15_000, taskId: "t1", waitStartedAtMs: t0 - 30_000, cancelWakeId: "wk4" },
    { id: "w5", label: "task spawn-prompt-agent-9f8e7d6c", kind: "source", sinceMs: t0 - 10_000, taskId: "t1", waitStartedAtMs: t0 - 30_000, cancelWakeId: "wk5" },
    { id: "w6", label: "timer", kind: "timer", sinceMs: t0 - 5_000, taskId: "t1", waitStartedAtMs: t0 - 30_000, cancelWakeId: "wk6" },
  ]
  await act(async () => root.render(<PinnedWaitRow navigator={navigator} agent={agent} events={mixedTasks} liveness={undefined} session={session} />))
  const collapsed = doc.querySelector("[data-wait-row]")?.textContent ?? ""
  assert.match(collapsed, /^Waiting for check CI build \(\d+ s\) and 5 more$/)
  assert.doesNotMatch(collapsed, /\btimer\b|Waiting on/)

  const toggle = doc.querySelector<HTMLButtonElement>("[data-wait-row] button[aria-expanded]")!
  await act(async () => { toggle.click() })
  const labels = [...doc.querySelectorAll(".ap-wait-item-label")].map(el => el.textContent?.trim())
  assert.deepEqual(labels, ["check CI build", "ci-status", "release-build", "an event", "an event", "a timer"])
  for (const label of labels) {
    assert.doesNotMatch(label ?? "", /spawn-prompt|reg-8f3c|^timer |^watcher |^job /)
  }
})

test("row 2725 (Room sidebar wait text): ONE wording 'Waiting for ...', never leaks internal 'spawn-prompt-...' or registration IDs", async () => {
  const domain = await import("@chariox/terminal-domain") as Record<string, unknown>
  const roomAgentWaitText = domain.roomAgentWaitText as ((liveness: RoomLiveness | null | undefined, fallback: RoomLiveness["waitingOn"] | null | undefined, nowMs: number) => string) | undefined
  const waitingForText = domain.waitingForText as (waitingOn: RoomLiveness["waitingOn"] | null | undefined, nowMs: number) => string
  assert.equal(typeof roomAgentWaitText, "function", "roomAgentWaitText must be exported from @chariox/terminal-domain")

  const t0 = Date.now()
  // Old 1103 kernel: waitingOn.detail leaked raw internal id 'spawn-prompt-agent-...' while events held resolved labels
  const oldKernelLiveness: RoomLiveness = {
    stalled: false,
    waitingOn: { kind: "source", detail: "spawn-prompt-agent-9f8e7d6c5b4a", sinceMs: t0 - 12_000 },
    events: [{ kind: "source", label: "sub-agent sub-12", sinceMs: t0 - 12_000 }],
  }
  const oldText = roomAgentWaitText!(oldKernelLiveness, oldKernelLiveness.waitingOn, t0)
  assert.doesNotMatch(oldText, /spawn-prompt/, "must never show raw spawn-prompt id in Room list")
  assert.equal(oldText, "Waiting for sub-agent sub-12 · 12 s")

  // 1121 kernel: 60 sub-agents only -> Mac decision: BOTH Room list AND outer Agents panel say only "Waiting"
  const sixtySubs: RoomLiveness = {
    stalled: false,
    waitingOn: { kind: "sub_agent", detail: "sub-agent sub-01", sinceMs: t0 - 45_000 },
    events: Array.from({ length: 60 }, (_, i) => ({ kind: "sub_agent" as const, label: `sub-agent sub-${i + 1}`, sinceMs: t0 - 45_000 })),
  }
  assert.equal(roomAgentWaitText!(sixtySubs, sixtySubs.waitingOn, t0), "Waiting")
  assert.equal(waitingForText(sixtySubs.waitingOn, t0), "Waiting")

  // 1121 kernel: 60 sub-agents + 1 task -> BOTH Room list AND outer Agents panel name the task ("Waiting for check CI build · 20 s")
  const mixed: RoomLiveness = {
    stalled: false,
    waitingOn: { kind: "sub_agent", detail: "sub-agent sub-01", sinceMs: t0 - 45_000 },
    events: [
      ...sixtySubs.events,
      { kind: "timer", label: "timer check CI build", sinceMs: t0 - 20_000 },
    ],
  }
  assert.equal(roomAgentWaitText!(mixed, mixed.waitingOn, t0), "Waiting for check CI build · 20 s")
  assert.equal(waitingForText({ kind: "timer", detail: "timer check CI build", sinceMs: t0 - 20_000 }, t0), "Waiting for check CI build · 20 s")

  // Watches & jobs use their human name; raw registration/spawn-prompt IDs fall back to plain words
  const watchLiveness: RoomLiveness = {
    stalled: false,
    events: [{ kind: "source", label: "watcher ci-status", sinceMs: t0 - 15_000 }],
  }
  assert.equal(roomAgentWaitText!(watchLiveness, null, t0), "Waiting for ci-status · 15 s")

  const rawLeak = waitingForText({ kind: "source", detail: "spawn-prompt-agent-9f8e7d6c5b4a", sinceMs: t0 - 12_000 }, t0)
  assert.doesNotMatch(rawLeak, /spawn-prompt/, "waitingForText must never leak internal spawn-prompt IDs")
  assert.equal(rawLeak, "Waiting")

  const rawRegLeak = waitingForText({ kind: "source", detail: "reg-8f3c91a0b2c4", sinceMs: t0 - 12_000 }, t0)
  assert.doesNotMatch(rawRegLeak, /reg-8f3c/, "waitingForText must never leak registration IDs")
  assert.equal(rawRegLeak, "Waiting")
})

test("row 2725 audit (Leak 1 — TurnClock & liveActivityStep): sub-agent waits never appear in running turn clock", () => {
  const t0 = Date.now()
  const subOnly: RoomLiveness = {
    stalled: false,
    waitingOn: { kind: "sub_agent", detail: "sub-agent helper-1", sinceMs: t0 - 15_000 },
    events: [{ id: "w-sub-1", kind: "sub_agent", label: "sub-agent helper-1", sinceMs: t0 - 15_000 }],
  }
  assert.equal(liveActivityStep(subOnly), undefined, "TurnClock must never render 'Waiting on sub-agent ...'")

  const mixed: RoomLiveness = {
    stalled: false,
    waitingOn: { kind: "sub_agent", detail: "sub-agent helper-1", sinceMs: t0 - 40_000 },
    events: [
      { id: "w-sub-1", kind: "sub_agent", label: "sub-agent helper-1", sinceMs: t0 - 40_000 },
      { id: "w-timer-1", kind: "timer", label: "timer check CI build", sinceMs: t0 - 10_000 },
    ],
  }
  const step = liveActivityStep(mixed)
  assert.ok(step && !/sub-agent/i.test(step), `TurnClock step must name the task, never a sub-agent (got: ${step})`)
})

test("row 2725 audit (Leak 2 — ToolRun suppressed chariox.wait): suppressed running wait never leaves a phantom shimmering Waiting group row", async t => {
  const { doc, root } = setupDom(t)
  const { session } = makeSession()
  Object.assign(session, { kernelId: "k1", roomId: "r1", loadBlob: async () => {}, readImage: async () => "", readVisual: async () => "" })
  const t0 = Date.now()
  const transcript: Transcript = {
    revision: "rev-1",
    cursor: null,
    paging: false,
    error: null,
    blobs: {},
    blobErrors: {},
    loadingBlobs: [],
    turns: [{
      turn_id: "turn-1",
      lifecycle: "completed",
      started_at_ms: t0 - 10_000,
      completed_at_ms: t0 - 5_000,
      user_prompt: null,
      entries: [
        {
          entry_index: 1,
          entry: {
            agent_id: "orch21",
            kind: "provider_tool",
            text: JSON.stringify({
              id: "call-1",
              tool: "bash",
              status: "completed",
              title: "Ran echo hi",
              input: { command: "echo hi" },
              blocks: [{ kind: "text", text: "hi" }],
            }),
          },
        },
        {
          entry_index: 2,
          entry: {
            agent_id: "orch21",
            kind: "provider_tool",
            text: JSON.stringify({
              id: "wait:work-1:1000",
              tool: "chariox.wait",
              work_id: "work-1",
              status: "running",
              background: true,
              started_at_ms: t0 - 5_000,
              finished_at_ms: null,
              input: { reason: "waiting on sub-agents" },
            }),
          },
        },
      ],
    }],
  }

  await act(async () => root.render(
    <RoomTranscript
      agentId="orch21"
      transcript={transcript}
      session={session}
      suppressLiveWait
    />,
  ))
  const text = doc.body.textContent ?? ""
  assert.match(text, /echo hi/, "the completed tool call must render in the transcript")
  assert.doesNotMatch(text, /\bWaiting\b|chariox\.wait/, "suppressed live chariox.wait must not produce a shimmering 'Waiting' CallRun group row")
  assert.equal(doc.querySelector(".ap-run.live") === null, true, "no live running CallRun when only the suppressed wait was running")
})

test("row 2725 audit (Leak 3 — WaitLine sub-agent-only, phone width 1-task, and no programmatic expand)", async t => {
  const { dom, doc, root } = setupDom(t)
  // Simulate phone width (<= 700px) so useCompact() returns true
  dom.window.matchMedia = ((query: string) => ({
    matches: query.includes("700px"),
    media: query,
    onchange: null,
    addEventListener: () => {},
    removeEventListener: () => {},
    addListener: () => {},
    removeListener: () => {},
    dispatchEvent: () => false,
  })) as unknown as typeof window.matchMedia

  // 1) Sub-agent-only wait must render nothing at all (neither row nor clickable phone overlay button)
  await act(async () => root.render(
    <WaitLine title="Waiting" status="running" events={[makeSubAgent(1), makeSubAgent(2)]} goalOwned={false} />,
  ))
  assert.equal(doc.querySelector(".ap-wait") === null, true, "WaitLine with only sub_agent events must render null on desktop and phone")

  // 2) Single task on phone width must NOT open an expandable disclosure button / popup
  await act(async () => root.render(
    <WaitLine title="Waiting" status="running" events={[makeTask(1)]} goalOwned={false} />,
  ))
  assert.equal(doc.querySelector(".ap-wait button[aria-expanded]") === null, true, "single-task WaitLine must not become expandable on phone width")

  // 3) Programmatic disclosure 'expand' must NEVER auto-open WaitLine (only the person's click opens it)
  await act(async () => root.render(
    <WaitLine title="Waiting" status="running" events={[makeTask(1), makeTask(2)]} goalOwned={false} />,
  ))
  const btn = doc.querySelector<HTMLButtonElement>(".ap-wait button[aria-expanded]")
  assert.ok(btn, "2-task WaitLine renders collapsed toggle")
  assert.equal(btn.getAttribute("aria-expanded"), "false")
  await act(async () => {
    sendAgentPaneCommand(doc.getElementById("app")!, { kind: "disclosure", action: "expand" })
  })
  assert.equal(
    doc.querySelector(".ap-wait button[aria-expanded]")?.getAttribute("aria-expanded"),
    "false",
    "programmatic disclosure expand must never open a Waiting list",
  )
})

test("row 2725 audit (Leak 5 & 6 — PinnedWaitRow fallback IDs, canExpand drop, visibilitychange, and phone mini/touch CSS)", async t => {
  const { doc, root } = setupDom(t)
  const { session } = makeSession()
  const agent: AgentRef = { kernelId: "k1" as KernelId, sessionId: "r1", agentId: "orch21" }
  const t0 = Date.now()

  // 1) Fallback liveness.events (e.g. sub-agent pane): replacing 2 waits with 2 DIFFERENT waits must collapse
  const firstFallback: RoomLiveness = {
    stalled: false,
    events: [
      { id: "ev-a", kind: "timer", label: "timer build A", sinceMs: t0 - 20_000 },
      { id: "ev-b", kind: "timer", label: "timer build B", sinceMs: t0 - 15_000 },
    ],
  }
  const secondFallback: RoomLiveness = {
    stalled: false,
    events: [
      { id: "ev-c", kind: "timer", label: "timer deploy C", sinceMs: t0 - 10_000 },
      { id: "ev-d", kind: "timer", label: "timer deploy D", sinceMs: t0 - 5_000 },
    ],
  }
  await act(async () => root.render(<PinnedWaitRow navigator={navigator} agent={agent} events={[]} liveness={firstFallback} session={session} />))
  await act(async () => { doc.querySelector<HTMLButtonElement>("[data-wait-row] button[aria-expanded]")!.click() })
  assert.equal(doc.querySelector("[data-wait-row] button[aria-expanded]")?.getAttribute("aria-expanded"), "true")

  await act(async () => root.render(<PinnedWaitRow navigator={navigator} agent={agent} events={[]} liveness={secondFallback} session={session} />))
  assert.equal(
    doc.querySelector("[data-wait-row] button[aria-expanded]")?.getAttribute("aria-expanded"),
    "false",
    "brand-new fallback liveness waits of the same length must collapse an opened list",
  )

  // 2) Dropping from 2 tasks to 1 task (canExpand: true -> false) and back to 2 tasks must stay collapsed
  const task1 = makeTask(1)
  const task2 = makeTask(2)
  await act(async () => root.render(<PinnedWaitRow navigator={navigator} agent={agent} events={[task1, task2]} liveness={undefined} session={session} />))
  await act(async () => { doc.querySelector<HTMLButtonElement>("[data-wait-row] button[aria-expanded]")!.click() })
  assert.equal(doc.querySelector("[data-wait-row] button[aria-expanded]")?.getAttribute("aria-expanded"), "true")
  await act(async () => root.render(<PinnedWaitRow navigator={navigator} agent={agent} events={[task1]} liveness={undefined} session={session} />))
  await act(async () => root.render(<PinnedWaitRow navigator={navigator} agent={agent} events={[task1, task2]} liveness={undefined} session={session} />))
  assert.equal(
    doc.querySelector("[data-wait-row] button[aria-expanded]")?.getAttribute("aria-expanded"),
    "false",
    "dropping to 1 task must reset open state so returning to 2 tasks stays collapsed",
  )

  // 3) Tab switch / phone lock (document.hidden -> true) collapses an opened list
  await act(async () => { doc.querySelector<HTMLButtonElement>("[data-wait-row] button[aria-expanded]")!.click() })
  assert.equal(doc.querySelector("[data-wait-row] button[aria-expanded]")?.getAttribute("aria-expanded"), "true")
  Object.defineProperty(doc, "hidden", { configurable: true, get: () => true })
  await act(async () => { doc.dispatchEvent(new doc.defaultView!.Event("visibilitychange")) })
  assert.equal(
    doc.querySelector("[data-wait-row] button[aria-expanded]")?.getAttribute("aria-expanded"),
    "false",
    "hiding the tab or locking the phone must collapse an opened Waiting list",
  )

  // 4) Phone mini assistant pane hides .ap-wait-pinned (not only retired .ap-wait-reason), and narrow phone enforces overflow + touch target
  assert.match(phoneAssistantStyles, /\[data-pane-size="mini"\][^\n]*\.ap-wait-pinned/, "phone mini assistant CSS must hide .ap-wait-pinned")
  assert.match(paneStyles, /\.ap-wait-pinned\s*>\s*\.ap-step-row[^\n]*overflow:\s*hidden/, "narrow-phone pinned row must guard horizontal overflow")
})

test("row 2725 video60 P1 (StoppableWait & PaneWaitContext): mixed work_id Remove All cancels only task wakes, never shared sub_agent work_id", async t => {
  const { doc, root } = setupDom(t)
  const { session, cancelledWaits, cancelledWakes } = makeSession()
  Object.assign(session, { kernelId: "k1", roomId: "r1", loadBlob: async () => {}, readImage: async () => "", readVisual: async () => "" })
  const t0 = Date.now()
  const waitTurnTranscript: Transcript = {
    revision: "rev-wait",
    cursor: null,
    paging: false,
    error: null,
    blobs: {},
    blobErrors: {},
    loadingBlobs: [],
    turns: [{
      turn_id: "turn-w",
      lifecycle: "completed",
      started_at_ms: t0 - 10_000,
      completed_at_ms: t0 - 5_000,
      user_prompt: null,
      entries: [{
        entry_index: 1,
        entry: {
          agent_id: "orch21",
          kind: "provider_tool",
          text: JSON.stringify({
            id: "wait:work-shared:1000",
            tool: "chariox.wait",
            work_id: "work-shared",
            status: "running",
            background: true,
            started_at_ms: 1000,
            finished_at_ms: null,
            input: { reason: "waiting" },
          }),
        },
      }],
    }],
  }

  // 1) Sub-agent-only task in PaneWaitContext -> StoppableWait must render null (even without suppressLiveWait)
  const subOnlyEvents: RoomWaitEvent[] = [makeSubAgent(1, "work-shared")]
  await act(async () => root.render(
    <PaneWaitContext.Provider value={{ waitEvents: subOnlyEvents }}>
      <RoomTranscript agentId="orch21" transcript={waitTurnTranscript} session={session} suppressLiveWait={false} />
    </PaneWaitContext.Provider>,
  ))
  assert.equal(doc.querySelector(".ap-wait") === null, true, "StoppableWait with only sub_agent events must render null")

  // 2) Mixed task + sub-agent sharing work-shared -> Remove All must call cancelWake on task wake, NEVER cancelWait
  const mixedEvents: RoomWaitEvent[] = [
    makeSubAgent(1, "work-shared"),
    makeTask(1, "work-shared"),
  ]
  await act(async () => root.render(
    <PaneWaitContext.Provider value={{ waitEvents: mixedEvents }}>
      <RoomTranscript agentId="orch21" transcript={waitTurnTranscript} session={session} suppressLiveWait={false} />
    </PaneWaitContext.Provider>,
  ))
  const removeBtn = doc.querySelector<HTMLButtonElement>('[data-action="cancel-wait"]')
  assert.ok(removeBtn, "mixed wait keeps Remove button for its cancellable task wake")
  await act(async () => { removeBtn.click() })
  const confirmBtn = doc.querySelector<HTMLButtonElement>('[data-action="remove-wait"]')
  assert.ok(confirmBtn, "Remove confirmation dialog opens")
  await act(async () => { confirmBtn.click() })
  assert.deepEqual(cancelledWaits, [], "StoppableWait Remove All must NEVER call cancelWait on a work_id shared with a sub_agent")
  assert.deepEqual(cancelledWakes, ["wake-task-1"], "StoppableWait Remove All must cancel only the non-sub-agent task wake")
})

test("row 2725: AgentPane renders PinnedWaitRow outside scrolling .agent-terminal (sibling directly below it, above .agent-work-stack)", async t => {
  const { doc, root } = setupDom(t)
  const { session: baseSession } = makeSession()
  const agent: RoomAgent = {
    id: "orch21",
    name: "orch21",
    status: "waiting",
    banners: [],
    waitEvents: [makeTask(1), makeTask(2)],
  } as unknown as RoomAgent
  const roomState: RoomState = {
    id: "r1",
    title: "Test Room",
    phase: "ready",
    error: null,
    connectionLost: false,
    manualRetry: false,
    agents: [agent],
    interactions: [],
    sudoWindows: [],
    operationStatuses: [],
    setup: [],
    roomNotices: [],
    collaborators: [],
    plans: {},
    transcripts: {},
  } as unknown as RoomState
  const session = Object.assign(baseSession, {
    kernelId: "k1" as KernelId,
    roomId: "r1",
    state: store(roomState),
    plans: store({}),
    retrySetup: async () => {},
    dismissSetup: async () => {},
    revokeSudo: async () => {},
  }) as unknown as RoomSession
  const paneNavigator = {
    kernels: store({ byId: {}, order: [] }),
    launch: store({ byKernel: { k1: { catalog: null, defaults: null, projects: null, target: null, worktrees: null, refreshing: false } } }),
    stops: {
      turns: store([]),
    },
    prompts: {
      creationIssues: store({}),
      pending: store([]),
      failures: store([]),
      refusals: store([]),
      settingRefusals: store([]),
      queueChanges: store([]),
      configurationChanges: store(null),
      pendingSettings: store({}),
      afterTurn: store({}),
    },
    providers: store({}),
  } as unknown as Navigator
  const subAgents = {
    tree: {
      root: "orch21",
      totals: { running: 1, waiting: 0, needs_user: 0, idle: 0, done: 0 },
      nodes: [{ agent_id: "sub-1", alias: "helper-1", state: "running", room_id: "r1", parent_agent_id: "orch21" }],
      hidden: false,
    },
    open: () => {},
  } as unknown as Parameters<typeof AgentPane>[0]["subAgents"]

  await act(async () => root.render(
    <AgentPane
      navigator={paneNavigator}
      kernelId={"k1" as KernelId}
      roomId="r1"
      agent={agent}
      transcript={undefined}
      session={session}
      audit={[]}
      active
      focused
      ready
      subAgents={subAgents}
      windowTab={() => ({ id: "tab-1", kind: "room", kernel: "k1" as KernelId, roomId: "r1", title: "Test Room" }) as unknown as ReturnType<Parameters<typeof AgentPane>[0]["windowTab"]>}
    />,
  ))

  const pane = doc.querySelector<HTMLElement>(".agent-pane")
  const terminal = doc.querySelector<HTMLElement>(".agent-terminal")
  const waitRow = doc.querySelector<HTMLElement>("[data-wait-row]")
  const workStack = doc.querySelector<HTMLElement>(".agent-work-stack")
  assert.ok(pane, "AgentPane must render")
  assert.ok(terminal, ".agent-terminal scrolling container must render")
  assert.ok(waitRow, "PinnedWaitRow must render for active task waits")
  assert.ok(workStack, ".agent-work-stack stripes container must render")
  assert.equal(terminal.contains(waitRow), false, "PinnedWaitRow must NOT sit inside the scrolling .agent-terminal container")
  assert.equal(waitRow.parentElement, pane, "PinnedWaitRow must be a direct child of .agent-pane")
  assert.equal(terminal.nextElementSibling, waitRow, "PinnedWaitRow must sit immediately below .agent-terminal")
  assert.equal(waitRow.nextElementSibling, workStack, "PinnedWaitRow must sit directly above .agent-work-stack stripes")
})
