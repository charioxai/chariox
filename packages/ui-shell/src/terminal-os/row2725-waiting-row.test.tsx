// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"
import { JSDOM } from "jsdom"
import { clockTime, compactLocalDateTime, formatWaitClock, readLiveness, liveActivityStep, providerAccountCapacityResetLabel, waitReasonText, type AgentRef, type KernelId, type Navigator, type RoomAgent, type RoomLiveness, type RoomSession, type RoomState, type RoomTranscript as Transcript, type RoomWaitEvent } from "@chariox/terminal-domain"
import { AgentPane } from "./agent-pane.js"
import { TranscriptWaitRow, PaneWaitContext, WaitLine, formatWaitItemTime } from "./pane-activity.js"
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
  const agent: AgentRef = { kernelId: "k1" as KernelId, sessionId: "r1", agentId: "agent-main" }

  await act(async () => root.render(<TranscriptWaitRow navigator={navigator} agent={agent} events={[makeTask(1), makeTask(2)]} liveness={undefined} session={session} />))
  const trigger = doc.querySelector<HTMLButtonElement>("[data-wait-row] button[aria-expanded]")
  assert.ok(trigger, "wait toggle button should render")
  assert.equal(trigger.getAttribute("aria-expanded"), "false", "must start collapsed")

  // Person clicks to expand the list
  await act(async () => { trigger.click() })
  assert.equal(doc.querySelector("[data-wait-row] button[aria-expanded]")?.getAttribute("aria-expanded"), "true")
  assert.ok(doc.querySelector(".ap-wait-events"), "expanded list should render after click")

  // All waits end -> row renders null
  await act(async () => root.render(<TranscriptWaitRow navigator={navigator} agent={agent} events={[]} liveness={undefined} session={session} />))
  assert.equal(doc.querySelector("[data-wait-row]") === null, true, "no row when no waits")

  // A new wait arrives later -> MUST start collapsed, NEVER pop open!
  await act(async () => root.render(<TranscriptWaitRow navigator={navigator} agent={agent} events={[makeTask(3), makeTask(4)]} liveness={undefined} session={session} />))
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
  const orch: AgentRef = { kernelId: "k1" as KernelId, sessionId: "r1", agentId: "agent-main" }
  const other: AgentRef = { kernelId: "k1" as KernelId, sessionId: "r1", agentId: "agent-2" }
  const tasks = [makeTask(1), makeTask(2)]

  // 1) Pane left (active: true -> false -> true) collapses
  await act(async () => root.render(<TranscriptWaitRow navigator={navigator} agent={orch} events={tasks} liveness={undefined} session={session} {...{ active: true, deskActive: true, ready: true } as object} />))
  await act(async () => { doc.querySelector<HTMLButtonElement>("[data-wait-row] button[aria-expanded]")!.click() })
  assert.ok(doc.querySelector(".ap-wait-events"), "opened by person click")
  await act(async () => root.render(<TranscriptWaitRow navigator={navigator} agent={orch} events={tasks} liveness={undefined} session={session} {...{ active: false, deskActive: true, ready: true } as object} />))
  await act(async () => root.render(<TranscriptWaitRow navigator={navigator} agent={orch} events={tasks} liveness={undefined} session={session} {...{ active: true, deskActive: true, ready: true } as object} />))
  assert.equal(doc.querySelector(".ap-wait-events") === null, true, "returning after leaving pane must be collapsed")

  // 2) Switching agent on reused TranscriptWaitRow collapses
  await act(async () => { doc.querySelector<HTMLButtonElement>("[data-wait-row] button[aria-expanded]")!.click() })
  assert.ok(doc.querySelector(".ap-wait-events"))
  await act(async () => root.render(<TranscriptWaitRow navigator={navigator} agent={other} events={tasks} liveness={undefined} session={session} {...{ active: true, deskActive: true, ready: true } as object} />))
  assert.equal(doc.querySelector(".ap-wait-events") === null, true, "changing agent must collapse list")

  // 3) Reconnect (ready: true -> false -> true) collapses
  await act(async () => { doc.querySelector<HTMLButtonElement>("[data-wait-row] button[aria-expanded]")!.click() })
  assert.ok(doc.querySelector(".ap-wait-events"))
  await act(async () => root.render(<TranscriptWaitRow navigator={navigator} agent={other} events={tasks} liveness={undefined} session={session} {...{ active: true, deskActive: true, ready: false } as object} />))
  await act(async () => root.render(<TranscriptWaitRow navigator={navigator} agent={other} events={tasks} liveness={undefined} session={session} {...{ active: true, deskActive: true, ready: true } as object} />))
  assert.equal(doc.querySelector(".ap-wait-events") === null, true, "reconnect must collapse list")

  // 4) New wait arriving while the list is open collapses back to 1 line
  await act(async () => { doc.querySelector<HTMLButtonElement>("[data-wait-row] button[aria-expanded]")!.click() })
  assert.equal(doc.querySelector("[data-wait-row] button[aria-expanded]")?.getAttribute("aria-expanded"), "true")
  await act(async () => root.render(<TranscriptWaitRow navigator={navigator} agent={other} events={[...tasks, makeTask(3)]} liveness={undefined} session={session} {...{ active: true, deskActive: true, ready: true } as object} />))
  assert.equal(doc.querySelector("[data-wait-row] button[aria-expanded]")?.getAttribute("aria-expanded"), "false", "a new wait arriving must collapse the list")

  // 5) Removing one item while open (e.g. clicking individual X) keeps the list open for further actions
  await act(async () => { doc.querySelector<HTMLButtonElement>("[data-wait-row] button[aria-expanded]")!.click() })
  assert.equal(doc.querySelector("[data-wait-row] button[aria-expanded]")?.getAttribute("aria-expanded"), "true")
  await act(async () => root.render(<TranscriptWaitRow navigator={navigator} agent={other} events={tasks} liveness={undefined} session={session} {...{ active: true, deskActive: true, ready: true } as object} />))
  assert.equal(doc.querySelector("[data-wait-row] button[aria-expanded]")?.getAttribute("aria-expanded"), "true", "cancelling one wait item does not forcibly close the open list")
})

test("row 2725 (Wanted 1, 2, 7): excludes waits strictly by kind 'sub_agent', never by label prefix", async t => {
  const { doc, root } = setupDom(t)
  const { session } = makeSession()
  const agent: AgentRef = { kernelId: "k1" as KernelId, sessionId: "r1", agentId: "agent-main" }

  // (a) 60 sub_agent waits and 0 tasks -> NO Waiting row at all
  const sixtySubAgents = Array.from({ length: 60 }, (_, i) => makeSubAgent(i + 1))
  const subOnlyLiveness = {
    stalled: false,
    waitingOn: { kind: "sub_agent", detail: "sub-agent worker-1", sinceMs: now - 5_000 },
    events: sixtySubAgents.map(e => ({ id: e.id, kind: "sub_agent", label: e.label, sinceMs: e.sinceMs! })),
  } as unknown as RoomLiveness
  await act(async () => root.render(<TranscriptWaitRow navigator={navigator} agent={agent} events={sixtySubAgents} liveness={subOnlyLiveness} session={session} />))
  assert.equal(doc.querySelector("[data-wait-row]") === null, true, "60 sub-agents with 0 tasks must render NO Waiting row")

  // (b1) 60 sub_agent waits + 1 task -> 1-line row with only the 1 task (no 'and 60 more', no arrow)
  const oneTask = makeTask(1)
  await act(async () => root.render(<TranscriptWaitRow navigator={navigator} agent={agent} events={[...sixtySubAgents, oneTask]} liveness={subOnlyLiveness} session={session} />))
  const row1 = doc.querySelector("[data-wait-row]")
  assert.ok(row1, "1 task alongside 60 sub-agents must show the Waiting row")
  assert.doesNotMatch(row1.textContent ?? "", /and \d+ more/, "sub-agents must not appear in 'and N more'")
  assert.match(row1.textContent ?? "", /^Waiting for check-1/)
  assert.equal(doc.querySelector("[data-wait-row] button[aria-expanded]") === null, true, "1 task shows no redundant expand toggle")

  // (b2) 60 sub_agent waits + 12 tasks -> collapsed with 'and 11 more', 12 items when expanded
  const twelveTasks = Array.from({ length: 12 }, (_, i) => makeTask(i + 1))
  await act(async () => root.render(<TranscriptWaitRow navigator={navigator} agent={agent} events={[]} liveness={undefined} session={session} />))
  await act(async () => root.render(<TranscriptWaitRow navigator={navigator} agent={agent} events={[...sixtySubAgents, ...twelveTasks]} liveness={subOnlyLiveness} session={session} />))
  assert.equal(doc.querySelector(".ap-wait-events") === null, true, "12 tasks must start collapsed")
  assert.match(doc.querySelector("[data-wait-row]")?.textContent ?? "", /and 11 more/)
  await act(async () => { doc.querySelector<HTMLButtonElement>("[data-wait-row] button[aria-expanded]")!.click() })
  assert.equal(doc.querySelectorAll("[data-wait-event]").length, 12, "expanded list must contain only the 12 tasks")

  // (7) Strictly by KIND, never by label prefix:
  // - kind 'sub_agent' whose label does NOT start with 'sub-agent ' is STILL excluded
  // - kind 'timer' whose label DOES start with 'sub-agent ' is STILL kept
  const unprefixedSub = makeSubAgent(99, "work-1", "worker-99")
  const prefixedTimer: RoomWaitEvent = { ...makeTask(99), label: "sub-agent cleanup timer" }
  await act(async () => root.render(<TranscriptWaitRow navigator={navigator} agent={agent} events={[unprefixedSub, prefixedTimer]} liveness={undefined} session={session} />))
  assert.match(doc.querySelector("[data-wait-row]")?.textContent ?? "", /sub-agent cleanup timer/, "timer with 'sub-agent ' label must stay because its kind is timer")
  assert.doesNotMatch(doc.querySelector("[data-wait-row]")?.textContent ?? "", /worker-99/, "kind 'sub_agent' must be excluded even without 'sub-agent ' prefix")
})

test("row 2725 (Wanted 4): per-wait X in open list stops only that task via cancelWake when sharing taskId with a sub-agent", async t => {
  const { doc, root } = setupDom(t)
  const { session, cancelledWaits, cancelledWakes } = makeSession()
  const agent: AgentRef = { kernelId: "k1" as KernelId, sessionId: "r1", agentId: "agent-main" }

  const sharedEvents = [makeSubAgent(1, "work-shared"), makeTask(1, "work-shared"), makeTask(2, "work-shared")]
  await act(async () => root.render(<TranscriptWaitRow navigator={navigator} agent={agent} events={sharedEvents} liveness={undefined} session={session} />))
  assert.equal(doc.querySelector("[data-wait-row] > .ap-step-row .ap-wait-stop") === null, true, "several waits have no outer X")
  await act(async () => { doc.querySelector<HTMLButtonElement>("[data-wait-row] button[aria-expanded]")!.click() })
  const stopBtns = [...doc.querySelectorAll<HTMLButtonElement>('.ap-wait-events [data-action="cancel-wait-event"]')]
  assert.equal(stopBtns.length, 2, "each task has its own X in the open list")
  await act(async () => { stopBtns[0]!.click() })
  await act(async () => { stopBtns[1]!.click() })
  assert.equal(doc.querySelector(".app-popup") === null, true, "stopping a wait needs no confirmation dialog")
  assert.equal(cancelledWaits.length, 0, "must NEVER call cancelWait on a taskId that also carries a sub_agent wait")
  assert.deepEqual(cancelledWakes, ["wake-task-1", "wake-task-2"], "must cancel only the clicked task wakes")
})

test("row 2725 (Wanted 6): Waiting row uses running tool-call classes, moving shimmer, no stripe background/border, and grows in conversation with no height cap", async t => {
  const { doc, root } = setupDom(t)
  const { session } = makeSession()
  const agent: AgentRef = { kernelId: "k1" as KernelId, sessionId: "r1", agentId: "agent-main" }

  await act(async () => root.render(<TranscriptWaitRow navigator={navigator} agent={agent} events={[makeTask(1), makeTask(2)]} liveness={undefined} session={session} />))
  const section = doc.querySelector<HTMLElement>("[data-wait-row]")
  assert.ok(section, "wait section should render")
  assert.ok(section.classList.contains("ap-step"), "must use ap-step class")
  assert.ok(section.classList.contains("live"), "active Waiting row must have live class for running tool-call shimmer")
  const directStepRow = section.querySelector(":scope > .ap-step-row")
  assert.ok(directStepRow, ".ap-step-row must be a direct child of .ap-step.live so tool-call shimmer, reduced-motion, and battery-saving rules apply directly")
  assert.ok(directStepRow.querySelector(".ap-what"), ".ap-what must sit inside direct .ap-step-row")
  assert.ok(directStepRow.querySelector(".icon-chevron"), "chevron must sit inside direct .ap-step-row")

  assert.doesNotMatch(paneStyles, /\.ap-step\.ap-wait\.live\s*>\s*\.ap-step-row\s+\.ap-what\s*\{\s*animation:\s*none/, "shimmer-disabling rule on line 144 must be deleted")
  assert.doesNotMatch(paneStyles, /\.ap-wait-pinned\b/, "retired .ap-wait-pinned class must not remain in paneStyles")
  assert.doesNotMatch(paneStyles, /\.ap-wait-row\s*\{[^}]*background:\s*var\(--panel\)/, "Waiting row must not use stripe background var(--panel)")
  assert.doesNotMatch(paneStyles, /\.ap-wait-row\s*\{[^}]*background:\s*var\(--ap-surface\)/, "Waiting row must not double-blend var(--ap-surface) over Opal glass")
  assert.match(paneStyles, /\.ap-wait-row\s*\{[^}]*background:\s*transparent/, "Waiting row must use transparent background like a running tool call")
  assert.match(paneStyles, /\.ap-wait-row\s*\{[^}]*border:\s*0/, "Waiting row must draw no border or line of its own")
  assert.doesNotMatch(paneStyles, /\.ap-wait-row\s*\{[^}]*position:\s*sticky/, "Waiting row sits inside .agent-terminal flow and must not float with position: sticky")
  assert.doesNotMatch(paneStyles, /\.ap-wait-row\s*\{[^}]*max-height:/, "Waiting row grows naturally in the conversation with no height limit")
  assert.match(paneStyles, /\.ap-step\.live\s*>\s*\.ap-step-row\s+\.ap-what\.ap-wait-summary,\s*\.ap-wait-summary\s*\{\s*display:\s*inline-flex;/, "live Waiting summary must keep inline-flex so 'and N more' never clips on narrow phone panes")
  assert.match(paneStyles, /@container\s*\(max-width:\s*440px\)/, "narrow-pane wait container query must use a valid CSS length (no var() inside @container)")
  assert.doesNotMatch(paneStyles, /\.ap-wait-row\s*>\s*\.ap-steps\s*\{[^}]*overflow-y:\s*auto/, "expanded wait list must grow in the conversation with no inner scroll area")
  assert.match(paneStyles, /\.ap-wait-row\s*>\s*\.ap-steps\s*\{[^}]*overflow:\s*hidden/, "expanded wait list must match opened tool-call block flow")

  const twelveTasks = Array.from({ length: 12 }, (_, i) => ({
    ...makeTask(i + 1),
    label: i === 0 ? "timer check CI build" : `timer task ${i + 1}`,
    sinceMs: Date.now() - 30_000,
    dueAtMs: undefined,
  }))
  await act(async () => root.render(<TranscriptWaitRow navigator={navigator} agent={agent} events={twelveTasks} liveness={undefined} session={session} />))
  const text = doc.querySelector("[data-wait-row]")?.textContent ?? ""
  assert.match(text, /^Waiting for check CI build \(\d+ s\) and 11 more$/, "collapsed summary must use 'Waiting for <name> (<age>) and N more' without 'timer' or repeated 'waiting'")
  assert.doesNotMatch(text, /Waiting on|\btimer\b|\(waiting /, "must not use 'Waiting on', 'timer' prefix, or double 'waiting'")
})

test("row 2725 (version skew): new page + old v0.1.3 'source' stays collapsed; old parser ignores unknown 'sub_agent' without throwing or empty lines", async t => {
  const { doc, root } = setupDom(t)
  const { session } = makeSession()
  const agent: AgentRef = { kernelId: "k1" as KernelId, sessionId: "r1", agentId: "agent-main" }

  // (a) Old v0.1.3 kernel sends sub-agents as kind: "source" -> new page still keeps it collapsed
  const oldKernelEvents: RoomWaitEvent[] = Array.from({ length: 12 }, (_, i) => ({
    id: `old-sub-${i}`,
    label: `sub-agent worker-${i}`,
    kind: "source",
    sinceMs: now - (i + 1) * 1000,
    taskId: "work-old",
    waitStartedAtMs: now - 10_000,
  }))
  await act(async () => root.render(<TranscriptWaitRow navigator={navigator} agent={agent} events={oldKernelEvents} liveness={undefined} session={session} />))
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
  const agent: AgentRef = { kernelId: "k1" as KernelId, sessionId: "r1", agentId: "agent-main" }

  await act(async () => root.render(<TranscriptWaitRow navigator={navigator} agent={agent} events={[makeTask(1)]} liveness={undefined} session={session} />))
  const row = doc.querySelector("[data-wait-row]")
  assert.ok(row, "single-task wait row should render")
  assert.equal(row.querySelector("button[aria-expanded]") === null, true, "single task must not render an expand toggle")
  assert.equal(row.querySelector(".icon-chevron") === null, true, "single task must not render a chevron arrow")
  assert.equal(row.querySelector('[data-action="cancel-wait-event"]') !== null, true, "single task keeps its outer X")
  assert.match(row.textContent ?? "", /^Waiting for check-1/)

  await act(async () => root.render(<TranscriptWaitRow navigator={navigator} agent={agent} events={[makeTask(1), makeTask(2)]} liveness={undefined} session={session} />))
  assert.equal(doc.querySelector("[data-wait-row] button[aria-expanded]")?.getAttribute("aria-expanded"), "false", "2+ tasks keep collapsed expand toggle")
  assert.equal(doc.querySelector("[data-wait-row] .icon-chevron") !== null, true, "2+ tasks show chevron arrow")
  assert.equal(doc.querySelector("[data-wait-row] > .ap-step-row .ap-wait-stop") === null, true, "2+ tasks show no outer X")
})

test("row 2725 (ONE wording everywhere): 'Waiting for <name>', open list shows only clean name + time, watches/jobs/unnamed never leak internal IDs", async t => {
  const { doc, root } = setupDom(t)
  const { session } = makeSession()
  const agent: AgentRef = { kernelId: "k1" as KernelId, sessionId: "r1", agentId: "agent-main" }
  const t0 = Date.now()
  const mixedTasks: RoomWaitEvent[] = [
    { id: "w1", label: "timer check CI build", kind: "timer", sinceMs: t0 - 30_000, taskId: "t1", waitStartedAtMs: t0 - 30_000, cancelWakeId: "wk1" },
    { id: "w2", label: "watcher ci-status", kind: "source", sinceMs: t0 - 25_000, taskId: "t1", waitStartedAtMs: t0 - 30_000, cancelWakeId: "wk2" },
    { id: "w3", label: "job release-build", kind: "source", sinceMs: t0 - 20_000, taskId: "t1", waitStartedAtMs: t0 - 30_000, cancelWakeId: "wk3" },
    { id: "w4", label: "reg-8f3c91a0b2c4", kind: "source", sinceMs: t0 - 15_000, taskId: "t1", waitStartedAtMs: t0 - 30_000, cancelWakeId: "wk4" },
    { id: "w5", label: "task spawn-prompt-agent-9f8e7d6c", kind: "source", sinceMs: t0 - 10_000, taskId: "t1", waitStartedAtMs: t0 - 30_000, cancelWakeId: "wk5" },
    { id: "w6", label: "timer", kind: "timer", sinceMs: t0 - 5_000, taskId: "t1", waitStartedAtMs: t0 - 30_000, cancelWakeId: "wk6" },
  ]
  await act(async () => root.render(<TranscriptWaitRow navigator={navigator} agent={agent} events={mixedTasks} liveness={undefined} session={session} />))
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
            agent_id: "agent-main",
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
            agent_id: "agent-main",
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
      agentId="agent-main"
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

test("row 2725 audit (Leak 5 & 6 — TranscriptWaitRow fallback IDs, canExpand drop, visibilitychange, and phone mini/touch CSS)", async t => {
  const { doc, root } = setupDom(t)
  const { session } = makeSession()
  const agent: AgentRef = { kernelId: "k1" as KernelId, sessionId: "r1", agentId: "agent-main" }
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
  await act(async () => root.render(<TranscriptWaitRow navigator={navigator} agent={agent} events={[]} liveness={firstFallback} session={session} />))
  await act(async () => { doc.querySelector<HTMLButtonElement>("[data-wait-row] button[aria-expanded]")!.click() })
  assert.equal(doc.querySelector("[data-wait-row] button[aria-expanded]")?.getAttribute("aria-expanded"), "true")

  await act(async () => root.render(<TranscriptWaitRow navigator={navigator} agent={agent} events={[]} liveness={secondFallback} session={session} />))
  assert.equal(
    doc.querySelector("[data-wait-row] button[aria-expanded]")?.getAttribute("aria-expanded"),
    "false",
    "brand-new fallback liveness waits of the same length must collapse an opened list",
  )

  // 2) Dropping from 2 tasks to 1 task (canExpand: true -> false) and back to 2 tasks must stay collapsed
  const task1 = makeTask(1)
  const task2 = makeTask(2)
  await act(async () => root.render(<TranscriptWaitRow navigator={navigator} agent={agent} events={[task1, task2]} liveness={undefined} session={session} />))
  await act(async () => { doc.querySelector<HTMLButtonElement>("[data-wait-row] button[aria-expanded]")!.click() })
  assert.equal(doc.querySelector("[data-wait-row] button[aria-expanded]")?.getAttribute("aria-expanded"), "true")
  await act(async () => root.render(<TranscriptWaitRow navigator={navigator} agent={agent} events={[task1]} liveness={undefined} session={session} />))
  await act(async () => root.render(<TranscriptWaitRow navigator={navigator} agent={agent} events={[task1, task2]} liveness={undefined} session={session} />))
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

  // 4) Phone mini assistant pane hides .ap-wait-row (not only retired .ap-wait-reason), and narrow phone enforces overflow + touch target
  assert.match(phoneAssistantStyles, /\[data-pane-size="mini"\][^\n]*\.ap-wait-row/, "phone mini assistant CSS must hide .ap-wait-row")
  assert.match(paneStyles, /\.ap-wait-row\s*>\s*\.ap-step-row[^\n]*overflow:\s*hidden/, "narrow-phone wait row must guard horizontal overflow")
})

test("row 2725 (StoppableWait & PaneWaitContext): mixed work_id Remove All cancels only task wakes, never shared sub_agent work_id", async t => {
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
          agent_id: "agent-main",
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
      <RoomTranscript agentId="agent-main" transcript={waitTurnTranscript} session={session} suppressLiveWait={false} />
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
      <RoomTranscript agentId="agent-main" transcript={waitTurnTranscript} session={session} suppressLiveWait={false} />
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

function waitingPane() {
  const { session: baseSession, cancelledWaits, cancelledWakes } = makeSession()
  const agent: RoomAgent = {
    id: "agent-main",
    name: "agent-main",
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
  return { session, agent, paneNavigator, cancelledWaits, cancelledWakes }
}

test("row 2725: AgentPane renders TranscriptWaitRow inside scrolling .agent-terminal before .ap-reserve while .agent-work-stack stripes stay below", async t => {
  const { doc, root } = setupDom(t)
  const { session, agent, paneNavigator } = waitingPane()
  const subAgents = {
    tree: {
      root: "agent-main",
      totals: { running: 1, waiting: 0, needs_user: 0, idle: 0, done: 0 },
      nodes: [{ agent_id: "sub-1", alias: "helper-1", state: "running", room_id: "r1", parent_agent_id: "agent-main" }],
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
  const reserve = terminal?.querySelector<HTMLElement>(".ap-reserve")
  const workStack = doc.querySelector<HTMLElement>(".agent-work-stack")
  assert.ok(pane, "AgentPane must render")
  assert.ok(terminal, ".agent-terminal scrolling container must render")
  assert.ok(waitRow, "TranscriptWaitRow must render for active task waits")
  assert.ok(reserve, ".ap-reserve must render inside .agent-terminal")
  assert.ok(workStack, ".agent-work-stack stripes container must render")
  assert.equal(terminal.contains(waitRow), true, "TranscriptWaitRow must sit INSIDE the scrolling .agent-terminal container")
  assert.ok(waitRow.parentElement === terminal, "TranscriptWaitRow must be a direct child of .agent-terminal")
  assert.ok(waitRow.nextElementSibling === reserve, "TranscriptWaitRow must sit as the last conversation line right before .ap-reserve")
  assert.ok(terminal.nextElementSibling === workStack, ".agent-work-stack stripes must stay directly below .agent-terminal")
})

test("row 2725 per-wait X leaves cards and goal waits without an X and stops only the timer directly", async t => {
  const { doc, root } = setupDom(t)
  const { session, cancelledWaits, cancelledWakes } = makeSession()
  const agent: AgentRef = { kernelId: "k1" as KernelId, sessionId: "r1", agentId: "a1" }
  const card: RoomWaitEvent = {
    id: "card", kind: "card", label: "your answer", taskId: "person", waitStartedAtMs: now - 10_000,
  }
  const goal = makeTask(2, "goal")
  const render = async (events: RoomWaitEvent[]) => {
    await act(async () => root.render(<TranscriptWaitRow navigator={navigator} agent={agent} events={events} goalTaskIds={["goal"]} liveness={undefined} session={session} />))
    assert.ok(doc.querySelector("[data-wait-row]"))
  }
  for (const events of [[goal], [card], [goal, card]]) {
    await render(events)
    assert.equal(doc.querySelector("[data-wait-row] .ap-wait-stop") === null, true, "card and goal waits have no X")
  }
  const timer = makeTask(1, "timer")
  await render([card, goal, timer])
  assert.equal(doc.querySelector("[data-wait-row] > .ap-step-row .ap-wait-stop") === null, true, "several waits have no outer X")
  await act(async () => { doc.querySelector<HTMLButtonElement>("[data-wait-row] button[aria-expanded]")!.click() })
  for (const event of [card, goal, timer]) assert.ok(doc.querySelector(`[data-wait-event="${event.id}"]`))
  assert.equal(doc.querySelector(`[data-wait-event="${card.id}"] .ap-wait-stop`) === null, true, "card has no X")
  assert.equal(doc.querySelector(`[data-wait-event="${goal.id}"] .ap-wait-stop`) === null, true, "goal wait has no X")
  const timerStop = doc.querySelector<HTMLButtonElement>(`[data-wait-event="${timer.id}"] [data-action="cancel-wait-event"]`)
  assert.ok(timerStop, "timer has its own X")
  await act(async () => { timerStop.click() })
  assert.deepEqual(cancelledWakes, ["wake-task-1"])
  assert.deepEqual(cancelledWaits, [])

  const sharedTimer = makeTask(3, card.taskId)
  await render([card, sharedTimer])
  await act(async () => { doc.querySelector<HTMLButtonElement>("[data-wait-row] button[aria-expanded]")!.click() })
  await act(async () => { doc.querySelector<HTMLButtonElement>(`[data-wait-event="${sharedTimer.id}"] [data-action="cancel-wait-event"]`)!.click() })
  assert.equal(cancelledWaits.length, 0, "never stop the whole wait shared with the card")
  assert.deepEqual(cancelledWakes, ["wake-task-1", "wake-task-3"])
})

test("row 2725 single timer X stops only the timer via cancelWake and leaves an open question untouched", async t => {
  const { doc, root } = setupDom(t)
  const { session, cancelledWaits, cancelledWakes } = makeSession()
  const agent: AgentRef = { kernelId: "k1" as KernelId, sessionId: "r1", agentId: "a1" }
  const timer = { ...makeTask(1), sharesWaitWithCard: true }
  await act(async () => root.render(<TranscriptWaitRow navigator={navigator} agent={agent} events={[timer]} liveness={undefined} session={session} />))
  await act(async () => { doc.querySelector<HTMLButtonElement>('[data-action="cancel-wait-event"]')!.click() })
  assert.deepEqual(cancelledWaits, [])
  assert.deepEqual(cancelledWakes, ["wake-task-1"])
})

test("row 2725 after stopping the timer the person can still answer the question once", async t => {
  const { doc, root } = setupDom(t)
  const { session, agent, paneNavigator, cancelledWaits, cancelledWakes } = waitingPane()
  const answers: unknown[] = []
  Object.assign(session, { respondToInteraction: async (id: string, answer: unknown) => { answers.push([id, answer]) } })
  const timer = { ...makeTask(1), sharesWaitWithCard: true }
  const render = async () => act(async () => root.render(
    <AgentPane navigator={paneNavigator} kernelId={"k1" as KernelId} roomId="r1"
      agent={{ ...agent, waitEvents: cancelledWakes.includes(timer.id) ? [] : [timer] }}
      decisions={[{ id: "card", cardType: "Question", title: "Question", message: "Proceed?", requestedAtMs: now, freshPasskey: false,
        choices: [{ id: "proceed", label: "Proceed", style: "primary", requiresPasskey: false }] }]}
      transcript={undefined} session={session} active focused ready
      windowTab={() => ({ id: "tab-1", kind: "room", kernel: "k1" as KernelId, roomId: "r1", title: "Test Room" }) as unknown as ReturnType<Parameters<typeof AgentPane>[0]["windowTab"]>}
    />,
  ))
  await render()
  const choices = () => doc.querySelectorAll<HTMLButtonElement>('[data-choice-id="proceed"]')
  assert.equal(choices().length, 1)
  await act(async () => { doc.querySelector<HTMLButtonElement>('[data-action="cancel-wait-event"]')!.click() })
  await render()
  assert.deepEqual(cancelledWakes, [timer.id])
  assert.deepEqual(cancelledWaits, [])
  assert.deepEqual(answers, [])
  assert.ok(!doc.querySelector("[data-wait-row]"))
  assert.equal(choices().length, 1)
  await act(async () => { choices()[0]!.click() })
  assert.deepEqual(answers, [["card", { choiceId: "proceed" }]])
})

test("row 2725: single Waiting line (no duplicate TurnClock pill when Waiting row is shown) across the owner's exact case, 1 wait, 3 waits, no wait, and undated wait", async t => {
  const { doc, root } = setupDom(t)
  const { session, agent, paneNavigator } = waitingPane()
  const dueAtMs = Date.UTC(2026, 11, 28, 17, 30)
  const openTranscript = {
    turns: [{
      id: "turn-live",
      turn_id: "turn-live",
      prompt_id: "p-live",
      lifecycle: "open",
      started_at_ms: now - 35_000,
      completed_at_ms: null,
      user_prompt: { entry: { text: "Check staging" } },
      entries: [],
      rows: [],
      outcome: null,
    }],
    pages: {},
    blobs: {},
    blobErrors: {},
    loading: {},
    hasMore: false,
    loadingMore: false,
  } as unknown as Parameters<typeof AgentPane>[0]["transcript"]

  const renderPane = async (events: RoomWaitEvent[], liveness: RoomLiveness | undefined, status: RoomAgent["status"] = "working") => {
    const nextAgent: RoomAgent = { ...agent, status, waitEvents: events, liveness }
    await act(async () => root.render(
      <AgentPane
        navigator={paneNavigator}
        kernelId={"k1" as KernelId}
        roomId="r1"
        agent={nextAgent}
        transcript={openTranscript}
        session={session}
        active
        focused
        ready
        windowTab={() => ({ id: "tab-1", kind: "room", kernel: "k1" as KernelId, roomId: "r1", title: "Test Room" }) as unknown as ReturnType<Parameters<typeof AgentPane>[0]["windowTab"]>}
      />,
    ))
  }

  // (1) the owner's exact case: open turn + timer with his label + 1 more wait -> ONLY the Waiting row, NEVER a second .ap-clock pill.
  const exampleTimer: RoomWaitEvent = {
    id: "wake-example-1",
    kind: "timer",
    label: "timer 17:10Z: finish FIRST_RELEASE_NOTES.md (due 17:30Z)",
    sinceMs: now - 35_000,
    dueAtMs,
    taskId: "work-m",
    waitStartedAtMs: now - 35_000,
    cancelWakeId: "wake-example-1",
  }
  const secondWait: RoomWaitEvent = {
    id: "wake-example-2",
    kind: "timer",
    label: "timer check release notes",
    sinceMs: now - 20_000,
    dueAtMs: dueAtMs + 600_000,
    taskId: "work-m",
    waitStartedAtMs: now - 20_000,
    cancelWakeId: "wake-example-2",
  }
  const exampleLiveness: RoomLiveness = {
    stalled: false,
    waitingOn: { kind: "timer", detail: "17:10Z: finish FIRST_RELEASE_NOTES.md (due 17:30Z)", sinceMs: now - 35_000, dueAtMs },
    events: [
      { id: exampleTimer.id, kind: "timer", label: exampleTimer.label, sinceMs: exampleTimer.sinceMs!, dueAtMs },
      { id: secondWait.id, kind: "timer", label: secondWait.label, sinceMs: secondWait.sinceMs!, dueAtMs: secondWait.dueAtMs },
    ],
  }
  await renderPane([exampleTimer, secondWait], exampleLiveness)
  assert.ok(doc.querySelector("[data-wait-row]"), "Waiting row must render")
  assert.equal(doc.querySelector(".ap-clock") === null, true, `TurnClock pill must NOT double above the Waiting row (saw: ${doc.querySelector(".ap-clock")?.textContent ?? ""})`)
  assert.match(doc.querySelector("[data-wait-row]")?.textContent ?? "", /Waiting for .* and 1 more/)

  // (2) 1 wait -> single line without expand arrow, no pill.
  await renderPane([exampleTimer], { stalled: false, waitingOn: exampleLiveness.waitingOn, events: [exampleLiveness.events[0]!] })
  assert.ok(doc.querySelector("[data-wait-row]"))
  assert.equal(doc.querySelector("[data-wait-row] button[aria-expanded]") === null, true)
  assert.equal(doc.querySelector(".ap-clock") === null, true, "no duplicate pill with 1 wait")

  // (3) 3 waits -> collapsed with "and 2 more", no pill; expands to 3 items on click.
  const thirdWait = makeTask(3, "work-m")
  await renderPane([exampleTimer, secondWait, thirdWait], {
    stalled: false,
    waitingOn: exampleLiveness.waitingOn,
    events: [...exampleLiveness.events, { id: thirdWait.id, kind: "timer", label: thirdWait.label, sinceMs: thirdWait.sinceMs!, dueAtMs: thirdWait.dueAtMs }],
  })
  assert.ok(doc.querySelector("[data-wait-row]"))
  assert.equal(doc.querySelector(".ap-clock") === null, true, "no duplicate pill with 3 waits")
  assert.match(doc.querySelector("[data-wait-row]")?.textContent ?? "", /and 2 more/)
  assert.equal(doc.querySelector(".ap-wait-events") === null, true, "3 waits must start collapsed")
  await act(async () => { doc.querySelector<HTMLButtonElement>("[data-wait-row] button[aria-expanded]")!.click() })
  assert.equal(doc.querySelectorAll("[data-wait-event]").length, 3)

  // (4) Wait without a due time -> shows Waiting row with elapsed age (no "due", no "Z"/"UTC"), no pill.
  const undated: RoomWaitEvent = {
    id: "wake-undated",
    kind: "background_command",
    label: "command pnpm build",
    sinceMs: now - 125_000,
    taskId: "work-u",
    waitStartedAtMs: now - 125_000,
    cancelWakeId: "wake-undated",
  }
  await renderPane([undated], {
    stalled: false,
    waitingOn: { kind: "background_command", detail: "pnpm build", sinceMs: now - 125_000 },
    events: [{ id: undated.id, kind: "background_command", label: undated.label, sinceMs: now - 125_000 }],
  })
  const undatedText = doc.querySelector("[data-wait-row]")?.textContent ?? ""
  assert.match(undatedText, /Waiting for pnpm build, in background/)
  assert.doesNotMatch(undatedText, /\bdue\b|UTC|\d{2}:\d{2}Z/)
  assert.equal(doc.querySelector(".ap-clock") === null, true, "no duplicate pill for undated wait")

  // (5) No Waiting row (0 task waits, only a sub-agent wait) -> pill renders as today!
  const subOnly = makeSubAgent(1, "work-sub")
  await renderPane([subOnly], { stalled: false, events: [{ id: subOnly.id, kind: "sub_agent", label: subOnly.label, sinceMs: subOnly.sinceMs! }] })
  assert.equal(doc.querySelector("[data-wait-row]") === null, true, "no Waiting row for sub-agent-only waits")
  assert.ok(doc.querySelector(".ap-clock"), "TurnClock pill must stay visible when no Waiting row is shown")
})

test("row 2725: screen timezone formatting uses 24h local time without Z or UTC across zones", () => {
  // 2026-12-28T17:30:00Z
  const instantMs = Date.UTC(2026, 11, 28, 17, 30)
  const nowMs = Date.UTC(2026, 11, 28, 17, 0)

  // Screen in different time zones than a UTC machine:
  assert.equal(clockTime(instantMs, "America/New_York"), "12:30")
  assert.equal(clockTime(instantMs, "Europe/Berlin"), "18:30")
  assert.equal(clockTime(instantMs, "Asia/Tokyo"), "02:30")
  assert.equal(formatWaitClock(instantMs, nowMs, "America/New_York"), "12:30")
  assert.equal(formatWaitClock(instantMs, nowMs, "Europe/Berlin"), "18:30")
  assert.equal(compactLocalDateTime(instantMs, "America/New_York"), "2026-12-28 12:30")
  assert.equal(compactLocalDateTime(instantMs, "Europe/Berlin"), "2026-12-28 18:30")

  const timer: RoomWaitEvent = {
    id: "wake-tz",
    kind: "timer",
    label: "timer check release build",
    sinceMs: nowMs,
    dueAtMs: instantMs,
    taskId: "work-tz",
    waitStartedAtMs: nowMs,
  }
  assert.equal(formatWaitItemTime(timer, nowMs, "America/New_York"), "due 12:30")
  assert.equal(formatWaitItemTime(timer, nowMs, "Europe/Berlin"), "due 18:30")
  const nyReason = waitReasonText({
    stalled: false,
    events: [{ id: "wake-tz", kind: "timer", label: "timer check release build", sinceMs: nowMs, dueAtMs: instantMs }],
  }, nowMs, { timeZone: "America/New_York" })
  assert.equal(nyReason, "Waiting on: timer 'check release build' (due 12:30)")
  assert.doesNotMatch(nyReason ?? "", /UTC|\d{2}:\d{2}Z/)

  // Invalid timezone falls back to the screen's local timezone, never hardcoding UTC.
  assert.equal(clockTime(instantMs, "Invalid/Zone_Name"), clockTime(instantMs))

  // Account capacity reset label uses 24h local time without "UTC".
  const exhaustedProfile = {
    provider: "codex",
    profile_id: "p1",
    auth_state: "authenticated",
    usage: {
      availability: "available",
      meters: [
        {
          meter_id: "weekly",
          kind: "rolling_limit",
          scope: "plan",
          state: "exhausted",
          resets_at_ms: instantMs,
          observed_at_ms: nowMs,
        },
        {
          meter_id: "credits",
          kind: "credit_balance",
          scope: "account",
          state: "exhausted",
          resets_at_ms: instantMs,
          observed_at_ms: nowMs,
        },
      ],
    },
  } as unknown as Parameters<typeof providerAccountCapacityResetLabel>[0]
  assert.equal(providerAccountCapacityResetLabel(exhaustedProfile, nowMs, undefined, "Europe/Berlin"), "resets 2026-12-28 18:30")
  assert.equal(providerAccountCapacityResetLabel(exhaustedProfile, nowMs, undefined, "America/New_York"), "resets 2026-12-28 12:30")
})

test("row 2725: Waiting row lives inside .agent-terminal as the last line before reserve/tail, scrolls out of view when scrolled up, and keeps follow-at-end", async t => {
  const { doc, root } = setupDom(t)
  const { session, agent, paneNavigator } = waitingPane()
  Object.assign(session, { kernelId: "k1", roomId: "r1", loadBlob: async () => {}, readImage: async () => "", readVisual: async () => "" })
  const baseMs = Date.UTC(2026, 11, 28, 17, 0, 0)
  const makeTranscript = (messages: string[]): Transcript => ({
    revision: `rev-${messages.length}`,
    cursor: null,
    paging: false,
    error: null,
    blobs: {},
    blobErrors: {},
    loadingBlobs: [],
    turns: [{
      turn_id: "turn-1",
      lifecycle: "open",
      started_at_ms: baseMs,
      completed_at_ms: null,
      user_prompt: {
        entry_index: 1,
        entry: { kind: "user_prompt", text: "Check the release", timestamp_ms: baseMs },
      } as unknown as Transcript["turns"][number]["user_prompt"],
      entries: messages.map((text, index) => ({
        entry_index: index + 2,
        entry: { agent_id: "agent-main", kind: "agent_message", text, timestamp_ms: baseMs + (index + 1) * 1000 },
      })),
    }],
  })
  const waits: RoomWaitEvent[] = [
    { id: "w1", kind: "timer", label: "the release check", sinceMs: baseMs, dueAtMs: baseMs + 30 * 60_000, taskId: "t1", waitStartedAtMs: baseMs, cancelWakeId: "wake-1" },
    { id: "w2", kind: "timer", label: "staging deploy", sinceMs: baseMs, dueAtMs: baseMs + 45 * 60_000, taskId: "t2", waitStartedAtMs: baseMs, cancelWakeId: "wake-2" },
    { id: "w3", kind: "timer", label: "nightly verification", sinceMs: baseMs, dueAtMs: baseMs + 60 * 60_000, taskId: "t3", waitStartedAtMs: baseMs, cancelWakeId: "wake-3" },
  ]
  const renderPane = async (events: RoomWaitEvent[], messages: string[]) => {
    const currentAgent = { ...agent, waitEvents: events }
    await act(async () => root.render(
      <AgentPane
        navigator={paneNavigator}
        kernelId={"k1" as KernelId}
        roomId="r1"
        agent={currentAgent}
        transcript={makeTranscript(messages)}
        session={session}
        active
        focused
        ready
        windowTab={() => ({ id: "tab-1", kind: "room", kernel: "k1" as KernelId, roomId: "r1", title: "Test Room" }) as unknown as ReturnType<Parameters<typeof AgentPane>[0]["windowTab"]>}
      />,
    ))
  }

  await renderPane(waits, ["First output line."])

  const terminal = doc.querySelector<HTMLElement>(".agent-terminal")!
  const waitRow = doc.querySelector<HTMLElement>("[data-wait-row]")!
  const reserve = terminal.querySelector<HTMLElement>(".ap-reserve")!
  const tail = terminal.querySelector<HTMLElement>(".terminal-os-output-tail")!

  assert.ok(terminal.contains(waitRow), "Waiting row must sit INSIDE the scrolling .agent-terminal conversation")
  assert.equal(waitRow.classList.contains("ap-wait-pinned"), false, "Waiting row must not carry the retired ap-wait-pinned class")
  assert.ok(waitRow.nextElementSibling === reserve, "Waiting row must sit directly before .ap-reserve")
  assert.ok(reserve.nextElementSibling === tail, ".ap-reserve must remain directly before .terminal-os-output-tail")
  const turns = [...terminal.querySelectorAll(".ap-turn")]
  const lastTurn = turns.at(-1)!
  assert.ok(
    Boolean(lastTurn.compareDocumentPosition(waitRow) & doc.defaultView!.Node.DOCUMENT_POSITION_FOLLOWING),
    "Waiting row must follow the last turn output",
  )

  // New agent output arrives above the Waiting row; Waiting row stays last before .ap-reserve.
  await renderPane(waits, ["First output line.", "Second output line."])
  const waitRowAfterOutput = doc.querySelector<HTMLElement>("[data-wait-row]")!
  assert.ok(waitRowAfterOutput.nextElementSibling === reserve, "Waiting row stays last after new agent output")

  // Simulate layout geometry for follow-at-end vs scrolled-up checks.
  let scrollHeight = 1400
  let scrollTop = 1000
  const clientHeight = 400
  Object.defineProperties(terminal, {
    clientHeight: { configurable: true, get: () => clientHeight },
    clientWidth: { configurable: true, get: () => 800 },
    scrollHeight: { configurable: true, get: () => scrollHeight },
    scrollTop: { configurable: true, get: () => scrollTop, set: (v: number) => { scrollTop = Math.max(0, Math.min(v, scrollHeight)) } },
  })
  terminal.getBoundingClientRect = () => ({ top: 0, bottom: clientHeight, left: 0, right: 800, width: 800, height: clientHeight, x: 0, y: 0, toJSON() {} })
  // Put the first turn prompt at top of document (y = -scrollTop) and waitRow at bottom (y = scrollHeight - 32 - scrollTop).
  const firstPrompt = terminal.querySelector<HTMLElement>("[data-turn-prompt]")
  if (firstPrompt) firstPrompt.getBoundingClientRect = () => ({ top: 40 - scrollTop, bottom: 72 - scrollTop, left: 0, right: 760, width: 760, height: 32, x: 0, y: 40 - scrollTop, toJSON() {} })
  waitRowAfterOutput.getBoundingClientRect = () => ({ top: scrollHeight - 32 - scrollTop, bottom: scrollHeight - scrollTop, left: 0, right: 760, width: 760, height: 32, x: 0, y: scrollHeight - 32 - scrollTop, toJSON() {} })

  // 1) Reader at the end opens the 3-wait list -> grows in conversation -> stays at the end.
  scrollHeight = 1560
  const toggleBtn = waitRowAfterOutput.querySelector<HTMLButtonElement>("button[aria-expanded]")!
  await act(async () => {
    toggleBtn.click()
    await new Promise(resolve => setTimeout(resolve, 40))
  })
  assert.equal(toggleBtn.getAttribute("aria-expanded"), "true")
  assert.ok(scrollHeight - scrollTop - clientHeight <= 24, `reader at the end must stay at the end when wait row opens (scrollTop=${scrollTop}, scrollHeight=${scrollHeight})`)

  // 2) Reader scrolls UP -> waitRow is below the viewport (not in view), and changing/closing waits moves scrollTop by 0 px.
  scrollTop = 120
  await act(async () => {
    terminal.dispatchEvent(new doc.defaultView!.WheelEvent("wheel", { deltaY: -120, bubbles: true }))
    terminal.dispatchEvent(new doc.defaultView!.Event("scroll"))
    await new Promise(resolve => setTimeout(resolve, 40))
  })
  const waitRectScrolledUp = waitRowAfterOutput.getBoundingClientRect()
  assert.ok(waitRectScrolledUp.top >= terminal.getBoundingClientRect().bottom, "when scrolled up, Waiting row sits below the viewport (not in view)")

  const savedScrollTop = scrollTop
  scrollHeight = 1480
  await renderPane(waits.slice(0, 2), ["First output line.", "Second output line."])
  await act(async () => { await new Promise(resolve => setTimeout(resolve, 40)) })
  assert.equal(scrollTop, savedScrollTop, "updating waits while scrolled up must not move scrollTop by even 1 pixel")

  // 3) Stopping the last wait removes the row cleanly with no gap.
  await renderPane([], ["First output line.", "Second output line."])
  assert.equal(doc.querySelector("[data-wait-row]") === null, true, "stopping the last wait removes the Waiting row")
})

test("row 2725: per-wait X with no dialog — several waits hide row X, one wait stops directly, unstoppables show no X", async t => {
  const { doc, root } = setupDom(t)
  const { session, cancelledWaits, cancelledWakes } = makeSession()
  const agent: AgentRef = { kernelId: "k1" as KernelId, sessionId: "r1", agentId: "agent-main" }
  const t1 = makeTask(1, "task-1")
  const t2 = makeTask(2, "task-2")
  const t3 = makeTask(3, "task-3")

  // 1) Several waits (3 waits): NO X at the outer row; open list has one X per stoppable wait and stops immediately (no confirm dialog)
  await act(async () => root.render(<TranscriptWaitRow navigator={navigator} agent={agent} events={[t1, t2, t3]} liveness={undefined} session={session} />))
  assert.equal(doc.querySelector("[data-wait-row] > .ap-step-row .ap-wait-stop") === null, true, "several waits must NOT render an X on the outer row")
  assert.equal(doc.querySelector('[data-action="cancel-waits"]') === null, true, "'Stop all waits' button must not exist")
  await act(async () => { doc.querySelector<HTMLButtonElement>("[data-wait-row] button[aria-expanded]")!.click() })
  const itemStops = [...doc.querySelectorAll<HTMLButtonElement>('.ap-wait-events [data-action="cancel-wait-event"]')]
  assert.equal(itemStops.length, 3, "each stoppable wait in the open list has its own X")
  await act(async () => { itemStops[1]!.click() })
  assert.equal(doc.querySelector(".app-popup") === null, true, "clicking a wait's X must not open a confirmation dialog")
  assert.deepEqual(cancelledWakes, ["wake-task-2"], "clicking wait 2's X immediately stops only wake-task-2")
  assert.equal(cancelledWaits.length, 0)

  // 2) Single stoppable wait: X stays at the outer row and stops it in one click with no dialog
  cancelledWakes.length = 0
  await act(async () => root.render(<TranscriptWaitRow navigator={navigator} agent={agent} events={[t1]} liveness={undefined} session={session} />))
  const singleStop = doc.querySelector<HTMLButtonElement>("[data-wait-row] > .ap-step-row .ap-wait-stop")
  assert.ok(singleStop, "single stoppable wait keeps its X at the row")
  await act(async () => { singleStop.click() })
  assert.equal(doc.querySelector(".app-popup") === null, true, "single wait X must not open a confirmation dialog")
  assert.deepEqual(cancelledWakes, ["wake-task-1"])

  // 3) Unstoppable-alone kinds show NO X: card, goal-owned, liveness-only fallback, and shared wait without cancelWakeId
  const cardWait: RoomWaitEvent = { id: "c1", kind: "card", label: "your answer", taskId: "tc", waitStartedAtMs: now - 5_000 }
  const goalWait: RoomWaitEvent = { ...makeTask(4, "goal-task"), cancelWakeId: "wake-goal" }
  const sharedSourceA: RoomWaitEvent = { id: "src-a", kind: "source", label: "workflow check A", taskId: "shared-t", waitStartedAtMs: now - 4_000 }
  const sharedSourceB: RoomWaitEvent = { id: "src-b", kind: "source", label: "workflow check B", taskId: "shared-t", waitStartedAtMs: now - 4_000 }
  const sharedWithSub: RoomWaitEvent = { id: "src-sub", kind: "source", label: "reply from worker", taskId: "sub-t", waitStartedAtMs: now - 3_000 }
  const subOnSameTask: RoomWaitEvent = { ...makeSubAgent(9, "sub-t"), waitStartedAtMs: now - 3_000 }

  for (const [name, evs, goals] of [
    ["card", [cardWait], undefined],
    ["goal-owned", [goalWait], ["goal-task"]],
    ["shared without cancelWakeId (with sub-agent)", [sharedWithSub, subOnSameTask], undefined],
  ] as const) {
    await act(async () => root.render(<TranscriptWaitRow navigator={navigator} agent={agent} events={[...evs]} goalTaskIds={goals ? [...goals] : undefined} liveness={undefined} session={session} />))
    assert.equal(doc.querySelector("[data-wait-row] .ap-wait-stop") === null, true, `${name} must show no X`)
  }

  // Two entries sharing taskId@waitStartedAtMs without cancelWakeId -> open list shows NO X on either
  await act(async () => root.render(<TranscriptWaitRow navigator={navigator} agent={agent} events={[sharedSourceA, sharedSourceB]} liveness={undefined} session={session} />))
  await act(async () => { doc.querySelector<HTMLButtonElement>("[data-wait-row] button[aria-expanded]")!.click() })
  assert.equal(doc.querySelector("[data-wait-row] .ap-wait-stop") === null, true, "shared waits without cancelWakeId must show no X in open list")

  // Sole unshared source wait without cancelWakeId -> stops alone via cancelWait in one click
  cancelledWaits.length = 0
  await act(async () => root.render(<TranscriptWaitRow navigator={navigator} agent={agent} events={[sharedSourceA]} liveness={undefined} session={session} />))
  const soleStop = doc.querySelector<HTMLButtonElement>("[data-wait-row] > .ap-step-row .ap-wait-stop")
  assert.ok(soleStop, "sole unshared source wait can stop alone")
  await act(async () => { soleStop.click() })
  assert.deepEqual(cancelledWaits, [{ taskId: "shared-t", startedAtMs: sharedSourceA.waitStartedAtMs }])
})

test("row 2725: non-expandable ordinary WaitLine at 390px phone width keeps its inline stop button", async t => {
  const { dom, doc, root } = setupDom(t)
  Object.assign(dom.window, {
    innerWidth: 390,
    matchMedia: (query: string) => ({ matches: query === "(max-width: 700px)", addEventListener() {}, removeEventListener() {} }),
  })
  let removed = 0
  await act(async () => root.render(
    <WaitLine title="Waiting" status="running" events={[]} goalOwned={false} onRemoveAll={() => { removed += 1 }} />,
  ))
  assert.ok(doc.querySelector(".ap-wait-what") === null, "0/1-task ordinary wait does not expand on phone")
  const stop = doc.querySelector<HTMLButtonElement>('[data-action="cancel-wait"]')
  assert.ok(stop, "non-expandable WaitLine at 390px must keep its inline remove button")
  await act(async () => { stop.click() })
  await act(async () => { doc.querySelector<HTMLButtonElement>('[data-wait-removal] [data-action="remove-wait"]')!.click() })
  assert.equal(removed, 1, "inline remove button cancels the wait on phone")
})

test("row 3046: expanded multi-wait footer offers truthful one-click Stop all / Stop N waits, uses one cancelWait on unshared waits, and never touches sub-agent/card/goal", async t => {
  const { doc, root } = setupDom(t)
  const { session, cancelledWaits, cancelledWakes } = makeSession()
  const agent: AgentRef = { kernelId: "k1" as KernelId, sessionId: "r1", agentId: "agent-main" }
  const sameStart = now - 10_000
  const u1: RoomWaitEvent = { ...makeTask(1, "work-shared"), waitStartedAtMs: sameStart }
  const u2: RoomWaitEvent = { ...makeTask(2, "work-shared"), waitStartedAtMs: sameStart }
  const u3: RoomWaitEvent = { ...makeTask(3, "work-shared"), waitStartedAtMs: sameStart }

  // 1) Collapsed bar NEVER shows Stop all waits; expanded list with 3 unshared stoppable waits shows "Stop all waits"
  await act(async () => root.render(<TranscriptWaitRow navigator={navigator} agent={agent} events={[u1, u2, u3]} liveness={undefined} session={session} />))
  assert.ok(doc.querySelector('[data-action="cancel-all-waits"]') === null, "collapsed bar must never show Stop all waits")
  await act(async () => { doc.querySelector<HTMLButtonElement>("[data-wait-row] button[aria-expanded]")!.click() })
  const stopAllBtn = doc.querySelector<HTMLButtonElement>('.ap-wait-events [data-action="cancel-all-waits"]')
  assert.ok(stopAllBtn, "expanded list with 3 stoppable waits must show bulk stop button")
  assert.equal(stopAllBtn.textContent?.trim(), "Stop all waits")

  // 2) One click acts immediately with NO confirmation dialog, and sends ONE cancelWait for the unshared 3-wait task
  await act(async () => { stopAllBtn.click() })
  assert.ok(doc.querySelector(".app-popup") === null, "bulk stop must not open a confirmation dialog")
  assert.deepEqual(cancelledWaits, [{ taskId: "work-shared", startedAtMs: sameStart }], "unshared 3-wait task cancels atomically with one cancelWait")
  assert.deepEqual(cancelledWakes, [], "unshared 3-wait task must not fire 3 separate cancelWake calls")

  // 3) Mixed wait with a sub_agent on the same task: label MUST say "Stop 2 waits" (truthful), never "Stop all waits", and uses cancelWake only
  cancelledWaits.length = 0
  cancelledWakes.length = 0
  const subSameTask: RoomWaitEvent = { ...makeSubAgent(1, "work-shared"), waitStartedAtMs: sameStart }
  await act(async () => root.render(<TranscriptWaitRow navigator={navigator} agent={agent} events={[u1, u2, subSameTask]} liveness={undefined} session={session} />))
  await act(async () => { doc.querySelector<HTMLButtonElement>("[data-wait-row] button[aria-expanded]")!.click() })
  const stopSubMixedBtn = doc.querySelector<HTMLButtonElement>('.ap-wait-events [data-action="cancel-all-waits"]')
  assert.ok(stopSubMixedBtn, "expanded list with 2 stoppable waits alongside a sub-agent shows bulk button")
  assert.equal(stopSubMixedBtn.textContent?.trim(), "Stop 2 waits", "must say Stop 2 waits when a sub-agent wait remains")
  await act(async () => { stopSubMixedBtn.click() })
  assert.deepEqual(cancelledWaits, [], "must NEVER call cancelWait when a sub-agent shares the task")
  assert.deepEqual(cancelledWakes, ["wake-task-1", "wake-task-2"])

  // 4) Mixed wait with a card or goal wait: label MUST say "Stop 2 waits", card/goal stays untouched
  cancelledWaits.length = 0
  cancelledWakes.length = 0
  const cardWait: RoomWaitEvent = { id: "card-1", kind: "card", label: "your answer", taskId: "work-card", waitStartedAtMs: sameStart }
  const goalWait: RoomWaitEvent = { ...makeTask(4, "goal-task"), waitStartedAtMs: sameStart, cancelWakeId: "wake-goal-4" }
  await act(async () => root.render(<TranscriptWaitRow navigator={navigator} agent={agent} events={[u1, u2, cardWait, goalWait]} goalTaskIds={["goal-task"]} liveness={undefined} session={session} />))
  await act(async () => { doc.querySelector<HTMLButtonElement>("[data-wait-row] button[aria-expanded]")!.click() })
  const stopCardGoalBtn = doc.querySelector<HTMLButtonElement>('.ap-wait-events [data-action="cancel-all-waits"]')
  assert.ok(stopCardGoalBtn)
  assert.equal(stopCardGoalBtn.textContent?.trim(), "Stop 2 waits", "must say Stop 2 waits when card and goal waits stay visible")
  await act(async () => { stopCardGoalBtn.click() })
  assert.deepEqual(cancelledWaits, [{ taskId: "work-shared", startedAtMs: sameStart }])
  assert.deepEqual(cancelledWakes, [])

  // 5) Only 1 stoppable wait alongside a card -> bulk button hidden
  await act(async () => root.render(<TranscriptWaitRow navigator={navigator} agent={agent} events={[u1, cardWait]} liveness={undefined} session={session} />))
  await act(async () => { doc.querySelector<HTMLButtonElement>("[data-wait-row] button[aria-expanded]")!.click() })
  assert.ok(doc.querySelector('[data-action="cancel-all-waits"]') === null, "hide bulk button when fewer than 2 waits are stoppable")

  // 6) Read-only pane hides bulk button
  await act(async () => root.render(<TranscriptWaitRow navigator={navigator} agent={agent} events={[u1, u2]} liveness={undefined} session={session} readOnly />))
  await act(async () => { doc.querySelector<HTMLButtonElement>("[data-wait-row] button[aria-expanded]")!.click() })
  assert.ok(doc.querySelector('[data-action="cancel-all-waits"]') === null, "readOnly pane must hide bulk button")
})

test("row 3046: partial failure leaves failed wait in the list and uses the single-Stop failure path with no extra notice", async t => {
  const { doc, root } = setupDom(t)
  const { ActionNoticeProvider } = await import("./data/data-context.js")
  const notices: string[] = []
  let stopsState = { waits: [] as string[], wakes: [] as string[] }
  const listeners = new Set<() => void>()
  const emitStops = () => { for (const fn of listeners) fn() }
  const session = {
    stops: {
      get: () => stopsState,
      subscribe: (fn: () => void) => { listeners.add(fn); return () => { listeners.delete(fn) } },
    },
    cancelWait: async () => ({ done: true }),
    cancelWake: async (wakeId: string) => {
      stopsState = { ...stopsState, wakes: [...stopsState.wakes, wakeId] }
      emitStops()
      if (wakeId === "wake-task-2") {
        stopsState = { ...stopsState, wakes: stopsState.wakes.filter(id => id !== wakeId) }
        emitStops()
        return { done: false, reason: "still running on another machine" }
      }
      return { done: true }
    },
  } as unknown as RoomSession
  const agent: AgentRef = { kernelId: "k1" as KernelId, sessionId: "r1", agentId: "agent-main" }
  const d1 = makeTask(1, "task-a")
  const d2 = makeTask(2, "task-b")

  await act(async () => root.render(
    <ActionNoticeProvider notify={message => { notices.push(message) }}>
      <TranscriptWaitRow navigator={navigator} agent={agent} events={[d1, d2]} liveness={undefined} session={session} />
    </ActionNoticeProvider>,
  ))
  await act(async () => { doc.querySelector<HTMLButtonElement>("[data-wait-row] button[aria-expanded]")!.click() })
  await act(async () => { doc.querySelector<HTMLButtonElement>('[data-action="cancel-all-waits"]')!.click() })

  assert.ok(doc.querySelector('[data-wait-event="wake-task-1"]') === null, "succeeded wait is removed optimistically")
  assert.ok(doc.querySelector('[data-wait-row]')?.textContent?.includes("check-2"), "failed wait stays visible")
  assert.equal(notices.length, 1, "reports failure once via existing single-Stop notice path")
  assert.match(notices[0]!, /Couldn’t stop wait/i)
  assert.match(notices[0]!, /still running on another machine/i)
})

test("row 3046: agent.wait_cancel parity command with all:true stops stoppable waits and returns { stopped, skipped }", async t => {
  const { doc, root } = setupDom(t)
  const { session: baseSession, agent: baseAgent, paneNavigator } = waitingPane()
  const cancelledWaits: Array<{ taskId: string; startedAtMs: number }> = []
  const cancelledWakes: string[] = []
  Object.assign(baseSession, {
    kernelId: "k1",
    roomId: "r1",
    cancelWait: async (taskId: string, startedAtMs: number) => {
      cancelledWaits.push({ taskId, startedAtMs })
      return { done: true }
    },
    cancelWake: async (wakeId: string) => {
      cancelledWakes.push(wakeId)
      return { done: true }
    },
  })
  const sameStart = now - 10_000
  const t1: RoomWaitEvent = { ...makeTask(1, "work-1"), waitStartedAtMs: sameStart }
  const t2: RoomWaitEvent = { ...makeTask(2, "work-1"), waitStartedAtMs: sameStart }
  const t3: RoomWaitEvent = { ...makeTask(3, "work-1"), waitStartedAtMs: sameStart }
  const sub: RoomWaitEvent = { ...makeSubAgent(1, "work-1"), waitStartedAtMs: sameStart }
  const card: RoomWaitEvent = { id: "c1", kind: "card", label: "your answer", taskId: "work-card", waitStartedAtMs: sameStart }
  const emptyTranscript: Transcript = {
    revision: "rev-0",
    cursor: null,
    paging: false,
    turns: [],
    error: null,
    blobs: {},
    blobErrors: {},
    loadingBlobs: [],
  } as unknown as Transcript
  const renderWith = (waitEvents: RoomWaitEvent[]) => act(async () => root.render(
    <AgentPane
      navigator={paneNavigator}
      kernelId={"k1" as KernelId}
      roomId="r1"
      agent={{ ...baseAgent, status: "waiting", waitEvents }}
      transcript={emptyTranscript}
      session={baseSession}
      active
      focused
      ready
      windowTab={() => ({ id: "tab-1", kind: "room", kernel: "k1" as KernelId, roomId: "r1", title: "Room 1" }) as unknown as ReturnType<Parameters<typeof AgentPane>[0]["windowTab"]>}
    />,
  ))

  // 1) Mixed wait with sub-agent and card -> stops only the 2 task wakes via cancelWake and reports { stopped: 2, skipped: 2 }
  await renderWith([t1, t2, sub, card])
  const mixed = await act(async () => sendAgentPaneCommand(doc, { kind: "cancelWait", all: true }))
  assert.equal(mixed.ok, true)
  assert.deepEqual(mixed.ok ? mixed.detail : null, { stopped: 2, skipped: 2 })
  assert.deepEqual(cancelledWaits, [], "mixed wait with sub-agent must use cancelWake only")
  assert.deepEqual(cancelledWakes, ["wake-task-1", "wake-task-2"])

  // 2) Unshared 3-wait task -> uses one cancelWait and reports { stopped: 3, skipped: 0 }
  cancelledWaits.length = 0
  cancelledWakes.length = 0
  await renderWith([t1, t2, t3])
  const unshared = await act(async () => sendAgentPaneCommand(doc, { kind: "cancelWait", all: true }))
  assert.equal(unshared.ok, true)
  assert.deepEqual(unshared.ok ? unshared.detail : null, { stopped: 3, skipped: 0 })
  assert.deepEqual(cancelledWaits, [{ taskId: "work-1", startedAtMs: sameStart }])
  assert.deepEqual(cancelledWakes, [])
})

test("row 3046: Case 4 race — ended timer counts as done with zero notice and remaining waits still stop, decided by typed code not text", async t => {
  const { doc, root } = setupDom(t)
  const { ActionNoticeProvider } = await import("./data/data-context.js")
  const notices: string[] = []
  const cancelledWakes: string[] = []
  let cancelWaitReply: { readonly done: true } | { readonly done: false; readonly reason: string; readonly code?: string } = {
    done: false,
    code: "wait_already_ended",
    reason: "opaque message without English match",
  }
  const session = {
    stops: store({ waits: [] as string[], wakes: [] as string[] }),
    cancelWait: async () => cancelWaitReply,
    cancelWake: async (wakeId: string) => {
      cancelledWakes.push(wakeId)
      if (wakeId === "wake-task-1") {
        return { done: false as const, code: "wait_already_ended", reason: "opaque fired message" }
      }
      return { done: true as const }
    },
  } as unknown as RoomSession
  const agent: AgentRef = { kernelId: "k1" as KernelId, sessionId: "r1", agentId: "agent-main" }
  const sameStart = now - 10_000
  const t1: RoomWaitEvent = { ...makeTask(1, "work-race"), waitStartedAtMs: sameStart }
  const t2: RoomWaitEvent = { ...makeTask(2, "work-race"), waitStartedAtMs: sameStart }
  const t3: RoomWaitEvent = { ...makeTask(3, "work-race"), waitStartedAtMs: sameStart }

  // 1) Timer 1 fired right at click: CancelAgentWait returns code=wait_already_ended -> fallback cancels remaining wakes t2 & t3, t1's wait_already_ended counts as done, 0 notices!
  await act(async () => root.render(
    <ActionNoticeProvider notify={message => { notices.push(message) }}>
      <TranscriptWaitRow navigator={navigator} agent={agent} events={[t1, t2, t3]} liveness={undefined} session={session} />
    </ActionNoticeProvider>,
  ))
  await act(async () => { doc.querySelector<HTMLButtonElement>("[data-wait-row] button[aria-expanded]")!.click() })
  await act(async () => { doc.querySelector<HTMLButtonElement>('[data-action="cancel-all-waits"]')!.click() })
  assert.deepEqual(cancelledWakes.sort(), ["wake-task-1", "wake-task-2", "wake-task-3"], "must still stop remaining wakes when wait already ended")
  assert.equal(notices.length, 0, `already-ended timer must not surface any error notice: ${notices.join("; ")}`)

  // 2) CancelAgentWait returns code=wait_has_other_open_work with opaque non-matching reason text -> decides by code, not text regex!
  cancelledWakes.length = 0
  cancelWaitReply = { done: false, code: "wait_has_other_open_work", reason: "localized-opaque-text" }
  await act(async () => { doc.querySelector<HTMLButtonElement>('[data-action="cancel-all-waits"]')!.click() })
  assert.deepEqual(cancelledWakes.sort(), ["wake-task-1", "wake-task-2", "wake-task-3"], "must fall back to individual wakes by typed code, never sentence matching")
  assert.equal(notices.length, 0, `fallback by code must not surface any error notice: ${notices.join("; ")}`)

  // 3) Single-wait Stop X when wake already ended -> 0 notices!
  cancelledWakes.length = 0
  await act(async () => root.render(
    <ActionNoticeProvider notify={message => { notices.push(message) }}>
      <TranscriptWaitRow navigator={navigator} agent={agent} events={[t1]} liveness={undefined} session={session} />
    </ActionNoticeProvider>,
  ))
  await act(async () => { doc.querySelector<HTMLButtonElement>('[data-action="cancel-wait-event"]')!.click() })
  assert.deepEqual(cancelledWakes, ["wake-task-1"])
  assert.equal(notices.length, 0, `single-wait cancel on already-ended wake must not surface any error notice: ${notices.join("; ")}`)
})

test("row 3046: Case 6a — agent.wait_cancel { all: true } targets the named Room's tab panel in a multi-tab window even while that agent is Working mid-turn", async t => {
  const { doc, root } = setupDom(t)
  const { agentPaneCommandIn } = await import("./header-shortcuts.js")
  const idle = waitingPane()
  const waiting = waitingPane()
  const cancelledWaits: Array<{ taskId: string; startedAtMs: number }> = []
  const cancelledWakes: string[] = []
  Object.assign(waiting.session, {
    kernelId: "k1",
    roomId: "r-target",
    cancelWait: async (taskId: string, startedAtMs: number) => {
      cancelledWaits.push({ taskId, startedAtMs })
      return { done: true }
    },
    cancelWake: async (wakeId: string) => {
      cancelledWakes.push(wakeId)
      return { done: true }
    },
  })
  const sameStart = now - 10_000
  const t1: RoomWaitEvent = { ...makeTask(1, "work-c6"), waitStartedAtMs: sameStart }
  const t2: RoomWaitEvent = { ...makeTask(2, "work-c6"), waitStartedAtMs: sameStart }
  const t3: RoomWaitEvent = { ...makeTask(3, "work-c6"), waitStartedAtMs: sameStart }
  const emptyTranscript = {
    revision: "rev-0", cursor: null, paging: false, turns: [], error: null, blobs: {}, blobErrors: {}, loadingBlobs: [],
  } as unknown as Transcript

  // Mirror WindowView's stacked multi-tab DOM: Tab 1 (idle Room, hidden) is mounted BEFORE Tab 2 (active Room, agent Working mid-turn with 3 timers).
  await act(async () => root.render(
    <section data-window-id="window-4">
      <div className="window-body" data-tab-panel="tab-idle" hidden>
        <AgentPane
          navigator={idle.paneNavigator}
          kernelId={"k1" as KernelId}
          roomId="r-idle"
          agent={{ ...idle.agent, id: "agent-idle", status: "idle", waitEvents: [] }}
          transcript={emptyTranscript}
          session={idle.session}
          active
          focused={false}
          ready
          windowTab={() => ({ id: "tab-idle", kind: "room", kernel: "k1" as KernelId, roomId: "r-idle", title: "Idle Room" }) as unknown as ReturnType<Parameters<typeof AgentPane>[0]["windowTab"]>}
        />
      </div>
      <div className="window-body" data-tab-panel="tab-target">
        <AgentPane
          navigator={waiting.paneNavigator}
          kernelId={"k1" as KernelId}
          roomId="r-target"
          agent={{ ...waiting.agent, id: "agent-working", status: "working", waitEvents: [t1, t2, t3] }}
          transcript={emptyTranscript}
          session={waiting.session}
          active
          focused
          ready
          windowTab={() => ({ id: "tab-target", kind: "room", kernel: "k1" as KernelId, roomId: "r-target", title: "Target Room" }) as unknown as ReturnType<Parameters<typeof AgentPane>[0]["windowTab"]>}
        />
      </div>
    </section>,
  ))

  const result = await act(async () => agentPaneCommandIn({ kind: "cancelWait", all: true }, { windowId: "window-4", tabId: "tab-target" }))
  assert.deepEqual(result, { ok: true, detail: { stopped: 3, skipped: 0 } })
  assert.deepEqual(cancelledWaits, [{ taskId: "work-c6", startedAtMs: sameStart }])
  assert.deepEqual(cancelledWakes, [])
})
