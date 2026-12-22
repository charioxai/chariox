import assert from "node:assert/strict"
import test from "node:test"

import type { RuntimeSession, WorkflowRun } from "./cli-types.js"
import { createKernelRestartRecoveryController } from "./kernel-restart-recovery-controller.js"
import { createKernelSessionUnavailableController } from "./kernel-session-unavailable-controller.js"
import { createConnectionHealthWatchdogController } from "./connection-health-watchdog-controller.js"
import { createKernelSessionSnapshotController } from "./kernel-session-snapshot-controller.js"
import { createFooterFlashController } from "./footer-flash-controller.js"

function makeRun(id: string, createdAtMs: number): WorkflowRun {
  return {
    id,
    workflow_id: "wf-1",
    endpoint_id: "ep-1",
    entry_node_id: "n-1",
    status: "Completed",
    invocation_prompt: null,
    active_node_run_id: null,
    node_runs: [],
    failure_events: [],
    messages: [],
    created_at_ms: createdAtMs,
    started_at_ms: null,
    completed_at_ms: null,
  }
}

function makeSession(id: string, workflowRuns: WorkflowRun[] = []): RuntimeSession {
  return {
    id,
    project_id: "project-default",
    alias: null,
    workspace_id: "ws-1",
    worktree_id: "/tmp",
    created_at_ms: 1,
    status: "active",
    active_provider_run_id: null,
    connected_cli_count: 1,
    agents: [],
    prompt_queue: [],
    active_prompt: null,
    workflows: [],
    workflow_runs: workflowRuns,
    workflow_schedules: [],
  } as unknown as RuntimeSession
}

test("kernel-restart-recovery-controller starts fresh recovery after Room switch and normalizes NaN delays", async () => {
  let currentSessionId = "session-1"
  let releaseFirst!: () => void
  const firstGate = new Promise<void>((resolve) => { releaseFirst = resolve })
  const recovered: string[] = []
  const sleepDelays: number[] = []
  let attempts = 0

  const controller = createKernelRestartRecoveryController({
    initialDelayMs: Number.NaN,
    maxDelayMs: Number.NaN,
    isClosing: () => false,
    isAttached: () => true,
    isDisconnected: () => true,
    getSessionId: () => currentSessionId,
    getSessionState: async (sid) => {
      if (sid === "session-1") await firstGate
      if (sid === "session-2" && attempts === 0) {
        attempts += 1
        throw new Error("transient")
      }
      return { id: sid }
    },
    resumeAttachedSession: async () => true,
    attachToSession: async (sid) => ({ id: `att-${sid}` }),
    projectSession: (s) => s,
    applyAttachment: () => {},
    applySession: () => {},
    resetKernelEventSubscription: () => {},
    syncKernelEventSubscription: async () => {},
    refreshAgentPanes: async () => {},
    clearLocalBusyStateForAuthoritativeIdle: () => {},
    onRecovered: () => recovered.push(currentSessionId),
    onAttemptFailed: () => {},
    sleep: async (ms) => { sleepDelays.push(ms) },
  })

  const first = controller.recover()
  currentSessionId = "session-2"
  const second = controller.recover()
  assert.notEqual(first, second)

  await second
  releaseFirst()
  await first

  assert.deepEqual(sleepDelays, [250])
  assert.deepEqual(recovered, ["session-2"])
  assert.equal(controller.isInFlight(), false)
})

test("kernel-session-unavailable-controller does not coalesce across Room switches or finish stale Room recovery", async () => {
  let currentSession = makeSession("session-1")
  let releaseFirst!: () => void
  const firstGate = new Promise<void>((resolve) => { releaseFirst = resolve })
  const recovered: string[] = []

  const controller = createKernelSessionUnavailableController({
    isAttached: () => true,
    getSession: () => currentSession,
    getProviderRun: () => null,
    getSessionState: async (sid) => {
      if (sid === "session-1") await firstGate
      return makeSession(sid)
    },
    attachToSession: async (sid) => ({ id: `att-${sid}` }),
    applyAttachment: () => {},
    projectSession: (s) => s,
    applySession: (s) => { currentSession = s },
    resetKernelEventSubscription: () => {},
    syncKernelEventSubscription: async () => {},
    refreshAgentPanes: async () => {},
    clearLocalBusyStateForAuthoritativeIdle: () => {},
    recordDaemonActivity: () => {},
    onRecovered: () => recovered.push(currentSession.id),
    onStateLookupFailed: () => {},
    isSessionUnavailableError: () => false,
    onTransientFailure: () => {},
    transitionToNoSession: async () => {},
  })

  const first = controller.handle("gone-1")
  currentSession = makeSession("session-2")
  const second = controller.handle("gone-2")
  assert.notEqual(first, second)

  await second
  releaseFirst()
  await first
  assert.deepEqual(recovered, ["session-2"])
})

test("connection-health-watchdog-controller resets silent counter even when onRecover throws and normalizes NaN timing", () => {
  let nowMs = 0
  let scheduledInterval = 0
  let recoverCalls = 0
  const controller = createConnectionHealthWatchdogController<number>({
    now: () => nowMs,
    intervalMs: Number.NaN,
    silenceWindowMs: 1_000,
    silentThreshold: 2,
    scheduleInterval: (_cb, ms) => {
      scheduledInterval = ms
      return 1
    },
    clearInterval: () => {},
    isClosing: () => false,
    isAttached: () => true,
    isWorking: () => true,
    onRecover: () => {
      recoverCalls += 1
      if (recoverCalls === 1) throw new Error("boom")
    },
  })

  controller.start()
  assert.equal(scheduledInterval, 1_000)

  nowMs = 2_000
  controller.check()
  assert.equal(recoverCalls, 0)
  assert.throws(() => controller.check(), /boom/)
  assert.equal(recoverCalls, 1)

  // Next single check must NOT immediately re-trigger because counter was reset before onRecover threw
  controller.check()
  assert.equal(recoverCalls, 1)
  controller.check()
  assert.equal(recoverCalls, 2)
})

test("kernel-session-snapshot-controller sorts observed terminal workflow runs deterministically with non-finite created_at_ms", async () => {
  const prev = makeSession("session-1", [
    makeRun("nan-run", Number.NaN),
    makeRun("older", 100),
    makeRun("newer", 500),
  ])
  let applied: RuntimeSession | null = null
  const controller = createKernelSessionSnapshotController({
    getSession: () => prev,
    getProviderRun: () => null,
    projectSession: (s) => s,
    shouldRefreshAgentPanesForSessionChange: () => false,
    applySessionState: (s) => { applied = s },
    sameProviderRun: (a, b) => a.id === b.id,
    logProviderRunDebug: () => {},
    setProviderRun: () => {},
    updateSessionChrome: () => {},
    supportsKernelEventStream: () => true,
    recoverProviderRun: () => {},
    refreshAgentPanes: async () => {},
  })

  await controller.apply(makeSession("session-1", []), null)
  assert.deepEqual(
    (applied as RuntimeSession | null)?.workflow_runs?.map((r) => r.id),
    ["newer", "older", "nan-run"],
  )
})

test("footer-flash-controller guards stale timer callbacks and normalizes NaN delayMs", () => {
  const scheduled: Array<{ fn: () => void; delay: number }> = []
  let visible: { message: string } | null = null
  const controller = createFooterFlashController<number>({
    delayMs: Number.NaN,
    scheduleTimer: (fn, delay) => {
      scheduled.push({ fn, delay })
      return scheduled.length
    },
    clearTimer: () => {},
    setFooterFlash: (flash) => { visible = flash },
    onFooterFlashChange: () => {},
  })

  controller.flash("first", "info")
  assert.equal(scheduled[0]?.delay, 0)
  controller.flash("second", "info")
  // Firing stale first timer must NOT clear "second"
  scheduled[0]?.fn()
  assert.equal((visible as { message: string } | null)?.message, "second")
  scheduled[1]?.fn()
  assert.equal(visible, null)
})
