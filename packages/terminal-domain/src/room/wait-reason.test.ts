// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Row 524 cells W1-W7: the same words the OSS kernel-client says (kernel-client wait-reason.test.ts), read from the kernel's JSON.
import assert from "node:assert/strict"
import test from "node:test"
import { agentStatusLine, formatWaitAge, isInternalWaitId, lastActivityText, liveActivityStep, livenessWithoutShownCards, readLiveness, runningStepWaitNote, waitReasonText, waitTaskDisplayName } from "../index.js"

const MIN = 60_000
const NOW = Date.parse("2026-11-24T05:00:00Z")
const ago = (ms: number) => NOW - ms
const wire = (kind: string, label: string, since: number, due?: number) => ({
  waiting_on: { kind, detail: label, since_ms: since, ...(due ? { due_at_ms: due } : {}) },
  waiting_events: [{ id: "e", kind, label, since_ms: since, ...(due ? { due_at_ms: due } : {}), work_id: "t", wait_started_at_ms: since }],
})
const text = (raw: unknown) => waitReasonText(readLiveness(raw), NOW, { timeZone: "UTC" })

test("ages read in plain words", () => {
  assert.deepEqual([30_000, 12 * MIN, 90 * MIN, 120 * MIN, 27 * 60 * MIN, -5].map(formatWaitAge), ["30 s", "12 min", "1 h 30 min", "2 h", "1 d 3 h", "0 s"])
})

test("W1 a command or job names the command and its age", () => {
  assert.equal(text(wire("background_command", "command cargo test -p chariox-kernel", ago(12 * MIN))), "Waiting on: cargo test -p chariox-kernel, in background (12 min)")
  assert.equal(text({ waiting_on: { kind: "command_held", detail: "cargo build", resource: "memory", since_ms: ago(3 * MIN) } }), "Waiting on: cargo build held for memory (3 min)")
})
test("row 1282: a background wait on a unit reads as background, a foreground command keeps its own timer", () => {
  // The agent's `events.process` wait on a systemd unit: the process runs beside the agent for 26 minutes.
  assert.equal(text(wire("background_command", "command systemctl is-active build.service", ago(26 * MIN))), "Waiting on: systemctl is-active build.service, in background (26 min)")
  // The agent's own command held for room is not a background wait: it keeps its reason and its timer.
  assert.equal(text({ waiting_on: { kind: "command_held", detail: "cargo build", resource: "memory", since_ms: ago(26 * MIN) } }), "Waiting on: cargo build held for memory (26 min)")
})
test("W1 a held command keeps its reason and resource when its yielded event is listed too", () => {
  const held = { waiting_on: { kind: "command_held", detail: "cargo build", resource: "memory", since_ms: ago(3 * MIN) }, waiting_events: [{ id: "w", kind: "background_command", label: "command cargo build", since_ms: ago(9 * MIN), work_id: "t", wait_started_at_ms: ago(9 * MIN) }] }
  assert.equal(text(held), "Waiting on: cargo build held for memory (3 min)")
  assert.equal(text({ ...held, waiting_on: { kind: "command_paused", detail: "cargo build", resource: "disk", since_ms: ago(2 * MIN) } }), "Waiting on: cargo build paused for disk (2 min)")
  // No count is claimed beside a held command: no event can be tied to it (a labelled wake reads "command build").
  const foreground = { waiting_on: held.waiting_on, waiting_events: [
    { id: "t1", kind: "timer", label: "timer check", since_ms: ago(20 * MIN), work_id: "t", wait_started_at_ms: ago(20 * MIN) },
    { id: "s1", kind: "source", label: "sub-agent a", since_ms: ago(MIN), work_id: "t", wait_started_at_ms: ago(MIN) },
  ] }
  assert.equal(text(foreground), "Waiting on: cargo build held for memory (3 min)")
})
test("W2 a timer names its label and when it is due", () => {
  assert.equal(text(wire("timer", "timer check review", ago(MIN), Date.parse("2026-11-24T05:30:00Z"))), "Waiting on: timer 'check review' (due 05:30)")
  assert.equal(text(wire("timer", "timer check review", ago(4 * MIN))), "Waiting on: timer 'check review' (4 min)")
})
test("W3 a sub-agent, W5 a reply from an agent, W4 a card", () => {
  assert.equal(text(wire("source", "sub-agent reviewer", ago(7 * MIN))), "Waiting on: sub-agent reviewer (7 min)")
  assert.equal(text(wire("source", "agent orch15", ago(2 * MIN))), "Waiting on: reply from orch15 (2 min)")
  assert.equal(text(wire("card", "your answer on 'Value for the Vault'", ago(5 * MIN))), "Waiting on: your answer on 'Value for the Vault' (5 min)")
})
test("a declared wait names what the agent waits for and when it expects it", () => {
  assert.equal(text(wire("declared", "wait deploy finishes", ago(3 * MIN), Date.parse("2026-11-24T05:40:00Z"))), "Waiting on: deploy finishes (expected 05:40)")
  assert.equal(text(wire("declared", "wait deploy finishes", ago(3 * MIN))), "Waiting on: deploy finishes (3 min)")
  assert.equal(text({ waiting_on: { kind: "declared", detail: "deploy finishes", since_ms: ago(MIN), due_at_ms: Date.parse("2026-11-24T05:40:00Z") } }), "Waiting on: deploy finishes (expected 05:40)")
})
test("what a Stop ends is read from the kernel's stop_ends, and absent when it names nothing", () => {
  const liveness = readLiveness({ ...wire("source", "sub-agent reviewer", ago(MIN)), stop_ends: [{ kind: "sub_agent", label: "sub-agent reviewer" }, { kind: "declared", label: "wait deploy finishes" }, { kind: "unknown", label: "x" }, { kind: "command" }] })
  assert.deepEqual(liveness?.stopEnds, [{ kind: "sub_agent", label: "sub-agent reviewer" }, { kind: "declared", label: "wait deploy finishes" }])
  assert.equal(readLiveness(wire("source", "sub-agent reviewer", ago(MIN)))?.stopEnds, undefined)
  assert.deepEqual(readLiveness({ stop_ends: [{ kind: "job", label: "cargo build" }] }), { stalled: false, events: [], stopEnds: [{ kind: "job", label: "cargo build" }] }, "a Stop that ends something is said even with no wait listed")
})
test("W6 a stalled turn says so with the time since its last output", () => {
  assert.equal(text({ stalled: true, last_activity_at_ms: ago(90 * MIN) }), "stalled: no provider activity for 1 h 30 min")
})
test("W7 nothing armed is idle, never waiting", () => {
  assert.equal(readLiveness({}), undefined)
  assert.equal(text({ waiting_on: { kind: "provider", since_ms: ago(MIN) } }), undefined)
  assert.equal(agentStatusLine({ state: "idle", liveness: readLiveness({ waiting_on: { kind: "provider", since_ms: 1 } }) }, NOW), "idle")
  assert.equal(agentStatusLine({ state: "waiting" }, NOW), "waiting")
  assert.equal(agentStatusLine({ state: "running" }, NOW), "running")
})

test("row 1283: a long silent tool call shows its run time and silence duration, and clears on fresh output", () => {
  const silentFromStart = {
    last_activity_at_ms: ago(35 * MIN),
    waiting_on: { kind: "tool", detail: "run_command", since_ms: ago(31 * MIN) },
  }
  assert.equal(text(silentFromStart), "Running run_command · 31 min, no output for 31 min")

  const silentAfterOutput = {
    last_activity_at_ms: ago(10 * MIN),
    waiting_on: { kind: "tool", detail: "Bash", since_ms: ago(12 * MIN) },
  }
  assert.equal(text(silentAfterOutput), "Running Bash · 12 min, no output for 10 min")

  const activeLong = {
    last_activity_at_ms: ago(5_000),
    waiting_on: { kind: "tool", detail: "Bash", since_ms: Date.parse("2026-11-24T04:40:00Z") },
  }
  assert.equal(text(activeLong), "running Bash since 04:40 (20 min)")

  const brief = {
    last_activity_at_ms: ago(5_000),
    waiting_on: { kind: "tool", detail: "Bash", since_ms: ago(10_000) },
  }
  assert.equal(text(brief), undefined)

  assert.equal(runningStepWaitNote(readLiveness(silentFromStart), NOW), "no output for 31 min")
  assert.equal(runningStepWaitNote(readLiveness(silentAfterOutput), NOW), "no output for 10 min")
  assert.equal(runningStepWaitNote(readLiveness(activeLong), NOW), undefined)
  assert.equal(runningStepWaitNote(readLiveness({ waiting_on: { kind: "command_held", detail: "cargo build", resource: "memory", since_ms: ago(3 * MIN) } }), NOW), "held for memory · 3 min")
  assert.equal(runningStepWaitNote(readLiveness({ waiting_on: { kind: "command_paused", detail: "cargo build", resource: "disk", since_ms: ago(2 * MIN) } }), NOW), "paused for disk · 2 min")
})

test("row 1382 livenessWithoutShownCards omits cards already shown in the pane while keeping other waits and unshown cards", () => {
  const cardOnly = readLiveness({
    waiting_on: { kind: "card", detail: "'Send email to ada@example.com?'", since_ms: ago(MIN) },
    waiting_events: [{ id: "app-confirm-1", kind: "card", label: "your answer on 'Send email to ada@example.com?'", since_ms: ago(MIN) }],
  })
  assert.equal(livenessWithoutShownCards(cardOnly, new Set(["app-confirm-1"])), undefined)
  assert.equal(waitReasonText(livenessWithoutShownCards(cardOnly, new Set()), NOW), "Waiting on: your answer on 'Send email to ada@example.com?' (1 min)")
  assert.equal(waitReasonText(livenessWithoutShownCards(cardOnly, new Set(["other-card"])), NOW), "Waiting on: your answer on 'Send email to ada@example.com?' (1 min)")

  const mixed = readLiveness({
    waiting_on: { kind: "card", detail: "'Send email?'", since_ms: ago(MIN) },
    waiting_events: [
      { id: "app-confirm-1", kind: "card", label: "your answer on 'Send email?'", since_ms: ago(MIN) },
      { id: "t1", kind: "timer", label: "timer check review", since_ms: ago(2 * MIN) },
    ],
  })
  assert.equal(waitReasonText(livenessWithoutShownCards(mixed, new Set(["app-confirm-1"])), NOW), "Waiting on: timer 'check review' (2 min)")
})

// Row 1314: the turn clock names the kernel's real current tool/wait/stall in plain words instead of bare "Working".
test("1314-STEP liveActivityStep names running tool, background/held command, timer, agent reply, card, or stall in plain words", () => {
  assert.equal(liveActivityStep(undefined), undefined)
  assert.equal(liveActivityStep(readLiveness({ waiting_on: { kind: "provider", since_ms: ago(MIN) } })), undefined)
  assert.equal(liveActivityStep(readLiveness({ waiting_on: { kind: "tool", detail: "Bash", since_ms: ago(30_000) } })), "Running Bash")
  assert.equal(liveActivityStep(readLiveness({ waiting_on: { kind: "tool", detail: "", since_ms: ago(30_000) } })), "Running step")
  assert.equal(liveActivityStep(readLiveness({ waiting_on: { kind: "tool", detail: "   ", since_ms: ago(30_000) } })), "Running step")
  assert.equal(liveActivityStep(readLiveness(wire("background_command", "command cargo test -p chariox-kernel", ago(2 * MIN)))), "Waiting on cargo test -p chariox-kernel")
  assert.equal(liveActivityStep(readLiveness({ waiting_on: { kind: "command_held", detail: "cargo build", resource: "memory", since_ms: ago(MIN) } })), "cargo build held for memory")
  assert.equal(liveActivityStep(readLiveness({ waiting_on: { kind: "command_paused", detail: "cargo build", resource: "disk", since_ms: ago(MIN) } })), "cargo build paused for disk")
  assert.equal(liveActivityStep(readLiveness(wire("timer", "timer check review", ago(MIN)))), "Waiting on timer 'check review'")
  assert.equal(liveActivityStep(readLiveness(wire("source", "agent orch15", ago(MIN)))), "Waiting on reply from orch15")
  assert.equal(liveActivityStep(readLiveness(wire("source", "sub-agent reviewer", ago(MIN)))), "Waiting on sub-agent reviewer")
  assert.equal(liveActivityStep(readLiveness(wire("declared", "wait deploy finishes", ago(MIN)))), "Waiting on deploy finishes")
  assert.equal(liveActivityStep(readLiveness(wire("card", "your answer on 'Value for the Vault'", ago(MIN)))), "your answer on 'Value for the Vault'")
  assert.equal(liveActivityStep(readLiveness({ last_activity_at_ms: ago(12 * MIN), stalled: true })), "Stalled")
})

// Row 1314: a working agent says how long its provider has been quiet, so a busy agent never looks stuck.
test("1314-QUIET a working agent says how long it has been quiet once a minute has passed, and nothing before or without a time", () => {
  const live = (since: number) => readLiveness({ waiting_on: { kind: "provider", since_ms: ago(since) }, last_activity_at_ms: ago(since) })
  assert.equal(lastActivityText(live(30_000), NOW), undefined)
  assert.equal(lastActivityText(live(3 * MIN + 5_000), NOW), "last activity 3 min ago")
  assert.equal(lastActivityText(live(90 * MIN), NOW), "last activity 1 h 30 min ago")
  assert.equal(lastActivityText(readLiveness({ waiting_on: { kind: "provider", since_ms: NOW } }), NOW), undefined)
  assert.equal(lastActivityText(undefined, NOW), undefined)

  // Activity timestamp alone (without waiting_on/stalled) still preserves lastActivityAtMs for the turn clock without inventing a wait row.
  const activityOnly = readLiveness({ last_activity_at_ms: ago(4 * MIN), stalled: false })
  assert.equal(lastActivityText(activityOnly, NOW), "last activity 4 min ago")
  assert.equal(waitReasonText(activityOnly, NOW), undefined)
  assert.equal(agentStatusLine({ state: "running", liveness: activityOnly }, NOW), "running")

  // Filtering out a shown card keeps lastActivityAtMs intact for the turn clock.
  const cardWithActivity = readLiveness({
    last_activity_at_ms: ago(3 * MIN),
    waiting_on: { kind: "card", detail: "'Approve?'", since_ms: ago(MIN) },
    waiting_events: [{ id: "card-1", kind: "card", label: "your answer on 'Approve?'", since_ms: ago(MIN) }],
  })
  const filtered = livenessWithoutShownCards(cardWithActivity, new Set(["card-1"]))
  assert.equal(lastActivityText(filtered, NOW), "last activity 3 min ago")
  assert.equal(waitReasonText(filtered, NOW), undefined)

  // Blank or whitespace-only running step detail uses plain "step", never "tool" or double spaces.
  assert.equal(
    text({ last_activity_at_ms: ago(2 * MIN), waiting_on: { kind: "tool", detail: "   ", since_ms: ago(2 * MIN) } }),
    "Running step · 2 min, no output for 2 min",
  )
  assert.equal(
    text({ last_activity_at_ms: ago(5_000), waiting_on: { kind: "tool", detail: "", since_ms: Date.parse("2026-11-24T04:40:00Z") } }),
    "running step since 04:40 (20 min)",
  )
})

test("row 3025: internal peer/machine/room/agent ids never leak through wait display names or waitReasonText", () => {
  const peerTriple = "demo-worker-0123456/00112233aabbccdd/agent-0123456789abcdef0123456789abcdef"
  assert.equal(isInternalWaitId(peerTriple), true)
  assert.equal(isInternalWaitId(`task ${peerTriple}`), true)
  assert.equal(isInternalWaitId("agent-0123456789abcdef0123456789abcdef"), true)
  assert.equal(isInternalWaitId("00112233aabbccdd/agent-0123456789abcdef0123456789abcdef"), true)
  assert.equal(isInternalWaitId("subscription-0123456789abcdef0123456789abcdef"), true)
  assert.equal(isInternalWaitId("helper-b"), false)
  assert.equal(isInternalWaitId("an agent on worker-box"), false)

  assert.equal(waitTaskDisplayName({ kind: "source", label: `task ${peerTriple}` }), "another agent")
  assert.equal(waitTaskDisplayName({ kind: "source", label: peerTriple }), "another agent")
  assert.equal(waitTaskDisplayName({ kind: "source", label: "agent agent-0123456789abcdef0123456789abcdef" }), "a reply")
  assert.equal(waitTaskDisplayName({ kind: "source", label: "agent helper-b" }), "reply from helper-b")
  assert.equal(waitTaskDisplayName({ kind: "source", label: "an agent on worker-box" }), "an agent on worker-box")

  assert.equal(text(wire("source", `task ${peerTriple}`, ago(MIN))), "Waiting on: another agent (1 min)")
  assert.equal(text(wire("source", "an agent on worker-box", ago(MIN))), "Waiting on: an agent on worker-box (1 min)")
  assert.equal(liveActivityStep(readLiveness(wire("source", `task ${peerTriple}`, ago(MIN)))), "Waiting on another agent")
})
