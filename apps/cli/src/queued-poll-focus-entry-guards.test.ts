import assert from "node:assert/strict"
import test from "node:test"
import { createStore } from "solid-js/store"

import type { RuntimeProviderRun, RuntimeSession, TranscriptEntry } from "./cli-types.js"
import { createCliQueuedPromptController } from "./cli-queued-prompt-controller.js"
import { createCliPollingController } from "./cli-polling-controller.js"
import { createAgentFocusTransitionController } from "./agent-focus-transition-controller.js"
import { createAgentPaneTranscriptEntryController } from "./agent-pane-transcript-entry-controller.js"
import { createAgentPaneRuntimeStoreController } from "./agent-pane-runtime-store-controller.js"

function makeProviderRun(id: string, state: RuntimeProviderRun["state"] = "Running"): RuntimeProviderRun {
  return {
    id,
    session_id: "session-1",
    agent_instance_id: "agent-1",
    adapter_key: "codex",
    provider: "codex",
    account_profile: "default",
    model: "gpt-5",
    variant: null,
    usage_tokens_total: null,
    state,
  }
}

function makeSession(id = "session-1", activeProviderRunId: string | null = null): RuntimeSession {
  return {
    id,
    project_id: "project-default",
    alias: null,
    workspace_id: "ws-1",
    worktree_id: "/tmp",
    created_at_ms: 1,
    status: "active",
    active_provider_run_id: activeProviderRunId,
    connected_cli_count: 1,
    agents: [],
    prompt_queue: [],
    active_prompt: null,
    workflows: [],
    workflow_runs: [],
    workflow_schedules: [],
  } as unknown as RuntimeSession
}

test("cli-queued-prompt-controller restores steer/cancel capability on IPC error, deduplicates in-flight actions, and skips stale Room switches", async () => {
  let currentSessionId = "session-1"
  let sendCount = 0
  let rejectSend!: (err: Error) => void
  let visible: TranscriptEntry[] = [{
    id: 1,
    role: "user",
    text: "queued work",
    queuedPrompt: {
      promptId: "q-1",
      agentId: "agent-1",
      status: "queued",
      attachmentCount: 0,
      steerDisabled: false,
      canSteer: true,
      canCancel: true,
      steerDisabledReason: null,
      cancelDisabledReason: null,
    },
  }]
  const [panes, setPanes] = createStore<Record<string, TranscriptEntry[]>>({ "agent-1": [...visible] })
  const footers: string[] = []
  const steered: string[] = []

  const controller = createCliQueuedPromptController({
    client: {
      send: async () => {
        sendCount += 1
        return new Promise((_resolve, reject) => { rejectSend = reject })
      },
    },
    sessionState: () => makeSession(currentSessionId),
    attachmentState: () => ({ id: "att-1" }),
    agentPaneEntries: () => panes,
    setAgentPaneEntries: setPanes,
    setAgentPanePreviews: () => {},
    visibleTranscriptAgentId: () => "agent-1",
    transcriptEntryProjectionController: { renderableEntries: () => visible },
    currentAgentPaneEntries: () => panes["agent-1"] ?? [],
    replaceTranscriptEntries: (next: TranscriptEntry[]) => { visible = next },
    setAgentTranscriptEntries: (agentId: string, next: TranscriptEntry[]) => { setPanes(agentId, next) },
    renderAgentInteractions: () => {},
    applyResponseLayout: () => {},
    appendSteeredPrompt: (text: string) => steered.push(text),
    applySessionState: () => {},
    flashFooter: (message: string) => footers.push(message),
    formatError: (err: unknown) => (err instanceof Error ? err.message : String(err)),
    updateSessionChrome: () => {},
  })

  // Rapid double-press only sends one IPC request
  controller.handleQueuedPromptAction(visible[0]!, "steer")
  controller.handleQueuedPromptAction(visible[0]!, "steer")
  assert.equal(sendCount, 1)

  // Allow pendingLayout timer to mark entry steering, then fail the IPC
  await new Promise((resolve) => setTimeout(resolve, 10))
  assert.equal(visible[0]?.queuedPrompt?.status, "steering")
  rejectSend(new Error("transient timeout"))
  await new Promise((resolve) => setTimeout(resolve, 10))

  // Entry must roll back to queued with canSteer/canCancel restored so user can retry
  assert.equal(visible[0]?.queuedPrompt?.status, "queued")
  assert.equal(visible[0]?.queuedPrompt?.canSteer, true)
  assert.equal(visible[0]?.queuedPrompt?.canCancel, true)
  assert.equal(visible[0]?.queuedPrompt?.steerDisabledReason, null)
  assert.equal(footers.at(-1), "transient timeout")

  // Cross-Room switch during in-flight steer must not append steered prompt or flash error in new Room
  let resolveSecond!: (value: unknown) => void
  const controller2 = createCliQueuedPromptController({
    client: { send: async () => new Promise((resolve) => { resolveSecond = resolve }) },
    sessionState: () => makeSession(currentSessionId),
    attachmentState: () => ({ id: "att-1" }),
    agentPaneEntries: () => panes,
    setAgentPaneEntries: setPanes,
    setAgentPanePreviews: () => {},
    visibleTranscriptAgentId: () => "agent-1",
    transcriptEntryProjectionController: { renderableEntries: () => visible },
    currentAgentPaneEntries: () => panes["agent-1"] ?? [],
    replaceTranscriptEntries: (next: TranscriptEntry[]) => { visible = next },
    setAgentTranscriptEntries: (agentId: string, next: TranscriptEntry[]) => { setPanes(agentId, next) },
    renderAgentInteractions: () => {},
    applyResponseLayout: () => {},
    appendSteeredPrompt: (text: string) => steered.push(text),
    applySessionState: () => {},
    flashFooter: (message: string) => footers.push(message),
    formatError: String,
    updateSessionChrome: () => {},
  })
  controller2.handleQueuedPromptAction(visible[0]!, "steer")
  currentSessionId = "session-2"
  resolveSecond({ PromptSteered: { prompt: { id: "steered-1" } } })
  await new Promise((resolve) => setTimeout(resolve, 10))
  assert.deepEqual(steered, [])
})

test("cli-polling-controller preserves newer live provider-run updates during deferred session poll fetch", async () => {
  let providerRun: RuntimeProviderRun | null = makeProviderRun("run-1", "Running")
  let resolveFetch!: (run: RuntimeProviderRun | null) => void
  let fetchStarted!: () => void
  const fetchStartedPromise = new Promise<void>((resolve) => { fetchStarted = resolve })
  const fetchPromise = new Promise<RuntimeProviderRun | null>((resolve) => { resolveFetch = resolve })
  const setRuns: Array<RuntimeProviderRun | null> = []

  const controller = createCliPollingController({
    runPollingLoop: async ({ task }) => { await task() },
    isClosing: () => false,
    formatError: String,
    isSessionUnavailableError: () => false,
    getPollRecoveryDecision: () => ({ retry: true, delayMs: 1, message: "retry" }),
    onSessionUnavailable: () => {},
    onMarkRecovered: () => {},
    onMarkDegraded: () => {},
    onFatalError: () => {},
    sleep: async () => {},
    isAttached: () => true,
    getAttachment: () => ({ id: "att-1" } as never),
    getSession: () => makeSession("session-1", "run-1"),
    workflowScreenActive: () => false,
    rebuildTranscript: () => {},
    getProviderRun: () => providerRun,
    setProviderRun: (run) => {
      setRuns.push(run)
      providerRun = run
    },
    updateSessionChrome: () => {},
    recordDaemonActivity: () => {},
    queueTerminalOutputRecords: () => {},
    pumpTerminalOutput: async () => [],
    pollRuntimeNotices: async () => [],
    synchronizeRoomEnvironmentActivity: async () => {},
    appendNotice: () => {},
    getSessionState: async () => makeSession("session-1", "run-1"),
    projectSession: (session) => session,
    shouldRefreshAgentPanesForSessionChange: () => false,
    applySessionState: () => {},
    refreshAgentPanes: async () => {},
    tryGetProviderRun: async () => {
      fetchStarted()
      return fetchPromise
    },
    sameProviderRun: (a, b) => a.id === b.id && a.state === b.state,
    logProviderRunDebug: () => {},
    recoverProviderRun: () => {},
  })

  const pollPromise = controller.pollSessionState()
  await fetchStartedPromise

  // Live provider_run_changed marks run-1 Ended while poll's tryGetProviderRun is in flight
  providerRun = makeProviderRun("run-1", "Ended")
  resolveFetch(makeProviderRun("run-1", "Running"))
  await pollPromise

  assert.deepEqual(setRuns, [])
  assert.equal(providerRun?.state, "Ended")
})

test("agent-focus-transition-controller tracks overlapping transitions without clearing hasPending early", async () => {
  const controller = createAgentFocusTransitionController()
  let finishLong!: () => void
  let finishShort!: () => void
  const longP = controller.track(() => new Promise<void>((resolve) => { finishLong = resolve }))
  const shortP = controller.track(() => new Promise<void>((resolve) => { finishShort = resolve }))

  assert.equal(controller.hasPending(), true)
  finishShort()
  await shortP
  // Long transition is still running, so hasPending must remain true
  assert.equal(controller.hasPending(), true)

  let waitResolved = false
  const waitP = controller.wait().then(() => { waitResolved = true })
  await Promise.resolve()
  assert.equal(waitResolved, false)

  finishLong()
  await longP
  await waitP
  assert.equal(waitResolved, true)
  assert.equal(controller.hasPending(), false)
})

test("agent-pane-transcript-entry-controller and runtime-store-controller guard prototype keys, non-string lines, and invalid auxiliary indices", () => {
  let previews: Record<string, string> = {}
  const entryController = createAgentPaneTranscriptEntryController({
    currentAgentPaneEntries: () => null as unknown as TranscriptEntry[],
    visibleTranscriptAgentId: () => "toString",
    visibleTranscriptEntries: () => null as unknown as TranscriptEntry[],
    collapsedTurnIdsForAgent: () => [],
    setAgentPanePreview: (id, text) => { previews[id] = text },
    updateAgentPanePreviews: (updater) => { previews = updater(previews) },
    trimLiveAgentPaneEntries: (_id, entries) => entries,
    setAgentTranscriptEntries: () => {},
  })
  entryController.appendPreview("toString", "hello world")
  assert.equal(previews["toString"], "hello world")
  entryController.appendPreview("toString", undefined as unknown as string)
  assert.equal(previews["toString"], "hello world")
  assert.equal(entryController.hasTrailingUserPrompt("toString", "hello"), false)

  const store = createAgentPaneRuntimeStoreController<string, string, string, string>()
  store.setCurrentAuxiliaryAgentId(-1, "bad")
  store.setCurrentAuxiliaryAgentId(Number.NaN, "bad")
  store.setCurrentAuxiliaryAgentId(0, "agent-1")
  assert.equal(store.getCurrentAuxiliaryAgentId(-1), null)
  assert.equal(store.getCurrentAuxiliaryAgentId(Number.NaN), null)
  assert.equal(store.getCurrentAuxiliaryAgentId(0), "agent-1")
})
