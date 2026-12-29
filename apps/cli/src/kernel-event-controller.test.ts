// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"

import type { RuntimeNoticeRecord, TerminalOutputRecord, TranscriptEntry } from "./cli-types.js"
import { createKernelEventController } from "./kernel-event-controller.js"
import {
  EXTERNAL_PROVIDER_HISTORY_UPDATED_STATUS,
  EXTERNAL_PROVIDER_OBSERVED_SOURCE,
} from "@chariox/kernel-client/external-provider-observation"

function createDeps(overrides: Record<string, unknown> = {}) {
  const calls: string[] = []
  const notices: Array<{ message: string; tone: "default" | "warning" | undefined }> = []
  const paneEntries = new Map<string, TranscriptEntry[]>()

  const deps = {
    recordDaemonActivity: (source: string) => calls.push(`activity:${source}`),
    recordTurnActivity: (source: string) => calls.push(`turn-activity:${source}`),
    resolveTerminalRecordAgentId: (record: TerminalOutputRecord) => record.agent_id ?? null,
    setStreamingAgentId: (agentId: string) => calls.push(`streaming:${agentId}`),
    markAgentBusy: (agentId: string | null | undefined) => calls.push(`busy:${agentId ?? "null"}`),
    splitAgentResponseMode: () => false,
    visibleTranscriptAgentId: () => "agent-a",
    focusedAgentId: () => "agent-a",
    hasTrailingUserPrompt: () => false,
    currentAgentPaneEntries: (agentId: string) => paneEntries.get(agentId) ?? [],
    computeNextTurnId: () => 1,
    appendTranscriptEntryToAgentPane: (agentId: string, entry: Omit<TranscriptEntry, "id">) => {
      calls.push(`pane-entry:${agentId}:${entry.role}:${entry.text}`)
    },
    appendProviderChunkToAgentPane: (
      agentId: string,
      role: TranscriptEntry["role"],
      text: string,
      mergeKey?: string,
    ) => {
      calls.push(`pane-chunk:${agentId}:${role}:${text}:${mergeKey ?? ""}`)
    },
    appendToolUpdateToAgentPane: (agentId: string, text: string) => {
      calls.push(`pane-tool:${agentId}:${text}`)
    },
    setAgentActivityLabel: (agentId: string | null | undefined, label: string | null) => {
      calls.push(`agent-activity:${agentId ?? "null"}:${label ?? "null"}`)
    },
    agentActivityLabel: () => null,
    setProviderActivityLabel: (label: string | null) => calls.push(`provider-activity:${label ?? "null"}`),
    applyProviderActivity: (active: boolean) => calls.push(`provider-active:${active}`),
    syncVisibleActivityLabel: () => calls.push("sync-visible-activity"),
    getProviderActivityLabel: (text: string) => (text.includes("thinking") ? "Thinking" : null),
    shouldRenderProviderStatus: (text: string) => !text.includes("idle"),
    appendEntry: (entry: Omit<TranscriptEntry, "id">) => calls.push(`entry:${entry.role}:${entry.text}`),
    appendProviderChunk: (
      role: TranscriptEntry["role"],
      text: string,
      mergeKey?: string,
    ) => {
      calls.push(`chunk:${role}:${text}:${mergeKey ?? ""}`)
    },
    appendToolUpdate: (text: string) => calls.push(`tool:${text}`),
    appendProviderError: (text: string) => calls.push(`error:${text.trim()}`),
    syncVisibleTranscriptPreview: () => calls.push("sync-visible-preview"),
    appendAgentPanePreview: (agentId: string | null | undefined, line: string) => {
      calls.push(`preview:${agentId ?? "null"}:${line}`)
    },
    previewLineForTerminalRecord: (kind: TerminalOutputRecord["kind"], text: string) => `${kind}:${text.trim()}`,
    trimSingleTrailingNewline: (text: string) => text.replace(/\n$/, ""),
    setDaemonDisconnected: (value: boolean) => calls.push(`daemon-disconnected:${value}`),
    setStatusLine: (value: string) => calls.push(`status:${value}`),
    updateSessionChrome: () => calls.push("update-session-chrome"),
    appendNotice: (message: string, tone?: "default" | "warning") => {
      notices.push({ message, tone })
      calls.push(`notice:${message}:${tone ?? "default"}`)
    },
    connectedStatusLine: "Connected to the Chariox kernel.",
    isAttached: () => true,
    restartRoomListEventStream: () => calls.push("replace-event-binding"),
    onRoomListTransportClosed: () => calls.push("room-list-disconnected"),
    markAssistantMessageCompleted: (agentId: string | null | undefined) => calls.push(`completed:${agentId ?? "null"}`),
    ...overrides,
  }

  return { deps, calls, notices, paneEntries }
}

test("off-focus agent output updates the agent pane and preview without mutating the visible transcript", () => {
  const { deps, calls } = createDeps()
  const controller = createKernelEventController(deps as never)

  controller.processTerminalOutputRecord({
    timestamp_ms: 1,
    agent_id: "agent-b",
    kind: "provider_output",
    merge_key: "reply-1",
    bytes: [...Buffer.from("hello from b\n", "utf8")],
  })

  assert.deepEqual(calls, [
    "activity:terminal_record",
    "turn-activity:terminal_record",
    "streaming:agent-b",
    "busy:agent-b",
    "pane-chunk:agent-b:assistant:hello from b\n:reply-1",
    "preview:agent-b:provider_output:hello from b",
  ])
})

test("provider terminal bytes count only as daemon transport activity", () => {
  const { deps, calls } = createDeps()
  const controller = createKernelEventController(deps as never)

  controller.processTerminalOutputRecord({
    timestamp_ms: 1,
    agent_id: "agent-b",
    kind: "provider_terminal",
    bytes: [...Buffer.from("\u001b[2Jfullscreen redraw", "utf8")],
  })

  assert.deepEqual(calls, ["activity:terminal_record"])
})

test("unscoped terminal output records do not render into the visible transcript", () => {
  const { deps, calls } = createDeps()
  const controller = createKernelEventController(deps as never)

  controller.processTerminalOutputRecord({
    timestamp_ms: 1,
    agent_id: null,
    kind: "provider_output",
    merge_key: "reply-1",
    bytes: [...Buffer.from("ambiguous\n", "utf8")],
  })

  assert.deepEqual(calls, [
    "activity:terminal_record",
    "turn-activity:terminal_record",
  ])
})

test("visible ordinary provider status updates activity without appending transcript chunks", () => {
  const { deps, calls } = createDeps({
    resolveTerminalRecordAgentId: () => "agent-a",
  })
  const controller = createKernelEventController(deps as never)

  controller.processTerminalOutputRecord({
    timestamp_ms: 1,
    agent_id: "agent-a",
    kind: "provider_status",
    bytes: [...Buffer.from("OpenCode is thinking...", "utf8")],
  })

  assert.deepEqual(calls, [
    "activity:terminal_record",
    "turn-activity:terminal_record",
    "streaming:agent-a",
    "busy:agent-a",
    "agent-activity:agent-a:Thinking",
    "provider-activity:Thinking",
    "provider-active:true",
    "sync-visible-activity",
  ])
})

test("external provider history update status triggers pane refresh hook", () => {
  const { deps, calls } = createDeps({
    resolveTerminalRecordAgentId: () => "agent-a",
    handleExternalProviderHistoryUpdated: (agentId: string | null) => {
      calls.push(`external-history:${agentId ?? "null"}`)
    },
  })
  const controller = createKernelEventController(deps as never)

  controller.processTerminalOutputRecord({
    timestamp_ms: 1,
    agent_id: "agent-a",
    kind: "provider_status",
    source: EXTERNAL_PROVIDER_OBSERVED_SOURCE,
    bytes: [...Buffer.from(EXTERNAL_PROVIDER_HISTORY_UPDATED_STATUS, "utf8")],
  })

  assert.deepEqual(calls, [
    "activity:terminal_record",
    "turn-activity:terminal_record",
    "external-history:agent-a",
  ])
})

test("external provider history update status requires observed source", () => {
  const { deps, calls } = createDeps({
    resolveTerminalRecordAgentId: () => "agent-a",
    handleExternalProviderHistoryUpdated: (agentId: string | null) => {
      calls.push(`external-history:${agentId ?? "null"}`)
    },
  })
  const controller = createKernelEventController(deps as never)

  controller.processTerminalOutputRecord({
    timestamp_ms: 1,
    agent_id: "agent-a",
    kind: "provider_status",
    bytes: [...Buffer.from(EXTERNAL_PROVIDER_HISTORY_UPDATED_STATUS, "utf8")],
  })

  assert.deepEqual(calls, [
    "activity:terminal_record",
    "turn-activity:terminal_record",
    "streaming:agent-a",
    "busy:agent-a",
    "agent-activity:agent-a:null",
    "provider-activity:null",
    "provider-active:false",
  ])
})

test("passive external provider telemetry status is ignored by live terminal rendering", () => {
  const { deps, calls } = createDeps({
    resolveTerminalRecordAgentId: () => "agent-a",
  })
  const controller = createKernelEventController(deps as never)

  controller.processTerminalOutputRecord({
    timestamp_ms: 1,
    agent_id: "agent-a",
    kind: "provider_status",
    source: EXTERNAL_PROVIDER_OBSERVED_SOURCE,
    external_provider: "codex",
    external_provider_session_id: "thread-1",
    external_provider_turn_id: "token-count",
    external_observation: {
      settles_active_prompt: false,
      passive_telemetry: true,
    },
    bytes: [...Buffer.from("codex token_count\n{\"total_tokens\":42}", "utf8")],
  })

  assert.deepEqual(calls, [
    "activity:terminal_record",
    "turn-activity:terminal_record",
  ])
})

test("external observed provider status rendering uses shared observed policy", () => {
  const { deps, calls } = createDeps({
    resolveTerminalRecordAgentId: () => "agent-a",
    shouldRenderProviderStatus: () => false,
  })
  const controller = createKernelEventController(deps as never)

  controller.processTerminalOutputRecord({
    timestamp_ms: 1,
    agent_id: "agent-a",
    kind: "provider_status",
    source: EXTERNAL_PROVIDER_OBSERVED_SOURCE,
    external_provider: "opencode",
    external_provider_session_id: "thread-1",
    external_provider_turn_id: "reconnecting",
    external_observation: {
      settles_active_prompt: false,
      passive_telemetry: false,
    },
    bytes: [...Buffer.from("OpenCode status: reconnecting", "utf8")],
  })

  assert.deepEqual(calls, [
    "activity:terminal_record",
    "turn-activity:terminal_record",
    "streaming:agent-a",
    "busy:agent-a",
    "agent-activity:agent-a:null",
    "provider-activity:null",
    "provider-active:false",
    "chunk:status:OpenCode status: reconnecting:",
    "sync-visible-preview",
  ])
})

test("idle provider status is ignored so it cannot create local live turn state", () => {
  const { deps, calls } = createDeps({
    resolveTerminalRecordAgentId: () => "agent-a",
    agentActivityLabel: () => "Thinking",
  })
  const controller = createKernelEventController(deps as never)

  controller.processTerminalOutputRecord({
    timestamp_ms: 1,
    agent_id: "agent-a",
    kind: "provider_status",
    bytes: [...Buffer.from("OpenCode is idle.", "utf8")],
  })

  assert.deepEqual(calls, [
    "activity:terminal_record",
    "turn-activity:terminal_record",
  ])
})

test("runtime notices and transport lifecycle update the kernel connection state", () => {
  const { deps, calls, notices } = createDeps()
  const controller = createKernelEventController(deps as never)

  controller.applyRuntimeNotices([
    { notice_kind: "error", message: "provider resumed" },
    { notice_kind: "error", message: "worker switched" },
  ] satisfies RuntimeNoticeRecord[])
  controller.applyTransportClosed("connection lost")
  controller.applyTransportResumed()

  assert.deepEqual(calls, [
    "activity:kernel_runtime_notices",
    "notice:provider resumed:default",
    "notice:worker switched:default",
    "daemon-disconnected:true",
    "status:Reconnecting to the Chariox kernel…",
    "update-session-chrome",
    "daemon-disconnected:false",
    "activity:kernel_transport_resumed",
    "status:Connected to the Chariox kernel.",
    "update-session-chrome",
  ])
  assert.deepEqual(notices, [
    { message: "provider resumed", tone: undefined },
    { message: "worker switched", tone: undefined },
  ])
})

test("queued prompt lifecycle runtime notices stay out of transcript scrollback", () => {
  const { deps, calls, notices } = createDeps()
  const controller = createKernelEventController(deps as never)

  controller.applyRuntimeNotices([
    {
      notice_kind: "internal",
      message: "Attachment `attachment-4` queued prompt `prompt-7` for agent `agent-1`.",
    },
    {
      notice_kind: "internal",
      message: "Attachment `attachment-1` steered queued prompt `prompt-4` to agent `agent-1`.",
    },
    {
      notice_kind: "internal",
      message: "Attachment `attachment-1` cancelled queued prompt `prompt-5` for agent `agent-1`.",
    },
    {
      notice_kind: "internal",
      message: "Attachment `attachment-1` updated queued prompt `prompt-6` for agent `agent-1`.",
    },
    {
      notice_kind: "error",
      message: "Provider prompt dispatch failed: denied",
    },
  ] satisfies RuntimeNoticeRecord[])

  assert.deepEqual(calls, [
    "activity:kernel_runtime_notices",
    "notice:Provider prompt dispatch failed: denied:default",
  ])
  assert.deepEqual(notices, [
    { message: "Provider prompt dispatch failed: denied", tone: undefined },
  ])
})

test("assistant completion clears the agent completion state without relying on idle status", () => {
  const { deps, calls } = createDeps()
  const controller = createKernelEventController(deps as never)

  controller.applyAssistantMessageCompleted({
    agent_id: "agent-a",
  })

  assert.deepEqual(calls, [
    "activity:assistant_message_completed",
    "completed:agent-a",
  ])
})

test("duplicate trailing prompt echo is ignored for split-agent panes", () => {
  const { deps, calls } = createDeps({
    splitAgentResponseMode: () => true,
    resolveTerminalRecordAgentId: () => "agent-b",
    hasTrailingUserPrompt: () => true,
  })
  const controller = createKernelEventController(deps as never)

  controller.processTerminalOutputRecord({
    timestamp_ms: 1,
    agent_id: "agent-b",
    kind: "prompt_echo",
    bytes: [...Buffer.from("ship it\n", "utf8")],
  })

  assert.deepEqual(calls, [
    "activity:terminal_record",
    "turn-activity:terminal_record",
  ])
})

test("duplicate trailing steered prompt echo is ignored for visible transcript", () => {
  const trailingChecks: Array<{ agentId: string; text: string; promptId: string | null | undefined }> = []
  const { deps, calls } = createDeps({
    resolveTerminalRecordAgentId: () => "agent-a",
    hasTrailingUserPrompt: (agentId: string, text: string, promptId?: string | null) => {
      trailingChecks.push({ agentId, text, promptId })
      return promptId === "prompt-steered"
    },
  })
  const controller = createKernelEventController(deps as never)

  controller.processTerminalOutputRecord({
    timestamp_ms: 1,
    agent_id: "agent-a",
    kind: "prompt_echo",
    prompt_id: "prompt-steered",
    source_attachment_id: "attachment-2",
    bytes: [...Buffer.from("steer this\n", "utf8")],
  })

  assert.deepEqual(trailingChecks, [{
    agentId: "agent-a",
    text: "steer this\n",
    promptId: "prompt-steered",
  }])
  assert.deepEqual(calls, [
    "activity:terminal_record",
    "turn-activity:terminal_record",
  ])
})

test("visible prompt echo carries kernel prompt identity into transcript entry", () => {
  const appended: Array<Omit<TranscriptEntry, "id">> = []
  const { deps } = createDeps({
    resolveTerminalRecordAgentId: () => "agent-a",
    appendEntry: (entry: Omit<TranscriptEntry, "id">) => {
      appended.push(entry)
    },
  })
  const controller = createKernelEventController(deps as never)

  controller.processTerminalOutputRecord({
    timestamp_ms: 1,
    agent_id: "agent-a",
    prompt_id: "prompt-1",
    source_attachment_id: "attachment-1",
    kind: "prompt_echo",
    bytes: [...Buffer.from("ship it\n", "utf8")],
  })

  assert.equal(appended.length, 1)
  assert.equal(appended[0]?.role, "user")
  assert.equal(appended[0]?.text, "ship it")
  assert.equal(appended[0]?.promptId, "prompt-1")
  assert.equal(appended[0]?.sourceAttachmentId, "attachment-1")
})

test("visible cross-client steering echo stays inside the active turn", () => {
  const appended: Array<Omit<TranscriptEntry, "id">> = []
  const { deps } = createDeps({
    resolveTerminalRecordAgentId: () => "agent-a",
    appendEntry: (entry: Omit<TranscriptEntry, "id">) => {
      appended.push(entry)
    },
  })
  const controller = createKernelEventController(deps as never)

  controller.processTerminalOutputRecord({
    timestamp_ms: 1,
    agent_id: "agent-a",
    prompt_id: "prompt-steered",
    source_attachment_id: "attachment-2",
    kind: "prompt_echo",
    merge_key: "steering-prompt:prompt-steered",
    bytes: [...Buffer.from("steer this\n", "utf8")],
  })

  assert.equal(appended.length, 1)
  assert.equal(appended[0]?.role, "user")
  assert.equal(appended[0]?.text, "steer this")
  assert.equal(appended[0]?.turnTracking, "none")
  assert.equal(appended[0]?.promptId, "prompt-steered")
})

test("visible external observed output carries kernel observation metadata into transcript entries", () => {
  const chunks: Array<{
    role: TranscriptEntry["role"]
    text: string
    metadata?: Partial<TranscriptEntry>
  }> = []
  const { deps } = createDeps({
    resolveTerminalRecordAgentId: () => "agent-a",
    appendProviderChunk: (
      role: TranscriptEntry["role"],
      text: string,
      _mergeKey?: string,
      _sourceText?: string,
      metadata?: Partial<TranscriptEntry>,
    ) => {
      chunks.push(metadata === undefined ? { role, text } : { role, text, metadata })
    },
  })
  const controller = createKernelEventController(deps as never)

  controller.processTerminalOutputRecord({
    timestamp_ms: 1,
    agent_id: "agent-a",
    kind: "provider_output",
    merge_key: "external:codex:thread-1:item-1",
    source: EXTERNAL_PROVIDER_OBSERVED_SOURCE,
    external_provider: "codex",
    external_provider_session_id: "thread-1",
    external_provider_turn_id: "item-1",
    observed_at_ms: 1_234,
    external_observation: {
      settles_active_prompt: true,
      passive_telemetry: false,
    },
    bytes: [...Buffer.from("observed reply\n", "utf8")],
  })

  assert.equal(chunks.length, 1)
  assert.equal(chunks[0]?.role, "assistant")
  assert.equal(chunks[0]?.text, "observed reply\n")
  assert.deepEqual(chunks[0]?.metadata, {
    source: EXTERNAL_PROVIDER_OBSERVED_SOURCE,
    externalProvider: "codex",
    externalProviderSessionId: "thread-1",
    externalProviderTurnId: "item-1",
    observedAtMs: 1_234,
    externalObservation: {
      settles_active_prompt: true,
      passive_telemetry: false,
    },
  })
})

test("room-list transport notices preserve the inventory display", () => {
  const { deps, notices, calls } = createDeps({ isAttached: () => false })
  const controller = createKernelEventController(deps as never)
  controller.applyTransportClosed("kernel websocket closed (1005)")
  controller.applyTransportResumed()
  assert.deepEqual(notices, [])
  assert(calls.includes("daemon-disconnected:true"))
  assert(calls.includes("daemon-disconnected:false"))
  assert(calls.includes("room-list-disconnected"))
})

test("MP-08/MP-10/MP-11 room-list control loss replaces the event binding before resetting rows", () => {
  const order: string[] = []
  const {deps} = createDeps({isAttached:()=>false,
    restartRoomListEventStream:()=>order.push("replace-event-binding"),
    onRoomListTransportClosed:()=>order.push("reset-row-baseline"),
  })
  const controller = createKernelEventController(deps as never)
  controller.applyTransportClosed("control websocket closed")
  assert.deepEqual(order, ["replace-event-binding", "reset-row-baseline"])
})


test("MP-08/MP-10 connection recovery never writes into agent scrollback", () => {
  const { deps, calls, notices } = createDeps()
  const controller = createKernelEventController(deps as never)
  controller.applyTransportClosed("kernel websocket closed")
  assert.deepEqual(notices, [])
  assert(calls.includes("status:Reconnecting to the Chariox kernel…"))
  controller.applyTransportResumed()
  assert.deepEqual(notices, [])
})


test("MP-08/MP-10 generic resumed traffic cannot settle an in-flight session repair", () => {
  const { deps, calls } = createDeps({ sessionBindingRepairInFlight: () => true })
  const controller = createKernelEventController(deps as never)
  controller.applyTransportClosed("subscription failed")
  calls.length = 0
  controller.applyTransportResumed()
  assert.equal(calls.length, 0)
  controller.applyTransportResumed(true)
  assert(calls.includes("daemon-disconnected:false"))
  controller.disposeConnectionDisplay()
})

// MP-08/MP-10: a matching old attachment is not a live binding after a close.
test("binding recovery cannot reuse the subscription invalidated by transport loss", () => {
  let bindingReady = true
  const { deps, calls } = createDeps({
    currentSessionEventBindingReady: () => bindingReady,
    onAttachedTransportClosed: () => { bindingReady = false },
  })
  const controller = createKernelEventController(deps as never)
  controller.applyTransportClosed("event stream closed")
  controller.applyTransportResumed(true)
  assert.equal(bindingReady, false)
  assert.equal(calls.includes("daemon-disconnected:false"), false)
  bindingReady = true
  controller.applyTransportResumed(true)
  assert.equal(calls.includes("daemon-disconnected:false"), true)
  controller.disposeConnectionDisplay()
})

test("row325 broadcast runtime notice already hydrated from session outline is shown once", async () => {
  const { createHydratedNoticeDeduplicator } = await import("./runtime-notice-filter.js")
  const dedup = createHydratedNoticeDeduplicator()
  dedup.recordFromEntries([
    { role: "notice", text: "Chariox trusted /work/proj for Claude Code.", historyEntryIndex: 4 },
  ])
  const { deps, notices } = createDeps({
    consumeHydratedNotice: dedup.consume,
  })
  const controller = createKernelEventController(deps as never)
  controller.applyRuntimeNotices([
    { notice_kind: "error", message: "Chariox trusted /work/proj for Claude Code." },
    { notice_kind: "error", message: "Chariox trusted /work/proj for Claude Code." },
  ] satisfies RuntimeNoticeRecord[])
  assert.deepEqual(
    notices.map((n) => n.message),
    ["Chariox trusted /work/proj for Claude Code."],
  )

  // After initial catch-up finishes (or expires), a genuine future live notice with matching text is NOT suppressed.
  dedup.recordFromEntries([
    { role: "notice", text: "Permission changed to yolo by you.", historyEntryIndex: 9 },
  ])
  dedup.finishInitialCatchup()
  controller.applyRuntimeNotices([
    { notice_kind: "error", message: "Permission changed to yolo by you." },
  ] satisfies RuntimeNoticeRecord[])
  assert.deepEqual(
    notices.map((n) => n.message),
    ["Chariox trusted /work/proj for Claude Code.", "Permission changed to yolo by you."],
  )

  // Window expiry also stops suppressing future live notices even without an explicit poll drain.
  let clock = 1_000
  const timed = createHydratedNoticeDeduplicator({ windowMs: 5_000, now: () => clock })
  timed.recordFromEntries([
    { role: "notice", text: "Permission changed to yolo by you.", historyEntryIndex: 10 },
  ])
  clock = 7_000
  assert.equal(timed.consume("Permission changed to yolo by you."), false)

  // Event-stream path closes catch-up immediately after the first runtime_notices batch so a
  // second genuine notice with matching text within the 5s window is not suppressed.
  const streamDedup = createHydratedNoticeDeduplicator()
  streamDedup.recordFromEntries([
    { role: "notice", text: "Permission changed to yolo by you.", historyEntryIndex: 11 },
  ])
  const { deps: streamDeps, notices: streamNotices } = createDeps({
    consumeHydratedNotice: (message: string) => streamDedup.consume(message),
    finishHydratedNoticeCatchup: () => streamDedup.finishInitialCatchup(),
  })
  const streamController = createKernelEventController(streamDeps as never)
  streamController.applyRuntimeNotices([
    { notice_kind: "error", message: "Permission changed to yolo by you." },
  ] satisfies RuntimeNoticeRecord[])
  assert.equal(streamNotices.length, 0, "initial catch-up batch deduplicates hydrated notice")
  streamController.applyRuntimeNotices([
    { notice_kind: "error", message: "Permission changed to yolo by you." },
  ] satisfies RuntimeNoticeRecord[])
  assert.deepEqual(
    streamNotices.map((n) => n.message),
    ["Permission changed to yolo by you."],
    "subsequent live event-stream notice after catch-up is rendered",
  )
  streamController.disposeConnectionDisplay()

  controller.disposeConnectionDisplay()
})
