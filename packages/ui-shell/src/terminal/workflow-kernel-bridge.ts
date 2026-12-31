// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import type {
  BrowserKernelClient,
  KernelEvent,
  KernelEventContext,
} from "@chariox/kernel-transport/browser-kernel-client"
import type { BrowserKernelRequestOptions } from "@chariox/kernel-transport/browser-kernel-request-sender"
import {
  kernelEventSessionId,
} from "@chariox/kernel-transport/browser-kernel-events"
import {
  applyWorkflowDesignOpRequest,
  attachToSessionRequest,
  getSessionStateRequest,
  listWorkflowRunsRequest,
  type WorkflowDesignOp,
  type WorkflowDesignOpForwarded,
} from "@chariox/kernel-transport/kernel-requests"
import type { RuntimeSessionSummary, RuntimeWorkflowRunSummary } from "@chariox/kernel-transport/runtime-types"
import type { WorkflowKernelLogEntry } from "../workflow-kernel-log.js"
import {
  readRecordField,
  readStringField,
  validateMatchingSessionIdIfPresent,
  variantPayload,
} from "./kernel-response-parsing.js"
import { terminalOutputRecordHeader } from "./output-records.js"
import { WorkflowSessionStore, workflowKernelResponseSession } from "./workflow-session-store.js"

type WorkflowKernelClient = Pick<BrowserKernelClient, "send" | "subscribeToKernelEvents" | "onKernelEvent">

const workflowDesignRecoveryRetryDelaysMs = [250, 750, 1_500, 3_000] as const

export type WorkflowKernelBridgeDeps = {
  readonly client: (sessionId: string | null) => Promise<WorkflowKernelClient>
  readonly store: WorkflowSessionStore
  readonly createDesignId: (prefix: string) => string
  readonly currentSessionId: () => string | null
  readonly currentPathname: () => string
  readonly refreshRoute: () => void
  readonly refreshWorkflowSurfaces: () => void
  readonly setStatus: (message: string, phase: "ready" | "pending" | "failed") => void
  readonly setTimeout: (callback: () => void, delayMs: number) => number
  readonly clearTimeout: (timerId: number) => void
}

export class WorkflowKernelBridge {
  private readonly designAttachmentBySessionId = new Map<string, string>()
  private readonly designSubscriptionClientBySessionId = new Map<string, WorkflowKernelClient>()
  private readonly pendingDesignClientBySessionId = new Map<string, WorkflowKernelClient>()
  private readonly designSubscriptionBySessionId = new Map<string, Promise<string>>()
  private readonly designRecoveryGenerationBySessionId = new Map<string, number>()
  private readonly kernelLogEntries: WorkflowKernelLogEntry[] = []
  private readonly eventClientDisposers = new WeakMap<WorkflowKernelClient, () => void>()
  private readonly recentPromptFallbackBySessionId = new Map<string, { readonly agentId: string; readonly expiresAtMs: number }>()
  private logRefreshTimer: number | null = null

  constructor(private readonly deps: WorkflowKernelBridgeDeps) {}

  routeSessions(): readonly RuntimeSessionSummary[] {
    return this.deps.store.routeSessions()
  }

  ownsClient(client: WorkflowKernelClient): boolean {
    return [...this.designSubscriptionClientBySessionId.values(), ...this.pendingDesignClientBySessionId.values()].includes(client)
  }

  reconcileSessionSnapshot(session: RuntimeSessionSummary): boolean {
    return this.deps.store.applySessionState(session.id, session)
  }

  reconcileAgentTask(sessionId: string, task: Record<string, unknown>): boolean {
    return this.deps.store.applyAgentTask(sessionId, task)
  }

  async hydrateWorkflowRunHistory(sessionId: string, activeRunIds: ReadonlySet<string> | null = null): Promise<void> {
    const response = await this.sendKernelRequest(listWorkflowRunsRequest(sessionId, null, { limit: 100 }))
    const payload = variantPayload<{ workflow_runs?: unknown }>(response, "WorkflowRunsListed")
    if (!payload || !Array.isArray(payload.workflow_runs)) {
      throw new Error("machine did not return workflow run history")
    }
    const result = this.deps.store.mergeWorkflowRunHistory(
      sessionId,
      payload.workflow_runs as RuntimeWorkflowRunSummary[],
      activeRunIds,
    )
    if (result === "changed") {
      this.deps.refreshWorkflowSurfaces()
    }
  }

  kernelLogs(sessionId: string | null | undefined): readonly WorkflowKernelLogEntry[] {
    if (!sessionId) {
      return this.kernelLogEntries
    }
    return this.kernelLogEntries.filter((entry) => entry.sessionId === sessionId)
  }

  recordAgentPromptSubmission(sessionId: string, agentId: string, prompt: string): void {
    this.pushKernelLogEntry({
      id: `user-prompt:${sessionId}:${agentId}:${Date.now()}:${this.kernelLogEntries.length}`,
      atMs: Date.now(),
      source: "user_prompt",
      event: "prompt_submitted",
      label: "prompt",
      detail: trimKernelLogText(prompt),
      sessionId,
      agentId,
      providerRunId: null,
      payload: { session_id: sessionId, agent_id: agentId, prompt },
    })
    this.recentPromptFallbackBySessionId.set(sessionId, {
      agentId,
      expiresAtMs: Date.now() + 120_000,
    })
    this.scheduleLogRefresh(sessionId)
  }

  designAttachmentId(sessionId: string): string | null {
    return this.designAttachmentBySessionId.get(sessionId) ?? null
  }

  applyDesignOpLocally(sessionId: string, op: WorkflowDesignOp): void {
    this.deps.store.applyDesignOp(sessionId, op)
  }

  applyLayoutPatches(
    sessionId: string,
    workflowId: string,
    patches: Parameters<WorkflowSessionStore["applyLayoutPatches"]>[2],
  ): void {
    this.deps.store.applyLayoutPatches(sessionId, workflowId, patches)
  }

  applyKernelSessionResponse(response: Record<string, unknown>, fallbackSessionId: string): void {
    const session = workflowKernelResponseSession(response)
    if (session) {
      validateMatchingSessionIdIfPresent(session, fallbackSessionId, "workflow response")
    }
    this.deps.store.applyKernelResponse(response, fallbackSessionId)
  }

  reconcileAgentSnapshot(
    sessionId: string,
    snapshot: {
      readonly focused_agent_id?: string | null
      readonly agents: readonly Record<string, unknown>[]
    },
  ): void {
    const changed = this.deps.store.applyAgentSnapshot(sessionId, snapshot)
    if (changed && sessionId === this.deps.currentSessionId() && this.deps.currentPathname() === "/workflows") {
      this.deps.refreshWorkflowSurfaces()
    }
  }

  reconcileRuntimeInteractions(
    sessionId: string,
    activeInteractions: readonly Record<string, unknown>[],
  ): void {
    const changed = this.deps.store.applyRuntimeInteractions(sessionId, activeInteractions)
    if (changed && sessionId === this.deps.currentSessionId() && this.deps.currentPathname() === "/workflows") {
      this.deps.refreshWorkflowSurfaces()
    }
  }

  async ensureDesignSubscription(sessionId: string): Promise<string> {
    const pending = this.designSubscriptionBySessionId.get(sessionId)
    if (pending) {
      return pending
    }
    const promise = this.ensureDesignSubscriptionForClient(sessionId)
    this.designSubscriptionBySessionId.set(sessionId, promise)
    try {
      return await promise
    } finally {
      if (this.designSubscriptionBySessionId.get(sessionId) === promise) {
        this.designSubscriptionBySessionId.delete(sessionId)
      }
    }
  }

  private async ensureDesignSubscriptionForClient(sessionId: string): Promise<string> {
    // Resolve the current kernel client on every (de-duplicated) call: the
    // connection layer can replace client instances (relay target refresh,
    // reconnect, multi-kernel adoption) while this page stays open. A cached
    // attachment id alone would keep returning success while events flow to a
    // dead client instance, freezing the live workflow projection until a
    // full page reload.
    const client = await this.deps.client(sessionId)
    this.bindKernelEventClient(client)
    const existing = this.designAttachmentBySessionId.get(sessionId)
    if (existing && this.designSubscriptionClientBySessionId.get(sessionId) === client) {
      return existing
    }
    this.pendingDesignClientBySessionId.set(sessionId, client)
    try {
      const clientId = `web-workflow-${this.deps.createDesignId("client")}`
      const response = await client.send<Record<string, unknown>>(attachToSessionRequest(sessionId, clientId))
      const attachment = variantPayload<{ attachment?: Record<string, unknown> }>(response, "SessionAttached")?.attachment
      const attachmentId = readStringField(attachment, "id")
      if (!attachmentId) {
        throw new Error("machine did not return workflow design attachment")
      }
      validateMatchingSessionIdIfPresent(attachment, sessionId, "workflow attachment", "session_id")
      await client.subscribeToKernelEvents(sessionId, attachmentId)
      this.designAttachmentBySessionId.set(sessionId, attachmentId)
      this.designSubscriptionClientBySessionId.set(sessionId, client)
      return attachmentId
    } finally {
      if (this.pendingDesignClientBySessionId.get(sessionId) === client) {
        this.pendingDesignClientBySessionId.delete(sessionId)
      }
    }
  }

  sendDesignOp(sessionId: string, op: WorkflowDesignOp): void {
    void this.sendDesignOpAcknowledged(sessionId, op).catch((error) => {
      const message = error instanceof Error ? error.message : "workflow design update failed"
      console.warn("workflow design update failed", error)
      this.deps.setStatus(message, "failed")
    })
  }

  async sendDesignOpAcknowledged(sessionId: string, op: WorkflowDesignOp): Promise<WorkflowDesignOpForwarded> {
    const opId = this.deps.createDesignId("op")
    const changed = this.deps.store.addPendingDesignOp(sessionId, opId, op)
    if (changed && sessionId === this.deps.currentSessionId() && this.deps.currentPathname() === "/workflows") {
      this.deps.refreshRoute()
    }
    try {
      const originClientId = await this.ensureDesignSubscription(sessionId)
      const response = await this.sendKernelRequest(applyWorkflowDesignOpRequest(
        sessionId,
        originClientId,
        opId,
        op,
      ))
      return this.applyDesignOpResponse(response, sessionId, opId)
    } catch (error) {
      if (isHandledWorkflowDesignRejection(error)) {
        throw error
      }
      const changed = this.deps.store.rejectPendingDesignOp(sessionId, opId)
      if (changed && sessionId === this.deps.currentSessionId() && this.deps.currentPathname() === "/workflows") {
        this.deps.refreshRoute()
      }
      void this.refreshSessionFromKernel(sessionId, { force: true }).catch((refreshError) => {
        console.warn("workflow refresh after design update failure failed", refreshError)
      })
      throw error
    }
  }

  private applyDesignOpResponse(response: Record<string, unknown>, sessionId: string, opId: string): WorkflowDesignOpForwarded {
    const accepted = workflowDesignOpAccepted(response)
    if (accepted) {
      validateMatchingSessionIdIfPresent(accepted.session, sessionId, "workflow response")
      if (accepted.event.session_id !== sessionId) {
        throw new Error(`machine accepted workflow design op for session ${accepted.event.session_id}, expected ${sessionId}`)
      }
      if (accepted.event.op_id !== opId) {
        throw new Error(`machine accepted workflow design op ${accepted.event.op_id}, expected ${opId}`)
      }
      const changed = this.deps.store.applyAcceptedDesignOp(sessionId, opId, accepted.session)
      if (changed && sessionId === this.deps.currentSessionId() && this.deps.currentPathname() === "/workflows") {
        this.deps.refreshRoute()
      }
      return accepted.event
    }
    const rejected = workflowDesignOpRejected(response)
    if (rejected) {
      validateMatchingDesignOpRejection(rejected, sessionId, opId)
      const changed = this.deps.store.rejectPendingDesignOp(sessionId, opId)
      this.deps.setStatus(rejected.message || "workflow design update rejected", "failed")
      if (changed && sessionId === this.deps.currentSessionId() && this.deps.currentPathname() === "/workflows") {
        this.deps.refreshRoute()
      }
      void this.refreshSessionFromKernel(sessionId, { force: true }).catch((refreshError) => {
        console.warn("workflow refresh after design rejection failed", refreshError)
      })
      throw new HandledWorkflowDesignRejectionError(rejected.message || "workflow design update rejected")
    }
    throw new Error("machine returned malformed workflow design response")
  }

  async refreshSessionFromKernel(
    sessionId = this.deps.currentSessionId(),
    options: { readonly force?: boolean } = {},
  ): Promise<void> {
    if (!sessionId) {
      return
    }
    const existing = this.deps.store.refreshPromise(sessionId)
    if (existing) {
      return existing
    }
    if (!options.force && this.deps.store.hasPrivateSession(sessionId)) {
      return
    }
    const client = await this.deps.client(sessionId)
    return this.deps.store.trackRefresh(sessionId, client
      .send<Record<string, unknown>>(getSessionStateRequest(sessionId))
      .then((response) => {
        const session = workflowKernelResponseSession(response)
        if (!session) {
          return
        }
        validateMatchingSessionIdIfPresent(session, sessionId, "workflow session state")
        this.deps.store.applySessionState(sessionId, session as RuntimeSessionSummary)
        if (this.deps.currentPathname() === "/workflows") {
          this.deps.refreshRoute()
        }
      }))
  }

  async sendKernelRequest(
    request: unknown,
    options: BrowserKernelRequestOptions = {},
  ): Promise<Record<string, unknown>> {
    const client = await this.deps.client(
      workflowKernelRequestSessionId(request) ?? this.deps.currentSessionId(),
    )
    this.bindKernelEventClient(client)
    return client.send<Record<string, unknown>>(request, options).catch((error) => {
      const message = error instanceof Error ? error.message : "workflow machine request failed"
      console.warn("workflow kernel request failed", error)
      this.deps.setStatus(message, "failed")
      throw error
    })
  }

  private bindKernelEventClient(client: WorkflowKernelClient): void {
    if (this.eventClientDisposers.has(client)) {
      return
    }
    this.eventClientDisposers.set(client, client.onKernelEvent((event, context) => {
      this.recordKernelEvent(event, context)
    }))
  }

  private recordKernelEvent(event: KernelEvent, context?: KernelEventContext): void {
    if (context?.scope && context.scope !== "session") {
      return
    }
    const eventSessionId = kernelEventSessionId(event)
    if (context?.sessionId && eventSessionId && eventSessionId !== context.sessionId) {
      this.deps.setStatus(`machine returned workflow event for session ${eventSessionId}, expected ${context.sessionId}`, "failed")
      return
    }
    const sessionId = context?.sessionId ?? eventSessionId
    if (!sessionId) {
      return
    }
    const eventId = typeof context?.eventId === "number" ? context.eventId : Date.now()
    const atMs = Date.now()
    if (
      event.event === "transport_closed"
      && event.recoverable === false
      && this.transportClosureTargetsDesignAttachment(sessionId, context)
    ) {
      this.recoverDesignSubscription(sessionId)
    }
    if (shouldRecordWorkflowKernelEvent(event)) {
      const identity = workflowKernelEventIdentity(event)
      this.pushKernelLogEntry({
        id: `kernel:${eventId}:${event.event}`,
        atMs,
        source: "kernel_event",
        event: event.event,
        label: event.event,
        detail: summarizeKernelEvent(event),
        sessionId,
        agentId: identity.agentId,
        providerRunId: identity.providerRunId,
        workflowRunId: identity.workflowRunId,
        runtimeInstanceId: identity.runtimeInstanceId,
        payload: event,
      })
    }
    if (event.event === "terminal_output" && "records" in event && Array.isArray(event.records)) {
      for (const [index, record] of event.records.entries()) {
        const logEntry = terminalOutputKernelLogEntry(record, {
          index,
          eventId,
          atMs: atMs + index + 1,
          sessionId,
          fallbackAgentId: this.recentPromptFallbackAgentId(sessionId, atMs),
        })
        if (logEntry) {
          this.pushKernelLogEntry(logEntry)
        }
      }
    }
    if (event.event === "agent_work_updated" && "work" in event && event.work && typeof event.work === "object" && !Array.isArray(event.work)) {
      const changed = this.reconcileAgentTask(sessionId, event.work as Record<string, unknown>)
      if (changed && sessionId === this.deps.currentSessionId() && this.deps.currentPathname() === "/workflows") this.deps.refreshRoute()
    }
    if (event.event === "session_snapshot" && "session" in event) {
      const snapshot = event.session as RuntimeSessionSummary
      const changed = this.reconcileSessionSnapshot({
        ...snapshot,
        id: snapshot.id ?? sessionId ?? "",
      })
      if (changed && sessionId === this.deps.currentSessionId() && this.deps.currentPathname() === "/workflows") {
        this.deps.refreshRoute()
      }
    }
    if (event.event === "workflow_run_updated" && "workflow_run" in event) {
      const workflowRunSessionId = typeof event.session_id === "string" ? event.session_id : sessionId
      if (workflowRunSessionId) {
        const result = this.deps.store.applyWorkflowRun(
          workflowRunSessionId,
          event.workflow_run as RuntimeWorkflowRunSummary,
        )
        if (result === "missing-session") {
          void this.refreshSessionFromKernel(workflowRunSessionId, { force: true }).catch((error) => {
            console.warn("workflow run event session refresh failed", error)
          })
        } else if (result === "changed") {
              if (workflowRunSessionId === this.deps.currentSessionId() && this.deps.currentPathname() === "/workflows") {
            // A full route projection refresh re-renders the React surfaces
            // (Runs list, Live surface) and also re-hydrates the imperative
            // canvas mounts (footer, run controls, console).
            this.deps.refreshRoute()
          } else {
            this.deps.refreshWorkflowSurfaces()
          }
        }
      }
    }
    if (shouldRefreshWorkflowLogs(event)) {
      this.scheduleLogRefresh(sessionId)
    }
  }

  private recoverDesignSubscription(sessionId: string): void {
    const generation = (this.designRecoveryGenerationBySessionId.get(sessionId) ?? 0) + 1
    this.designRecoveryGenerationBySessionId.set(sessionId, generation)
    this.designAttachmentBySessionId.delete(sessionId)
    if (sessionId === this.deps.currentSessionId() && this.deps.currentPathname() === "/workflows") {
      this.deps.setStatus("reattaching workflow", "pending")
    }
    void this.recoverDesignSubscriptionAttempt(sessionId, generation, 0)
  }

  private transportClosureTargetsDesignAttachment(
    sessionId: string,
    context?: KernelEventContext,
  ): boolean {
    const closedAttachmentId = context?.attachmentId?.trim()
    if (!closedAttachmentId) {
      return true
    }
    return closedAttachmentId === this.designAttachmentBySessionId.get(sessionId)
  }

  private async recoverDesignSubscriptionAttempt(
    sessionId: string,
    generation: number,
    attempt: number,
  ): Promise<void> {
    if (this.designRecoveryGenerationBySessionId.get(sessionId) !== generation) {
      return
    }
    try {
      await this.ensureDesignSubscription(sessionId)
      await this.refreshSessionFromKernel(sessionId, { force: true })
      void this.hydrateWorkflowRunHistory(sessionId).catch((error) => {
        console.warn("workflow run history recovery failed", error)
      })
      if (this.designRecoveryGenerationBySessionId.get(sessionId) !== generation) {
        return
      }
      if (sessionId === this.deps.currentSessionId() && this.deps.currentPathname() === "/workflows") {
        this.deps.setStatus("machine connected", "ready")
      }
    } catch (error) {
      if (this.designRecoveryGenerationBySessionId.get(sessionId) !== generation) {
        return
      }
      const retryDelayMs = workflowDesignRecoveryRetryDelaysMs[attempt]
      if (retryDelayMs !== undefined) {
        this.deps.setTimeout(() => {
          void this.recoverDesignSubscriptionAttempt(sessionId, generation, attempt + 1)
        }, retryDelayMs)
        return
      }
      const message = error instanceof Error ? error.message : "workflow event subscription recovery failed"
      this.deps.setStatus(message, "failed")
    }
  }

  private pushKernelLogEntry(entry: WorkflowKernelLogEntry): void {
    this.kernelLogEntries.push(entry)
    if (this.kernelLogEntries.length > 500) {
      this.kernelLogEntries.splice(0, this.kernelLogEntries.length - 500)
    }
  }

  private scheduleLogRefresh(sessionId: string | null | undefined): void {
    if (!sessionId || sessionId !== this.deps.currentSessionId() || this.deps.currentPathname() !== "/workflows") {
      return
    }
    if (this.logRefreshTimer !== null) {
      return
    }
    this.logRefreshTimer = this.deps.setTimeout(() => {
      this.logRefreshTimer = null
      this.deps.refreshWorkflowSurfaces()
    }, 250)
  }

  private recentPromptFallbackAgentId(sessionId: string | null | undefined, atMs: number): string | null {
    if (!sessionId) {
      return null
    }
    const fallback = this.recentPromptFallbackBySessionId.get(sessionId)
    if (!fallback) {
      return null
    }
    if (fallback.expiresAtMs < atMs) {
      this.recentPromptFallbackBySessionId.delete(sessionId)
      return null
    }
    return fallback.agentId
  }
}

function workflowKernelRequestSessionId(request: unknown): string | null {
  if (!request || typeof request !== "object" || Array.isArray(request)) {
    return null
  }
  for (const payload of Object.values(request)) {
    if (!payload || typeof payload !== "object" || Array.isArray(payload)) {
      continue
    }
    const sessionId = readStringField(payload as Record<string, unknown>, "session_id")
    if (sessionId) {
      return sessionId
    }
  }
  return null
}

class HandledWorkflowDesignRejectionError extends Error {
  readonly workflowDesignRejectionHandled = true
}

function isHandledWorkflowDesignRejection(error: unknown): boolean {
  return Boolean(
    error
      && typeof error === "object"
      && (error as { readonly workflowDesignRejectionHandled?: unknown }).workflowDesignRejectionHandled === true,
  )
}

function workflowDesignOpAccepted(response: Record<string, unknown>): {
  readonly session: RuntimeSessionSummary
  readonly event: WorkflowDesignOpForwarded
} | null {
  const payload = variantPayload<{
    readonly session?: unknown
    readonly event?: unknown
  }>(response, "WorkflowDesignOpAccepted")
  if (!payload) {
    return null
  }
  if (!payload.session || typeof payload.session !== "object") {
    throw new Error("machine accepted workflow design op without a session")
  }
  const sessionId = (payload.session as { readonly id?: unknown }).id
  if (typeof sessionId !== "string" || !sessionId.trim()) {
    throw new Error("machine accepted workflow design op without a session id")
  }
  if (!payload.event || typeof payload.event !== "object") {
    throw new Error("machine accepted workflow design op without an event")
  }
  const event = payload.event as WorkflowDesignOpForwarded
  if (typeof event.session_id !== "string" || !event.session_id.trim()) {
    throw new Error("machine accepted workflow design op without an event session id")
  }
  if (typeof event.op_id !== "string" || !event.op_id.trim()) {
    throw new Error("machine accepted workflow design op without an event op id")
  }
  if (!event.op || typeof event.op !== "object") {
    throw new Error("machine accepted workflow design op without an event op")
  }
  return {
    session: payload.session as RuntimeSessionSummary,
    event,
  }
}

function workflowDesignOpRejected(response: Record<string, unknown>): {
  readonly session_id: string
  readonly origin_client_id: string
  readonly op_id: string
  readonly message: string
} | null {
  const payload = variantPayload<{
    readonly session_id?: unknown
    readonly origin_client_id?: unknown
    readonly op_id?: unknown
    readonly message?: unknown
  }>(response, "WorkflowDesignOpRejected")
  if (!payload) {
    return null
  }
  if (typeof payload.session_id !== "string" || !payload.session_id.trim()) {
    throw new Error("machine rejected workflow design op without a session id")
  }
  if (typeof payload.origin_client_id !== "string" || !payload.origin_client_id.trim()) {
    throw new Error("machine rejected workflow design op without an origin client id")
  }
  if (typeof payload.op_id !== "string" || !payload.op_id.trim()) {
    throw new Error("machine rejected workflow design op without an op id")
  }
  return {
    session_id: payload.session_id,
    origin_client_id: payload.origin_client_id,
    op_id: payload.op_id,
    message: typeof payload.message === "string" ? payload.message : "",
  }
}

function validateMatchingDesignOpRejection(
  rejection: {
    readonly session_id: string
    readonly op_id: string
  },
  expectedSessionId: string,
  expectedOpId: string,
): void {
  if (rejection.session_id !== expectedSessionId) {
    throw new Error(`machine rejected workflow design op for session ${rejection.session_id}, expected ${expectedSessionId}`)
  }
  if (rejection.op_id !== expectedOpId) {
    throw new Error(`machine rejected workflow design op ${rejection.op_id}, expected ${expectedOpId}`)
  }
}

function shouldRecordWorkflowKernelEvent(event: KernelEvent): boolean {
  return event.event === "runtime_notices"
    || event.event === "assistant_message_completed"
    || event.event === "workflow_run_updated"
    || event.event === "session_unavailable"
    || event.event === "replay_gap"
}

function shouldRefreshWorkflowLogs(event: KernelEvent): boolean {
  return event.event === "terminal_output"
    || event.event === "runtime_notices"
    || event.event === "assistant_message_completed"
    || event.event === "workflow_run_updated"
    || event.event === "session_unavailable"
    || event.event === "replay_gap"
}

function terminalOutputKernelLogEntry(
  record: Record<string, unknown>,
  input: {
    readonly index: number
    readonly eventId: number
    readonly atMs: number
    readonly sessionId: string | null | undefined
    readonly fallbackAgentId?: string | null
  },
): WorkflowKernelLogEntry | null {
  const header = terminalOutputRecordHeader(record, {
    eventId: input.eventId,
    recordIndex: input.index,
    sessionId: input.sessionId,
  })
  if (header.sessionId && input.sessionId && header.sessionId !== input.sessionId) {
    return null
  }
  return {
    id: `terminal-output:${input.eventId}:${input.index}`,
    atMs: input.atMs,
    source: "terminal_output",
    event: header.outputKind,
    label: header.outputKind,
    detail: terminalOutputDetail(record),
    sessionId: header.sessionId,
    agentId: header.agentId ?? input.fallbackAgentId ?? null,
    providerRunId: header.providerRunId,
    workflowRunId: workflowRunIdFromSourceAttachment(readStringField(record, "source_attachment_id")),
    payload: record,
  }
}

function workflowKernelEventIdentity(event: KernelEvent): {
  readonly agentId: string | null
  readonly providerRunId: string | null
  readonly workflowRunId: string | null
  readonly runtimeInstanceId: string | null
} {
  const payload = event as Record<string, unknown>
  const workflowRun = readRecordField(payload, "workflow_run")
  return {
    agentId: readStringField(payload, "agent_id"),
    providerRunId: readStringField(payload, "provider_run_id"),
    workflowRunId: readStringField(workflowRun, "id") ?? readStringField(payload, "workflow_run_id"),
    runtimeInstanceId: readStringField(workflowRun, "runtime_instance_id")
      ?? readStringField(payload, "runtime_instance_id"),
  }
}

function workflowRunIdFromSourceAttachment(sourceAttachmentId: string | null): string | null {
  const prefix = "workflow-run:"
  return sourceAttachmentId?.startsWith(prefix) === true
    ? sourceAttachmentId.slice(prefix.length) || null
    : null
}

function terminalOutputDetail(record: Record<string, unknown>): string {
  const bytes = Array.isArray(record.bytes) ? record.bytes : null
  if (bytes) {
    try {
      return trimKernelLogText(new TextDecoder().decode(new Uint8Array(bytes as number[])))
    } catch {
      return `${bytes.length} bytes`
    }
  }
  return summarizeKernelPayload(record)
}

function summarizeKernelEvent(event: KernelEvent): string {
  if (event.event === "terminal_output" && "records" in event && Array.isArray(event.records)) {
    return `${event.records.length} terminal record${event.records.length === 1 ? "" : "s"}`
  }
  if (event.event === "session_snapshot" && "session" in event) {
    return `session ${(event.session as { id?: unknown }).id ?? "snapshot"}`
  }
  if (event.event === "workflow_run_updated") {
    const run = event.workflow_run as { readonly id?: unknown; readonly status?: unknown }
    const status = typeof run.status === "string" ? run.status : "updated"
    return `run ${typeof run.id === "string" ? run.id : "workflow"} ${status}`
  }
  if ("message" in event && typeof event.message === "string") {
    return trimKernelLogText(event.message)
  }
  return summarizeKernelPayload(event)
}

function summarizeKernelPayload(value: unknown): string {
  if (typeof value === "string") {
    return trimKernelLogText(value)
  }
  if (value && typeof value === "object" && !Array.isArray(value)) {
    const record = value as Record<string, unknown>
    for (const key of ["message", "text", "content", "error", "summary"]) {
      const candidate = record[key]
      if (typeof candidate === "string" && candidate.trim()) {
        return trimKernelLogText(candidate)
      }
    }
    const keys = Object.keys(record).slice(0, 8)
    return keys.length ? keys.join(", ") : "event"
  }
  return String(value)
}

function trimKernelLogText(value: string): string {
  const normalized = value.replace(/\s+/g, " ").trim()
  return normalized.length > 520 ? `${normalized.slice(0, 520)}...` : normalized
}
