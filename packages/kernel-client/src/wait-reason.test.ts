// Row 524 cells W1-W7: what a waiting agent waits on, in plain words and its age; the one wording web and CLI show.
import assert from "node:assert/strict"
import test from "node:test"
import type { AgentLiveness, AgentTreeNode, AgentTreeState } from "./kernel-types-runtime.js"
import { agentStatusLine, formatWaitAge, waitReasonText } from "./wait-reason.js"

const MIN = 60_000
const NOW = Date.parse("2026-11-24T05:00:00Z")
const ago = (ms: number) => NOW - ms
const events = (...list: Array<{ kind: "background_command" | "timer" | "declared" | "source" | "card"; label: string; since: number; due?: number }>): AgentLiveness => ({
  waiting_on: { kind: list[0]!.kind, detail: list[0]!.label, since_ms: list[0]!.since, ...(list[0]!.due ? { due_at_ms: list[0]!.due } : {}) },
  waiting_events: list.map((e, i) => ({ id: `e${i}`, kind: e.kind, label: e.label, since_ms: e.since, ...(e.due ? { due_at_ms: e.due } : {}), work_id: "t", wait_started_at_ms: e.since })),
})
const text = (liveness: AgentLiveness) => waitReasonText(liveness, NOW, { timeZone: "UTC" })

test("W0 ages read in plain words", () => {
  assert.equal(formatWaitAge(30_000), "30 s")
  assert.equal(formatWaitAge(12 * MIN), "12 min")
  assert.equal(formatWaitAge(90 * MIN), "1 h 30 min")
  assert.equal(formatWaitAge(2 * 60 * MIN), "2 h")
  assert.equal(formatWaitAge(27 * 60 * MIN), "1 d 3 h")
  assert.equal(formatWaitAge(-5), "0 s")
})

test("W1 a command or job names the command, its age and that it runs in the background", () => {
  assert.equal(text(events({ kind: "background_command", label: "command cargo test -p chariox-kernel", since: ago(12 * MIN) })), "Waiting on: cargo test -p chariox-kernel, in background (12 min)")
  const long = "command " + "x".repeat(80)
  assert.equal(text(events({ kind: "background_command", label: long, since: ago(MIN) })), `Waiting on: ${"x".repeat(47)}…, in background (1 min)`)
})

test("row 1282: a background wait on a unit reads as background, a foreground command keeps its own timer", () => {
  // The agent's `events.process` wait on a systemd unit: the process runs beside the agent for 26 minutes.
  const watcher = text(events({ kind: "background_command", label: "command systemctl is-active build.service", since: ago(26 * MIN) }))
  assert.equal(watcher, "Waiting on: systemctl is-active build.service, in background (26 min)")
  // The agent's own foreground tool call is not a background wait: it keeps its start and its timer.
  const foreground: AgentLiveness = { waiting_on: { kind: "tool", detail: "cargo build", since_ms: ago(26 * MIN) }, waiting_events: [] }
  assert.equal(text(foreground), "running cargo build since 04:34 (26 min)")
})

test("row 868: a declared wait names what the agent waits for and when it expects it", () => {
  const due = Date.parse("2026-11-24T05:30:00Z")
  assert.equal(text(events({ kind: "declared", label: "wait review from Bob", since: ago(2 * MIN), due })), "Waiting on: review from Bob (expected 05:30)")
  assert.equal(text(events({ kind: "declared", label: "wait review from Bob", since: ago(2 * MIN) })), "Waiting on: review from Bob (2 min)")
})

test("W1 a command held or paused for room says which", () => {
  const held: AgentLiveness = { waiting_on: { kind: "command_held", detail: "cargo build", resource: "memory", since_ms: ago(3 * MIN) } }
  assert.equal(text(held), "Waiting on: cargo build held for memory (3 min)")
  const paused: AgentLiveness = { waiting_on: { kind: "command_paused", detail: "cargo build", resource: "disk", since_ms: ago(3 * MIN) } }
  assert.equal(text(paused), "Waiting on: cargo build paused for disk (3 min)")
})

test("W1 a held command keeps its reason and resource when its yielded event is listed too", () => {
  const held: AgentLiveness = {
    waiting_on: { kind: "command_held", detail: "cargo build", resource: "memory", since_ms: ago(3 * MIN) },
    waiting_events: [{ id: "w", kind: "background_command", label: "command cargo build", since_ms: ago(9 * MIN), work_id: "t", wait_started_at_ms: ago(9 * MIN) }],
  }
  assert.equal(text(held), "Waiting on: cargo build held for memory (3 min)")
  const paused: AgentLiveness = { ...held, waiting_on: { kind: "command_paused", detail: "cargo build", resource: "disk", since_ms: ago(2 * MIN) } }
  assert.equal(text(paused), "Waiting on: cargo build paused for disk (2 min)")
  const more: AgentLiveness = { ...held, waiting_events: [...held.waiting_events!, { id: "s", kind: "source", label: "sub-agent a", since_ms: ago(MIN), work_id: "t", wait_started_at_ms: ago(MIN) }] }
  assert.equal(text(more), "Waiting on: cargo build held for memory (3 min)")
  // No count is claimed beside a held command: no event can be tied to it (a labelled wake reads "command build").
  const foreground: AgentLiveness = {
    waiting_on: held.waiting_on!,
    waiting_events: [
      { id: "t1", kind: "timer", label: "timer check", since_ms: ago(20 * MIN), work_id: "t", wait_started_at_ms: ago(20 * MIN) },
      { id: "s1", kind: "source", label: "sub-agent a", since_ms: ago(MIN), work_id: "t", wait_started_at_ms: ago(MIN) },
    ],
  }
  assert.equal(text(foreground), "Waiting on: cargo build held for memory (3 min)")
})

test("W2 a timer names its label and when it is due", () => {
  const due = Date.parse("2026-11-24T05:30:00Z")
  assert.equal(text(events({ kind: "timer", label: "timer check review", since: ago(MIN), due })), "Waiting on: timer 'check review' (due 05:30)")
  assert.equal(text(events({ kind: "timer", label: "timer check review", since: ago(4 * MIN) })), "Waiting on: timer 'check review' (4 min)")
})

test("W3 a sub-agent and W5 a reply from an agent", () => {
  assert.equal(text(events({ kind: "source", label: "sub-agent reviewer", since: ago(7 * MIN) })), "Waiting on: sub-agent reviewer (7 min)")
  assert.equal(text(events({ kind: "source", label: "agent orch15", since: ago(2 * MIN) })), "Waiting on: reply from orch15 (2 min)")
  assert.equal(text(events({ kind: "source", label: "workflow nightly", since: ago(2 * MIN) })), "Waiting on: workflow nightly (2 min)")
})

test("W4 a card names its title and the person's answer", () => {
  assert.equal(text(events({ kind: "card", label: "your answer on 'Value for the Vault'", since: ago(5 * MIN) })), "Waiting on: your answer on 'Value for the Vault' (5 min)")
})

test("several events name the oldest and count the rest", () => {
  const liveness = events(
    { kind: "source", label: "sub-agent a", since: ago(9 * MIN) },
    { kind: "source", label: "sub-agent b", since: ago(8 * MIN) },
    { kind: "timer", label: "timer t", since: ago(7 * MIN) },
  )
  assert.equal(text(liveness), "Waiting on: sub-agent a (9 min), and 2 more")
})

test("W6 a stalled turn says so with the time since its last output", () => {
  assert.equal(text({ stalled: true, last_activity_at_ms: ago(90 * MIN) }), "stalled: no provider activity for 1 h 30 min")
  assert.equal(text({ stalled: true }), "stalled: no provider activity")
  // a stalled agent that also waits on a command reads as stalled: the provider is what is silent
  assert.equal(text({ ...events({ kind: "background_command", label: "command sleep 9", since: ago(MIN) }), stalled: true, last_activity_at_ms: ago(20 * MIN) }), "stalled: no provider activity for 20 min")
})

test("W7 nothing armed reads idle, never waiting", () => {
  assert.equal(text({}), undefined)
  assert.equal(text({ waiting_on: { kind: "provider", since_ms: ago(MIN) } }), undefined)
  const node = (state: AgentTreeState, extra: Partial<AgentTreeNode> = {}): AgentTreeNode => ({
    agent_id: "a", parent_agent_id: "r", kernel_id: null, alias: "a", provider: "p", model: null, depth: 1, state, outcome: null,
    needs_user: false, deadline_ms: null, created_at_ms: 1, ...extra,
  })
  assert.equal(agentStatusLine(node("idle"), NOW, { timeZone: "UTC" }), "idle")
  assert.equal(agentStatusLine(node("running"), NOW, { timeZone: "UTC" }), "running")
  assert.equal(agentStatusLine(node("ended"), NOW, { timeZone: "UTC" }), "ended")
  assert.equal(agentStatusLine(node("waiting"), NOW, { timeZone: "UTC" }), "waiting")
  assert.equal(agentStatusLine(node("waiting", { liveness: events({ kind: "source", label: "sub-agent x", since: ago(MIN) }) }), NOW, { timeZone: "UTC" }), "Waiting on: sub-agent x (1 min)")
  assert.equal(agentStatusLine(node("running", { liveness: { stalled: true, last_activity_at_ms: ago(15 * MIN) } }), NOW, { timeZone: "UTC" }), "stalled: no provider activity for 15 min")
  // an idle node never claims a wait it does not have
  assert.equal(agentStatusLine(node("idle", { liveness: { waiting_on: { kind: "provider", since_ms: 1 } } }), NOW, { timeZone: "UTC" }), "idle")
})

test("row 36 (g): a long tool call reads running <tool> since its start, never waiting or stalled", () => {
  const liveness: AgentLiveness = { waiting_on: { kind: "tool", detail: "Bash", since_ms: Date.parse("2026-11-24T04:40:00Z") } }
  assert.equal(text(liveness), "running Bash since 04:40 (20 min)")
  assert.equal(agentStatusLine({ state: "running", liveness }, NOW, { timeZone: "UTC" }), "running Bash since 04:40 (20 min)")
})

test("row 1283: a long silent tool call shows its run time and how long it has produced no output", () => {
  const silentFromStart: AgentLiveness = {
    last_activity_at_ms: ago(35 * MIN),
    waiting_on: { kind: "tool", detail: "run_command", since_ms: ago(31 * MIN) },
  }
  assert.equal(text(silentFromStart), "Running run_command · 31 min, no output for 31 min")
  assert.equal(agentStatusLine({ state: "running", liveness: silentFromStart }, NOW, { timeZone: "UTC" }), "Running run_command · 31 min, no output for 31 min")

  const silentAfterOutput: AgentLiveness = {
    last_activity_at_ms: ago(10 * MIN),
    waiting_on: { kind: "tool", detail: "Bash", since_ms: ago(12 * MIN) },
  }
  assert.equal(text(silentAfterOutput), "Running Bash · 12 min, no output for 10 min")

  // Active streaming output (< 30 s ago) on a long tool keeps the non-silent running wording.
  const activeLong: AgentLiveness = {
    last_activity_at_ms: ago(5_000),
    waiting_on: { kind: "tool", detail: "Bash", since_ms: Date.parse("2026-11-24T04:40:00Z") },
  }
  assert.equal(text(activeLong), "running Bash since 04:40 (20 min)")

  // Short normal tool calls (< 30 s) stay quiet to avoid footer flicker.
  const brief: AgentLiveness = {
    last_activity_at_ms: ago(5_000),
    waiting_on: { kind: "tool", detail: "Bash", since_ms: ago(10_000) },
  }
  assert.equal(text(brief), undefined)
})

test("guards non-finite ages, out-of-range clocks, and invalid time zones", () => {
  assert.equal(formatWaitAge(Number.NaN), "0 s")
  assert.equal(formatWaitAge(Number.POSITIVE_INFINITY), "0 s")
  assert.equal(formatWaitAge(Number.NEGATIVE_INFINITY), "0 s")
  assert.equal(text({ stalled: true, last_activity_at_ms: Number.NaN }), "stalled: no provider activity")
  assert.equal(text(events({ kind: "timer", label: "timer check", since: ago(2 * MIN), due: 9e15 })), "Waiting on: timer 'check' (2 min)")
  assert.equal(text(events({ kind: "declared", label: "wait review", since: ago(2 * MIN), due: Number.NaN })), "Waiting on: review (2 min)")
  assert.equal(text({ waiting_on: { kind: "tool", detail: "Bash", since_ms: Number.NaN } }), undefined)
  const due = Date.parse("2026-11-24T05:30:00Z")
  assert.equal(
    waitReasonText(events({ kind: "timer", label: "timer check", since: ago(MIN), due }), NOW, { timeZone: "Invalid/Zone" }),
    "Waiting on: timer 'check' (due 05:30)",
  )
})

test("row 3025: raw kernel/room/agent peer ids never leak in waitReasonText", () => {
  const peerTriple = "demo-worker-0123456/00112233aabbccdd/agent-0123456789abcdef0123456789abcdef"
  assert.equal(text(events({ kind: "source", label: `task ${peerTriple}`, since: ago(MIN) })), "Waiting on: another agent (1 min)")
  assert.equal(text(events({ kind: "source", label: "agent agent-0123456789abcdef0123456789abcdef", since: ago(MIN) })), "Waiting on: a reply (1 min)")
  assert.equal(text(events({ kind: "source", label: "agent helper-b", since: ago(MIN) })), "Waiting on: reply from helper-b (1 min)")
  assert.equal(text(events({ kind: "source", label: "an agent on worker-box", since: ago(MIN) })), "Waiting on: an agent on worker-box (1 min)")
})
