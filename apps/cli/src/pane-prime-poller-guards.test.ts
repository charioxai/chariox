import assert from "node:assert/strict"
import test from "node:test"

import type {
  AgentInstance,
  RuntimeSession,
  SessionHistoryOutline,
  TranscriptEntry,
} from "./cli-types.js"
import { createAgentPaneRefreshController } from "./agent-pane-refresh-controller.js"
import { createAgentPaneStoreController } from "./agent-pane-store-controller.js"
import { createAgentRuntimeProjectionController } from "./agent-runtime-projection-controller.js"
import { createAttachedSessionPrimeController } from "./attached-session-prime-controller.js"
import { createBackgroundPollerStartupController } from "./background-poller-startup-controller.js"

function makeAgent(id: string): AgentInstance {
  return {
    id,
    agent_ref: id,
    session_id: "session-1",
    alias: id,
    provider: "codex",
    model: "gpt-5",
    state: "Idle",
    is_processing: false,
    grid_row: 0,
    grid_col: 0,
    grid_row_span: 1,
    grid_col_span: 1,
    worktree_id: null,
    created_at_ms: 1,
    last_activity_at_ms: 1,
  }
}

function makeSession(agents: AgentInstance[]): RuntimeSession {
  return {
    id: "session-1",
    project_id: "project-default",
    alias: null,
    workspace_id: "ws-1",
    worktree_id: "/tmp",
    created_at_ms: 1,
    status: "active",
    active_provider_run_id: null,
    connected_cli_count: 0,
    active_prompt: null,
    queued_prompts: [],
    focused_agent_id: agents[0]?.id ?? null,
    agents,
    config_state: { version: 1, values: {} },
  }
}

test("agent pane refresh ignores stale earlier refresh results when a newer refresh finishes first", async () => {
  const session = makeSession([makeAgent("a")])
  let releaseFirst!: () => void
  const firstGate = new Promise<void>((resolve) => { releaseFirst = resolve })
  let call = 0
  let latestEntries: TranscriptEntry[] = []

  const controller = createAgentPaneRefreshController({
    getCurrentAgents: () => session.agents,
    getFocusedAgentId: () => "a",
    getCollapsedTurnIdsByAgent: () => ({}),
    currentAgentPaneEntries: () => [],
    splitAgentResponseMode: () => false,
    maxAgentsPerScreen: () => 2,
    loadHistoryPage: async () => {
      const currentCall = ++call
      if (currentCall === 1) {
        await firstGate
        return {
          entries: [{ id: 1, role: "assistant", text: "stale" }],
          nextCursor: null,
        }
      }
      return {
        entries: [{ id: 2, role: "assistant", text: "fresh" }],
        nextCursor: null,
      }
    },
    pruneAuxiliaryAgentPanes: () => {},
    setCollapsedTurnIdsByAgent: () => {},
    setAgentPanePreviews: () => {},
    setAgentPaneEntries: () => {},
    setNextHistoryCursor: () => {},
    applyCollapsedTurns: (entries) => entries,
    replaceTranscriptEntries: (entries) => { latestEntries = entries },
    applyResponseLayout: () => {},
    rebuildAuxiliaryAgentPane: () => {},
    isCurrentSession: () => true,
  })

  const first = controller.refresh(session)
  const second = controller.refresh(session)
  await second
  assert.deepEqual(latestEntries.map((e) => e.text), ["fresh"])

  releaseFirst()
  await first
  assert.deepEqual(latestEntries.map((e) => e.text), ["fresh"])
})

test("agent pane store and runtime projection controllers avoid prototype lookups for reserved agent ids", () => {
  let paneEntries: Record<string, TranscriptEntry[]> = {}
  let previews: Record<string, string> = {}
  const reconciled: Array<{ agentId: string; prevLen: number }> = []

  const store = createAgentPaneStoreController({
    isAttached: () => true,
    getVisibleTranscriptAgentId: () => "a",
    getVisibleTranscriptEntries: () => [],
    getPaneEntriesByAgent: () => paneEntries,
    updatePaneEntries: (updater) => { paneEntries = updater(paneEntries) },
    updatePanePreviews: (updater) => { previews = updater(previews) },
    getSessionAgents: () => [makeAgent("a"), makeAgent("toString")],
    getFocusedAgentId: () => "a",
    getMaxAgentsPerScreen: () => 2,
    splitAgentResponseMode: () => true,
    getPrimaryAgentId: () => "a",
    collapsedTurnIdsForAgent: () => [],
    replaceTranscriptEntries: () => {},
    reconcileMountedAuxiliaryTranscript: (agentId, prev) => {
      reconciled.push({ agentId, prevLen: prev.length })
    },
  })

  store.setAgentTranscriptEntries("toString", [{ id: 1, role: "assistant", text: "hi" }])
  assert.deepEqual(reconciled, [{ agentId: "toString", prevLen: 0 }])
  assert.equal(previews.toString, "Asst: hi")

  const projection = createAgentRuntimeProjectionController({
    getSession: () => makeSession([makeAgent("toString")]),
    getFocusedAgentId: () => "toString",
    getProviderRun: () => null,
    getVisibleTranscriptAgentId: () => "toString",
    getActiveToolLabels: () => [],
    getAgentPaneToolUpdates: () => null,
    getAgentPanePreviews: () => ({}),
    getAgentActivityLabels: () => ({}),
    updateAgentActivityLabels: () => {},
    getAgentBusyLatches: () => ({}),
    updateAgentBusyLatches: () => {},
    getSubmitting: () => false,
    getSubmittingAgentId: () => null,
    getStreamingAgentId: () => null,
  })
  assert.equal(projection.agentPanePreview("toString"), "")
  assert.equal(projection.agentActivityLabel("constructor"), null)
})

test("attached session prime controller handles malformed non-array outline payloads without throwing", async () => {
  let replacedCount = 0
  const controller = createAttachedSessionPrimeController({
    splitAgentResponseMode: () => false,
    maxAgentsPerScreen: () => 2,
    loadSessionHistoryOutline: async () => ({ agents: null, notices: null } as unknown as SessionHistoryOutline),
    setAgentPaneEntries: () => {},
    setAgentPanePreview: () => {},
    replaceTranscriptEntries: (entries) => {
      replacedCount += 1
      assert.deepEqual(entries, [])
    },
    setNextHistoryCursor: () => {},
  })

  await controller.prime(makeSession([makeAgent("a")]))
  assert.equal(replacedCount, 1)
})

test("background poller startup stop resets started state, prevents duplicate listener removal, and clamps NaN scrollTop", () => {
  const calls: string[] = []
  let lastScroll = -1
  const controller = createBackgroundPollerStartupController({
    ready: () => true,
    promptMounted: () => true,
    transcriptScrollTop: () => Number.NaN,
    setLastTranscriptScrollTop: (y) => { lastScroll = y },
    isAttached: () => true,
    rebuildTranscript: () => {},
    syncPromptPlaceholder: () => {},
    focusPrompt: () => {},
    blurPrompt: () => {},
    addResizeListener: () => calls.push("add-resize"),
    removeResizeListener: () => calls.push("remove-resize"),
    supportsKernelEventStream: () => true,
    syncKernelEventSubscription: () => {},
    pollOutput: () => {},
    pollNotices: () => {},
    pollSessionState: () => {},
    pollRoomEnvironmentActivity: () => {},
    startConnectionWatchdog: () => {},
    stopConnectionWatchdog: () => calls.push("watchdog-stop"),
    logViewDebug: () => {},
  })

  controller.ensureStarted()
  assert.equal(lastScroll, 0)
  assert.equal(controller.started(), true)

  controller.stop()
  controller.stop()
  assert.equal(controller.started(), false)
  assert.deepEqual(calls, ["add-resize", "watchdog-stop", "remove-resize", "watchdog-stop"])

  // Restarting after stop must work cleanly
  controller.ensureStarted()
  assert.equal(controller.started(), true)
  assert.equal(calls.filter((c) => c === "add-resize").length, 2)
})
