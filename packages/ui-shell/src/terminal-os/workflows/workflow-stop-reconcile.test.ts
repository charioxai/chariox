// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import type { KernelLink } from "@chariox/terminal-domain"
import type { RuntimeSessionSummary, RuntimeWorkflowRunSummary } from "@chariox/kernel-transport/runtime-types"
import { resolveActiveWorkflowRun, WorkflowSessionStore } from "@chariox/terminal-domain/workflows"
import { recordedSessionStateReply } from "@chariox/terminal-domain/dist/kernel-wire/recorded-kernel-wire.fixture.js"
import { startWorkflowSession } from "../data/workflow-session.js"

function makeRun(id: string, status: string): RuntimeWorkflowRunSummary {
  return {
    id,
    workflow_id: "wf-1",
    endpoint_id: "ep-1",
    entry_node_id: "node-1",
    status,
    created_at_ms: 1000,
    node_runs: [],
  }
}

test("Row 1576: WorkflowSessionStore never reverts a terminal Stopped run back to Running on a stale event or history merge", () => {
  const store = new WorkflowSessionStore(() => [])
  store.applySessionState("room-1", {
    id: "room-1",
    workflows: [{ id: "wf-1", nodes: [], edges: [], endpoints: [] }],
    workflow_runs: [makeRun("run-1", "Running")],
  })
  assert.equal(store.applyWorkflowRun("room-1", makeRun("run-1", "Stopped")), "changed")
  assert.equal(store.applyWorkflowRun("room-1", makeRun("run-1", "Running")), "unchanged")
  assert.equal(store.applyWorkflowRun("room-1", makeRun("run-1", "Paused")), "unchanged")
  assert.equal(store.mergeWorkflowRunHistory("room-1", [makeRun("run-1", "Running")]), "unchanged")
  assert.equal(store.findRouteSession("room-1")?.workflow_runs?.[0]?.status, "Stopped")
})

test("Row 1576: CancelWorkflowRun settles the workflow bar to Idle and saves Stopped to remembered even when GetSessionState omits workflow_runs and no event arrives", async () => {
  const listeners = new Set<(event: Record<string, unknown>) => void>()
  let serverRunStatus = "Running"
  let listRunsCalls = 0
  const saved: RuntimeSessionSummary[] = []
  const link = {
    kernelId: "kernel-1",
    status: () => ({ state: "ready" }),
    onStatus: () => () => {},
    onEvent: (handler: (event: Record<string, unknown>) => void) => {
      listeners.add(handler)
      return () => { listeners.delete(handler) }
    },
    watchSession: async () => {},
    unwatchSession: async () => {},
    close: async () => {},
    send: async (request: Record<string, unknown>) => {
      if ("AttachToSession" in request) return { SessionAttached: { attachment: { id: "att-wf", session_id: "room-1" } } }
      if ("DetachFromSession" in request) return {}
      if ("GetSessionState" in request) {
        // Real kernel strips session.workflow_runs (without_room_workflow_details), while room_workflows reflects active runs.
        return recordedSessionStateReply({
          session: { id: "room-1", agents: [] },
          room_workflows: {
            revision: serverRunStatus === "Running" ? "rev-1" : "rev-2",
            workflows: [{
              workflow_id: "wf-1",
              state: serverRunStatus === "Running" ? "running" : "idle",
              runs: serverRunStatus === "Running" ? [{ run_id: "run-1", status: "Running" }] : [],
            }],
          },
        })
      }
      if ("ListWorkflows" in request) {
        return { WorkflowsListed: { workflows: [{ id: "wf-1", alias: "demo", nodes: [], edges: [], endpoints: [] }] } }
      }
      if ("ListWorkflowRuns" in request) {
        listRunsCalls += 1
        return { WorkflowRunsListed: { workflow_runs: [makeRun("run-1", serverRunStatus)] } }
      }
      if ("CancelWorkflowRun" in request) {
        serverRunStatus = "Stopped"
        // Real kernel archives the run out of session.workflow_runs and returns workflow_run: Stopped.
        return {
          WorkflowRunCancelled: {
            workflow_run: makeRun("run-1", "Stopped"),
            session: { id: "room-1", agents: [] },
          },
        }
      }
      return {}
    },
  } as unknown as KernelLink

  const session = startWorkflowSession(link, "room-1", undefined, {
    session: null,
    save: snapshot => { saved.push(snapshot) },
  })
  try {
    for (let i = 0; i < 40 && session.state.get().phase !== "ready"; i += 1) {
      await new Promise(resolve => setTimeout(resolve, 10))
    }
    assert.equal(session.state.get().phase, "ready")
    assert.equal(resolveActiveWorkflowRun("wf-1", session.state.get().session?.workflow_runs ?? [])?.status, "Running")

    // Press Stop once (no workflow_run_updated event emitted).
    await session.request({ CancelWorkflowRun: { session_id: "room-1", workflow_run_ref: "run-1" } })
    assert.equal(resolveActiveWorkflowRun("wf-1", session.state.get().session?.workflow_runs ?? []), null, "bar must settle to Idle after a single Stop")
    const lastSaved = saved.at(-1)
    assert.equal(resolveActiveWorkflowRun("wf-1", lastSaved?.workflow_runs ?? []), null, "remembered snapshot must persist Stopped so a page reload does not show Running")

    // Even if a stale Running workflow_run_updated arrives late from another attachment, bar stays Idle.
    for (const listener of listeners) {
      listener({ event: "workflow_run_updated", session_id: "room-1", workflow_run: makeRun("run-1", "Running") })
    }
    await new Promise(resolve => setTimeout(resolve, 20))
    assert.equal(resolveActiveWorkflowRun("wf-1", session.state.get().session?.workflow_runs ?? []), null, "late stale Running event must not re-activate Stopped run")

    // Also verify reconciliation when a stale Running run is present without a direct Cancel reply (e.g. missed event).
    const beforeRehydrateCalls = listRunsCalls
    const session2 = startWorkflowSession(link, "room-1", undefined, {
      session: {
        id: "room-1",
        workflows: [{ id: "wf-1", alias: "demo", nodes: [], edges: [], endpoints: [] }],
        workflow_runs: [makeRun("run-1", "Running")],
      },
      save: snapshot => { saved.push(snapshot) },
    })
    try {
      for (let i = 0; i < 40 && session2.state.get().phase !== "ready"; i += 1) {
        await new Promise(resolve => setTimeout(resolve, 10))
      }
      assert.ok(listRunsCalls > beforeRehydrateCalls)
      assert.equal(resolveActiveWorkflowRun("wf-1", session2.state.get().session?.workflow_runs ?? []), null, "reloaded session reconciles stale remembered Running run to Stopped")
    } finally {
      await session2.close()
    }
  } finally {
    await session.close()
  }
})

/** A machine that keeps one run and, like the kernel, sends no runs with the Room's state. */
function machineWithRun(first: string) {
  const listeners = new Set<(event: Record<string, unknown>) => void>()
  let status = first
  const ended = () => status === "Stopped"
  const link = {
    kernelId: "kernel-1",
    status: () => ({ state: "ready" }),
    onStatus: () => () => {},
    onEvent: (handler: (event: Record<string, unknown>) => void) => { listeners.add(handler); return () => { listeners.delete(handler) } },
    watchSession: async () => {},
    unwatchSession: async () => {},
    close: async () => {},
    send: async (request: Record<string, unknown>) => {
      if ("AttachToSession" in request) return { SessionAttached: { attachment: { id: "att-wf", session_id: "room-1" } } }
      if ("GetSessionState" in request) return recordedSessionStateReply({ session: { id: "room-1", agents: [] }, room_workflows: { revision: status, workflows: [{ workflow_id: "wf-1", runs: ended() ? [] : [{ run_id: "run-1", status }] }] } })
      if ("ListWorkflows" in request) return { WorkflowsListed: { workflows: [{ id: "wf-1", alias: "demo", nodes: [], edges: [], endpoints: [] }] } }
      if ("ListWorkflowRuns" in request) return { WorkflowRunsListed: { workflow_runs: [makeRun("run-1", status)] } }
      if ("ResumeWorkflowRun" in request) { status = "Waiting"; return { WorkflowRunResumed: { workflow_run: makeRun("run-1", status), session: { id: "room-1", agents: [] } } } }
      return {}
    },
  } as unknown as KernelLink
  const move = (next: string) => {
    status = next
    for (const listener of listeners) listener({ event: "workflow_run_updated", session_id: "room-1", workflow_run: makeRun("run-1", next) })
  }
  return { link, move }
}

const settled = async (read: () => boolean) => { for (let i = 0; i < 60 && !read(); i += 1) await new Promise(resolve => setTimeout(resolve, 10)) }

for (const [how, resume] of [
  ["from this view", "request"],
  ["by someone else", "event"],
] as const) test(`a stopped run resumed ${how} is active again and can be stopped`, async () => {
  const { link, move } = machineWithRun("Stopped")
  const session = startWorkflowSession(link, "room-1")
  const active = () => resolveActiveWorkflowRun("wf-1", session.state.get().session?.workflow_runs ?? [])?.status
  try {
    await settled(() => session.state.get().phase === "ready")
    assert.equal(active(), undefined)
    if (resume === "request") {
      await session.request({ ResumeWorkflowRun: { session_id: "room-1", workflow_run_ref: "run-1" } })
      assert.equal(active(), "Waiting")
    }
    move("Running")
    await settled(() => active() === "Running")
    assert.equal(active(), "Running")
  } finally { await session.close() }
})

test("a page reopened with a remembered Stopped copy shows the run that was resumed meanwhile", async () => {
  const { link } = machineWithRun("Running")
  const session = startWorkflowSession(link, "room-1", undefined, {
    session: { id: "room-1", workflows: [{ id: "wf-1", alias: "demo", nodes: [], edges: [], endpoints: [] }], workflow_runs: [makeRun("run-1", "Stopped")] },
    save: () => {},
  })
  try {
    await settled(() => session.state.get().phase === "ready")
    assert.equal(resolveActiveWorkflowRun("wf-1", session.state.get().session?.workflow_runs ?? [])?.status, "Running")
  } finally { await session.close() }
})

test("row 2335: recoverable lock/unlock keeps workflow attachment and avoids redundant attaches and workflow lists", async () => {
  const listeners = new Set<(event: Record<string, unknown>) => void>()
  const counts: Record<string, number> = {}
  let revision = "rev-1"
  let roomPhase: "loading" | "ready" | "offline" = "ready"
  const roomSubs = new Set<() => void>()
  const bump = (kind: string) => { counts[kind] = (counts[kind] ?? 0) + 1 }
  const stateReply = () => recordedSessionStateReply({
    session: { id: "room-1", agents: [] },
    room_workflows: { revision, workflows: [{ workflow_id: "wf-1", runs: [] }] },
  })
  const link = {
    kernelId: "kernel-1",
    status: () => ({ state: "ready" }),
    onStatus: () => () => {},
    onEvent: (handler: (event: Record<string, unknown>) => void) => { listeners.add(handler); return () => { listeners.delete(handler) } },
    watchSession: async () => {},
    unwatchSession: async () => {},
    close: async () => {},
    send: async (request: Record<string, unknown>) => {
      const kind = Object.keys(request)[0]!
      bump(kind)
      if (kind === "AttachToSession") return { SessionAttached: { attachment: { id: `att-wf-${counts.AttachToSession}`, session_id: "room-1" } } }
      if (kind === "DetachFromSession") return {}
      if (kind === "GetSessionState") return stateReply()
      if (kind === "ListWorkflows") return { WorkflowsListed: { workflows: [{ id: "wf-1", alias: "demo", nodes: [], edges: [], endpoints: [] }] } }
      if (kind === "ListWorkflowRuns") return { WorkflowRunsListed: { workflow_runs: [] } }
      return {}
    },
  } as unknown as KernelLink
  const room = {
    state: {
      get: () => ({ phase: roomPhase }) as never,
      subscribe: (fn: () => void) => { roomSubs.add(fn); return () => { roomSubs.delete(fn) } },
    },
    sessionState: async () => stateReply(),
  }
  const session = startWorkflowSession(link, "room-1", room)
  try {
    await settled(() => session.state.get().phase === "ready")
    const before = { ...counts }

    // Lock: recoverable transport_closed must NOT send RPCs while locked.
    roomPhase = "offline"
    for (const sub of roomSubs) sub()
    for (const listener of [...listeners]) listener({ event: "transport_closed", session_id: "room-1", recoverable: true })
    await new Promise(resolve => setTimeout(resolve, 25))
    assert.deepEqual(counts, before, "locking must send zero workflow RPCs")

    // Unlock: transport_resumed + transport_reconnect_completed + room ready must keep attachment and skip unchanged lists.
    for (const listener of [...listeners]) {
      listener({ event: "transport_resumed", session_id: "room-1", resumed_from_event_id: 3, source: "client_reconnect" })
      listener({ event: "transport_reconnect_completed", session_id: "room-1" })
    }
    roomPhase = "ready"
    for (const sub of roomSubs) sub()
    await new Promise(resolve => setTimeout(resolve, 35))
    assert.equal(counts.AttachToSession ?? 0, before.AttachToSession ?? 0, "recoverable unlock keeps existing workflow attachment")
    assert.equal(counts.DetachFromSession ?? 0, 0, "recoverable unlock does not detach workflow attachment")
    assert.equal(counts.ListWorkflows ?? 0, before.ListWorkflows ?? 0, "unchanged revision does not re-list workflows")
    assert.equal(counts.ListWorkflowRuns ?? 0, before.ListWorkflowRuns ?? 0, "unchanged runs do not re-list workflow runs")

    // Counter-check: if a workflow changed while locked, unlock picks up the new revision.
    revision = "rev-2"
    for (const listener of [...listeners]) listener({ event: "transport_resumed", session_id: "room-1", resumed_from_event_id: 4, source: "client_reconnect" })
    await settled(() => (counts.ListWorkflows ?? 0) === (before.ListWorkflows ?? 0) + 1)
    assert.equal(counts.ListWorkflows, (before.ListWorkflows ?? 0) + 1, "changed workflow revision refreshes ListWorkflows")

    // Counter-check: an unrecoverable transport_closed renews the attachment.
    for (const listener of [...listeners]) listener({ event: "transport_closed", session_id: "room-1", recoverable: false })
    await settled(() => (counts.AttachToSession ?? 0) === (before.AttachToSession ?? 0) + 1)
    assert.equal(counts.AttachToSession, (before.AttachToSession ?? 0) + 1, "unrecoverable close creates a fresh workflow attachment")
  } finally { await session.close() }
})

test("row 2335: workflow-session hydrates ListWorkflowRuns when a new active run appears or on replay_gap and cursorless resume", async () => {
  const listeners = new Set<(event: Record<string, unknown>) => void>()
  let listRunsCalls = 0
  let activeRuns: Array<{ run_id: string; status: string }> = []
  let runHistory: RuntimeWorkflowRunSummary[] = []
  const link = {
    kernelId: "kernel-1",
    status: () => ({ state: "ready" }),
    onStatus: () => () => {},
    onEvent: (handler: (event: Record<string, unknown>) => void) => { listeners.add(handler); return () => { listeners.delete(handler) } },
    watchSession: async () => {},
    unwatchSession: async () => {},
    close: async () => {},
    send: async (request: Record<string, unknown>) => {
      if ("AttachToSession" in request) return { SessionAttached: { attachment: { id: "att-wf", session_id: "room-1" } } }
      if ("GetSessionState" in request) {
        return recordedSessionStateReply({
          session: { id: "room-1", agents: [] },
          room_workflows: { revision: "rev-1", workflows: [{ workflow_id: "wf-1", runs: activeRuns }] },
        })
      }
      if ("ListWorkflows" in request) return { WorkflowsListed: { workflows: [{ id: "wf-1", alias: "demo", nodes: [], edges: [], endpoints: [] }] } }
      if ("ListWorkflowRuns" in request) {
        listRunsCalls += 1
        return { WorkflowRunsListed: { workflow_runs: runHistory } }
      }
      return {}
    },
  } as unknown as KernelLink
  const session = startWorkflowSession(link, "room-1")
  try {
    await settled(() => session.state.get().phase === "ready")
    const afterBoot = listRunsCalls

    // 1. A new active run starts while locked (absent from currentRuns): cursor-resumed unlock must hydrate ListWorkflowRuns.
    activeRuns = [{ run_id: "run-new", status: "Running" }]
    runHistory = [makeRun("run-new", "Running")]
    for (const listener of [...listeners]) listener({ event: "transport_resumed", session_id: "room-1", resumed_from_event_id: 5, source: "client_reconnect" })
    await settled(() => listRunsCalls === afterBoot + 1)
    assert.equal(listRunsCalls, afterBoot + 1, "new active run missing from currentRuns must trigger ListWorkflowRuns")

    // 2. replay_gap forces run-history hydration even when activeRuns is unchanged.
    for (const listener of [...listeners]) listener({ event: "replay_gap", session_id: "room-1" })
    await settled(() => listRunsCalls === afterBoot + 2)
    assert.equal(listRunsCalls, afterBoot + 2, "replay_gap must hydrate ListWorkflowRuns")

    // 3. Cursorless transport_resumed (resumed_from_event_id: null) also forces run-history hydration.
    for (const listener of [...listeners]) listener({ event: "transport_resumed", session_id: "room-1", resumed_from_event_id: null })
    await settled(() => listRunsCalls === afterBoot + 3)
    assert.equal(listRunsCalls, afterBoot + 3, "cursorless transport_resumed must hydrate ListWorkflowRuns")
  } finally { await session.close() }
})
