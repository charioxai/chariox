import assert from "node:assert/strict"
import test from "node:test"

import type { RuntimeSession, SessionHistoryBlobContent, TranscriptEntry } from "./cli-types.js"
import { createAgentPaneTranscriptInteractionController } from "./agent-pane-transcript-interaction-controller.js"
import {
  createAgentPaneTranscriptRenderController,
  type AgentPaneTranscriptChild,
} from "./agent-pane-transcript-render-controller.js"
import { createAgentPaneTranscriptStreamController } from "./agent-pane-transcript-stream-controller.js"
import { createAssistantMessageCompletionController } from "./assistant-message-completion-controller.js"
import { createAuthoritativeIdleController } from "./authoritative-idle-controller.js"

test("transcript interaction controller deduplicates concurrent blob loads and skips stale commits after transcript swap", async () => {
  let entries: TranscriptEntry[] = [{
    id: 1,
    role: "tool",
    text: "placeholder",
    blobCollapsible: true,
    blobCollapsed: true,
    historyBlobId: "blob-1",
    historyBlobAgentId: "a1",
    historyBlobLoaded: false,
  }]
  let loads = 0
  let commits = 0
  let resolveLoad!: (content: SessionHistoryBlobContent) => void
  const loadPromise = new Promise<SessionHistoryBlobContent>((resolve) => { resolveLoad = resolve })

  const controller = createAgentPaneTranscriptInteractionController({
    currentAgentPaneEntries: () => entries,
    collapsedTurnIdsForAgent: () => [],
    setExpandedTurnState: () => {},
    commitAgentPaneEntries: (_agentId, next) => {
      commits += 1
      entries = next
    },
    reconcileMountedAuxiliaryTranscript: () => {},
    retainPromptFocus: () => {},
    loadHistoryBlobContent: async () => {
      loads += 1
      return loadPromise
    },
  })

  // Non-finite ids must noop
  controller.toggleTurn("a1", Number.NaN)
  controller.toggleBlob("a1", Number.NaN, false)
  assert.equal(commits, 0)

  // Rapid duplicate toggleBlob starts only one IPC load
  controller.toggleBlob("a1", 1, false)
  controller.toggleBlob("a1", 1, false)
  assert.equal(loads, 1)
  assert.equal(commits, 1)

  // Replace transcript before load resolves (e.g. Room switch) — stale commit must be skipped
  entries = [{ id: 99, role: "assistant", text: "other room" }]
  resolveLoad({
    blob_id: "blob-1",
    entries: [],
  })
  await new Promise((resolve) => setTimeout(resolve, 0))
  assert.equal(commits, 1)
  assert.equal(entries[0]?.id, 99)
})

test("transcript render controller replaces duplicate entry renderables without leaking and destroys children on clearAll", () => {
  const destroyed: string[] = []
  const makeChild = (id: string): AgentPaneTranscriptChild => ({
    id,
    destroyRecursively: () => { destroyed.push(id) },
  })
  const children: AgentPaneTranscriptChild[] = []
  const scrollbox = {
    scrollTop: 0,
    scrollLeft: 0,
    scrollHeight: 0,
    height: 0,
    getChildren: () => children,
    add: (child: AgentPaneTranscriptChild) => { children.push(child) },
    remove: (id: string) => {
      const idx = children.findIndex((c) => c.id === id)
      if (idx >= 0) children.splice(idx, 1)
    },
    scrollTo: () => {},
    requestRender: () => {},
  }
  let seq = 0
  const scrollboxes = new Map([["a1", scrollbox]])
  const entryRenderables = new Map<string, Map<number, { entry: TranscriptEntry; wrapper: AgentPaneTranscriptChild; update: (e: TranscriptEntry) => void }>>()
  const emptyRenderables = new Map<string, AgentPaneTranscriptChild>([["orphan", makeChild("orphan-empty")]])
  const toolStates = new Map<string, Map<string, unknown>>()

  const controller = createAgentPaneTranscriptRenderController({
    scrollboxes,
    entryRenderables,
    emptyRenderables,
    toolStates,
    paneEntries: () => [],
    buildEmptyRenderable: () => makeChild(`empty-${++seq}`),
    buildEntryRenderable: (_agentId, entry) => ({
      entry,
      wrapper: makeChild(`entry-${entry.id}-${++seq}`),
      update: () => {},
    }),
    renderMode: (entry) => entry.role,
    requestRenderable: () => {},
    clampScrollTop: (y) => y,
    activeAgentIdsForSession: () => [],
  })

  controller.mountEntry("a1", { id: 1, role: "assistant", text: "first" })
  controller.mountEntry("a1", { id: 1, role: "assistant", text: "second" })
  assert.equal(children.length, 1)
  assert.deepEqual(destroyed, ["entry-1-1"])

  controller.clearAll()
  assert.equal(children.length, 0)
  assert.equal(destroyed.includes("entry-1-2"), true)
  assert.equal(destroyed.includes("orphan-empty"), true)
})

test("transcript stream, assistant completion, and authoritative idle controllers guard malformed inputs", () => {
  let streamCommits = 0
  const streamController = createAgentPaneTranscriptStreamController({
    currentAgentPaneEntries: () => null as unknown as TranscriptEntry[],
    trimLiveAgentPaneEntries: (_agentId, entries) => entries,
    setAgentTranscriptEntries: () => { streamCommits += 1 },
    commitStreamingAgentPaneEntry: () => { streamCommits += 1 },
    toolStateForAgent: () => new Map(),
  })
  streamController.appendProviderChunk("a1", "assistant", null as unknown as string)
  streamController.appendToolUpdate("a1", undefined as unknown as string)
  assert.equal(streamCommits, 0)

  let clearedAgent: string | null | undefined = "unset"
  const completionController = createAssistantMessageCompletionController({
    entries: () => null as unknown as TranscriptEntry[],
    visibleTranscriptAgentId: () => "a1",
    splitAgentResponseMode: () => false,
    currentAgentPaneEntries: () => null as unknown as TranscriptEntry[],
    collapsedTurnIdsForAgent: () => [],
    setCollapsedTurnIdsForAgent: () => {},
    setEntries: () => {},
    setEntryCounter: () => {},
    persistVisibleTranscriptEntries: () => {},
    reconcileMountedTranscript: () => {},
    setAgentTranscriptEntries: () => {},
    clearAgentBusy: (agentId) => { clearedAgent = agentId },
    confirmTurnCompletion: () => {},
    maybeScheduleConfirmedTurnCompletion: () => {},
  })
  completionController.markCompleted("")
  assert.equal(clearedAgent, "a1")

  const idleController = createAuthoritativeIdleController({
    batchUpdate: (cb) => cb(),
    resetTurnCompletion: () => {},
    clearActiveToolLabels: () => {},
    setAgentActivityLabels: () => {},
    setStreamingAgentId: () => {},
    setSubmitting: () => {},
    clearSubmittingAgentId: () => {},
    resetPromptStop: () => {},
    setAgentBusyLatches: () => {},
    setProviderActivityLabel: () => {},
    setActiveStatusLabel: () => {},
    setWorking: () => {},
    getStatusLine: () => "",
    setStatusLine: () => {},
    renderSessionChromeBoundary: () => {},
  })
  assert.equal(idleController.clear(null as unknown as RuntimeSession), false)
})
