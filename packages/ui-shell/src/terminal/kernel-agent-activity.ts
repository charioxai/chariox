// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import {
  readBooleanField,
  readNumberField,
  readRecordField,
  readStringField,
} from "./kernel-response-parsing.js"
import {
  externalProviderObservedExplicitIdentityFields,
} from "./external-provider-observation.js"
import {
  terminalPromptOriginFromRecord,
  terminalPromptOriginIsExternal,
} from "./prompt-origin.js"

export type KernelAgentActivityStatus = "idle" | "working" | "error"
export type KernelAgentPromptStatus =
  | "none"
  | "queued"
  | "dispatching"
  | "running"
  | "cancelling"
  | "settling"

export type KernelCompletedTurnActionProjection = {
  readonly turnId: string
  readonly promptId: string
  readonly providerRunId: string
  readonly agentId: string
  readonly sourceAttachmentId?: string | null
  readonly promptOrigin?: string
  readonly externalProvider?: string
  readonly externalProviderSessionId?: string
  readonly externalProviderTurnId?: string
  readonly completedAtMs: number
  readonly settlementStatus?: "completed" | "cancelled" | "failed"
  readonly durationMs: number | null
  readonly changedPaths: readonly string[]
  readonly undoAvailable: boolean
  readonly undoUnavailableReason: string | null
}

type KernelAgentActivityProjection = {
  readonly status: KernelAgentActivityStatus | null
  readonly promptStatus: KernelAgentPromptStatus
  readonly busy: boolean
  readonly activeTurn: Record<string, unknown> | null
  readonly activeTurnPromptId?: string
  readonly activeTurnProviderRunId?: string
  readonly activeTurnSourceAttachmentId?: string | null
  readonly activeTurnPromptOrigin?: string
  readonly activeTurnExternalProvider?: string
  readonly activeTurnExternalProviderSessionId?: string
  readonly activeTurnExternalProviderTurnId?: string
  readonly activeTurnStatus?: KernelAgentPromptStatus
  readonly activeTurnPhase?: string
  readonly activeTurnStartedAtMs?: number
  readonly activePromptCount: number
  readonly activePromptCountExplicit: boolean
  readonly queuedPromptCount: number
  readonly queuedPromptCountExplicit: boolean
  readonly error: boolean
  readonly unreadIdleOutput: boolean
  readonly lastCompletedTurn?: KernelCompletedTurnActionProjection | null
}

type KernelExternalIdentityProjection = Pick<KernelCompletedTurnActionProjection,
  | "externalProvider"
  | "externalProviderSessionId"
  | "externalProviderTurnId"
>

type KernelAgentActivityTurnWorkInput = {
  readonly status?: KernelAgentActivityStatus | null
  readonly promptStatus?: KernelAgentPromptStatus | null
  readonly busy?: boolean | null
  readonly activePromptCount?: number | null
  readonly queuedPromptCount?: number | null
  readonly activeTurnPromptId?: string | null
  readonly activeTurnProviderRunId?: string | null
  readonly activeTurnSourceAttachmentId?: string | null
  readonly activeTurnExternalProvider?: string | null
  readonly activeTurnExternalProviderSessionId?: string | null
  readonly activeTurnExternalProviderTurnId?: string | null
  readonly activeTurnStatus?: KernelAgentPromptStatus | null
  readonly activeTurnPhase?: string | null
  readonly activeTurnStartedAtMs?: number
}

export function projectKernelAgentActivityRecord(
  value: unknown,
  options: { readonly previousError?: boolean } = {},
): KernelAgentActivityProjection {
  const activityRecord = readKernelAgentActivityRecord(value) ?? {}
  const status = normalizeKernelAgentActivityStatus(
    readStringField(activityRecord, "status") ?? readStringField(value, "status"),
  )
  const promptStatus = normalizeKernelAgentPromptStatus(
    readStringField(activityRecord, "prompt_status") ?? readStringField(value, "prompt_status"),
  ) ?? "none"
  const activeTurn = readRecordField(activityRecord, "active_turn") ?? readRecordField(value, "active_turn")
  const activeTurnBusy = kernelAgentActiveTurnIsBusy(activeTurn)
  const liveActiveTurn = activeTurnBusy ? activeTurn : null
  const activeTurnIdentity = projectKernelAgentActiveTurnIdentity(liveActiveTurn)
  const rawBusy = (readBooleanField(activityRecord, "busy") === true)
    || (readBooleanField(value, "busy") === true)
    || status === "working"
    || kernelAgentPromptStatusIsActivePrompt(promptStatus)
    || activeTurnBusy
  const projectedActivePromptCount = readExplicitNonNegativeIntegerField(
    activityRecord,
    value,
    "active_prompt_count",
  )
  const activePromptCount = projectedActivePromptCount.value
    ?? (kernelAgentPromptStatusIsActivePrompt(promptStatus) || activeTurnBusy ? 1 : 0)
  const projectedQueuedPromptCount = readExplicitNonNegativeIntegerField(
    activityRecord,
    value,
    "queued_prompt_count",
  )
  const queuedPromptCount = projectedQueuedPromptCount.value
    ?? (kernelAgentPromptStatusIsQueued(promptStatus) ? 1 : 0)
  const error = readBooleanField(activityRecord, "error")
    ?? readBooleanField(value, "error")
    ?? (status ? status === "error" : options.previousError ?? false)
  const unreadIdleOutput = readBooleanField(activityRecord, "unread_idle_output")
    ?? readBooleanField(value, "unread_idle_output")
    ?? false
  const busy = kernelAgentActivityHasTurnWork({
    status,
    promptStatus,
    busy: rawBusy,
    activePromptCount,
    queuedPromptCount,
    ...activeTurnIdentity,
  })
  const lastCompletedTurn = readKernelAgentCompletedTurn(activityRecord)
    ?? readKernelAgentCompletedTurn(value)
  return {
    status,
    promptStatus,
    busy,
    activeTurn: liveActiveTurn,
    ...activeTurnIdentity,
    activePromptCount,
    activePromptCountExplicit: projectedActivePromptCount.explicit,
    queuedPromptCount,
    queuedPromptCountExplicit: projectedQueuedPromptCount.explicit,
    error,
    unreadIdleOutput,
    ...(lastCompletedTurn ? { lastCompletedTurn } : {}),
  }
}

export function kernelAgentActivityHasTurnWork(activity: KernelAgentActivityTurnWorkInput): boolean {
  if (
    activity.activeTurnPromptId
    || activity.activeTurnProviderRunId
    || activity.activeTurnExternalProviderSessionId
    || activity.activeTurnExternalProviderTurnId
    || activity.activeTurnStatus
    || activity.activeTurnPhase
    || activity.activeTurnStartedAtMs !== undefined
  ) {
    return true
  }
  if (kernelAgentPromptStatusIsActivePrompt(activity.promptStatus ?? null)) {
    return true
  }
  if ((activity.activePromptCount ?? 0) > 0) {
    return true
  }
  if (activity.promptStatus === "queued" || (activity.queuedPromptCount ?? 0) > 0) {
    return false
  }
  return activity.status === "working" || activity.busy === true
}

export function kernelAgentActivityProjectionHasExternalActiveTurn(
  projection: Pick<
    KernelAgentActivityProjection,
    | "activeTurnExternalProvider"
    | "activeTurnExternalProviderSessionId"
    | "activeTurnExternalProviderTurnId"
    | "activeTurnPromptId"
    | "activeTurnPromptOrigin"
  >,
): boolean {
  return terminalPromptOriginIsExternal(terminalPromptOriginFromRecord({
    prompt_origin: projection.activeTurnPromptOrigin ?? null,
  }))
}

export function kernelAgentActivityProjectionResolvedStatus(
  projection: Pick<KernelAgentActivityProjection, "busy" | "error" | "status">,
): KernelAgentActivityStatus {
  if (projection.error || projection.status === "error") {
    return "error"
  }
  return projection.busy ? "working" : "idle"
}

function readKernelAgentActivityRecord(value: unknown): Record<string, unknown> | null {
  return readRecordField(value, "activity") ?? (
    value && typeof value === "object" && !Array.isArray(value)
      ? value as Record<string, unknown>
      : null
  )
}

function normalizeKernelAgentActivityStatus(value: string | null): KernelAgentActivityStatus | null {
  switch (normalizeKernelAgentStatusToken(value)) {
    case "working":
      return "working"
    case "error":
      return "error"
    case "idle":
    case "focused":
      return "idle"
    default:
      return null
  }
}

function normalizeKernelAgentPromptStatus(value: string | null): KernelAgentPromptStatus | null {
  switch (normalizeKernelAgentStatusToken(value)) {
    case "queued":
      return "queued"
    case "dispatching":
      return "dispatching"
    case "running":
      return "running"
    case "cancelling":
      return "cancelling"
    case "settling":
      return "settling"
    case "none":
    case "completed":
    case "cancelled":
    case "canceled":
    case "failed":
      return "none"
    default:
      return null
  }
}

function kernelAgentPromptStatusIsQueued(value: KernelAgentPromptStatus | null): boolean {
  return value === "queued"
}

function kernelAgentPromptStatusIsActivePrompt(value: KernelAgentPromptStatus | null): boolean {
  return value === "running"
    || value === "dispatching"
    || value === "cancelling"
    || value === "settling"
}

export function kernelAgentActiveTurnIsBusy(activeTurn: Record<string, unknown> | null): boolean {
  if (!activeTurn) {
    return false
  }
  const status = normalizeKernelAgentPromptStatus(readStringField(activeTurn, "status"))
  return status === null || kernelAgentPromptStatusIsActivePrompt(status)
}

function normalizeKernelAgentStatusToken(value: string | null): string | null {
  const normalized = value?.trim().toLowerCase()
  return normalized || null
}

function readNonNegativeIntegerField(value: unknown, field: string): number | null {
  const candidate = readNumberField(value, field)
  return candidate !== null && Number.isInteger(candidate) && candidate >= 0
    ? candidate
    : null
}

function readExplicitNonNegativeIntegerField(
  primary: unknown,
  fallback: unknown,
  field: string,
): { readonly explicit: boolean, readonly value: number | null } {
  const primaryValue = readNonNegativeIntegerField(primary, field)
  if (primaryValue !== null) {
    return { explicit: true, value: primaryValue }
  }
  const fallbackValue = readNonNegativeIntegerField(fallback, field)
  if (fallbackValue !== null) {
    return { explicit: true, value: fallbackValue }
  }
  return { explicit: false, value: null }
}

function projectKernelAgentActiveTurnIdentity(activeTurn: Record<string, unknown> | null) {
  if (!activeTurn) {
    return {}
  }
  const activeTurnPromptId = readStringField(activeTurn, "prompt_id") ?? undefined
  const activeTurnProviderRunId = readStringField(activeTurn, "provider_run_id") ?? undefined
  const activeTurnSourceAttachmentId = nullableStringField(activeTurn, "source_attachment_id")
  const activeTurnPromptOrigin = terminalPromptOriginFromRecord({
    prompt_origin: readStringField(activeTurn, "prompt_origin"),
  }) ?? undefined
  const activeTurnExternalIdentity = projectExternalProviderObservedIdentity(activeTurn)
  const activeTurnStatus = normalizeKernelAgentPromptStatus(readStringField(activeTurn, "status")) ?? undefined
  const activeTurnPhase = readStringField(activeTurn, "phase") ?? undefined
  const activeTurnStartedAtMs = readNumberField(activeTurn, "started_at_ms") ?? undefined
  return {
    ...(activeTurnPromptId ? { activeTurnPromptId } : {}),
    ...(activeTurnProviderRunId ? { activeTurnProviderRunId } : {}),
    ...(activeTurnSourceAttachmentId !== undefined ? { activeTurnSourceAttachmentId } : {}),
    ...(activeTurnPromptOrigin ? { activeTurnPromptOrigin } : {}),
    ...(activeTurnExternalIdentity.externalProvider
      ? { activeTurnExternalProvider: activeTurnExternalIdentity.externalProvider }
      : {}),
    ...(activeTurnExternalIdentity.externalProviderSessionId
      ? { activeTurnExternalProviderSessionId: activeTurnExternalIdentity.externalProviderSessionId }
      : {}),
    ...(activeTurnExternalIdentity.externalProviderTurnId
      ? { activeTurnExternalProviderTurnId: activeTurnExternalIdentity.externalProviderTurnId }
      : {}),
    ...(activeTurnStatus ? { activeTurnStatus } : {}),
    ...(activeTurnPhase ? { activeTurnPhase } : {}),
    ...(activeTurnStartedAtMs !== undefined ? { activeTurnStartedAtMs } : {}),
  }
}

function nullableStringField(value: unknown, field: string): string | null | undefined {
  if (!value || typeof value !== "object" || Array.isArray(value)) {
    return undefined
  }
  const candidate = (value as Record<string, unknown>)[field]
  return typeof candidate === "string" || candidate === null ? candidate : undefined
}

function readKernelAgentCompletedTurn(value: unknown): KernelCompletedTurnActionProjection | null {
  const turn = readRecordField(value, "last_completed_turn")
  if (!turn) {
    return null
  }
  const turnId = readStringField(turn, "turn_id")
  const promptId = readStringField(turn, "prompt_id")
  const providerRunId = readStringField(turn, "provider_run_id")
  const agentId = readStringField(turn, "agent_id")
  const completedAtMs = readNumberField(turn, "completed_at_ms")
  if (!turnId || !promptId || !providerRunId || !agentId || completedAtMs == null) {
    return null
  }
  const changedPaths = Array.isArray(turn.changed_paths)
    ? turn.changed_paths.filter((path): path is string => typeof path === "string")
    : []
  return {
    turnId,
    promptId,
    providerRunId,
    agentId,
    ...projectKernelAgentCompletedTurnSourceAttachment(turn),
    ...projectKernelAgentCompletedTurnOwnership(turn),
    completedAtMs,
    settlementStatus: readKernelSettlementStatus(turn),
    durationMs: readNumberField(turn, "duration_ms"),
    changedPaths,
    undoAvailable: readBooleanField(turn, "undo_available") === true,
    undoUnavailableReason: readStringField(turn, "undo_unavailable_reason"),
  }
}

function readKernelSettlementStatus(
  turn: Record<string, unknown>,
): "completed" | "cancelled" | "failed" {
  const status = readStringField(turn, "settlement_status")
  return status === "cancelled" || status === "failed" ? status : "completed"
}

function projectKernelAgentCompletedTurnSourceAttachment(
  turn: Record<string, unknown>,
): Pick<KernelCompletedTurnActionProjection, "sourceAttachmentId"> {
  const sourceAttachmentId = nullableStringField(turn, "source_attachment_id")
  return sourceAttachmentId !== undefined ? { sourceAttachmentId } : {}
}

function projectKernelAgentCompletedTurnOwnership(
  turn: Record<string, unknown>,
): Pick<KernelCompletedTurnActionProjection,
  | "promptOrigin"
  | "externalProvider"
  | "externalProviderSessionId"
  | "externalProviderTurnId"
> {
  const promptOrigin = terminalPromptOriginFromRecord(turn) ?? undefined
  const externalIdentity = projectExternalProviderObservedIdentity(turn)
  return {
    ...(promptOrigin ? { promptOrigin } : {}),
    ...externalIdentity,
  }
}

function projectExternalProviderObservedIdentity(
  record: Record<string, unknown>,
): KernelExternalIdentityProjection {
  const externalIdentity = externalProviderObservedExplicitIdentityFields(record)
  return {
    ...(externalIdentity.externalProvider ? { externalProvider: externalIdentity.externalProvider } : {}),
    ...(externalIdentity.externalProviderSessionId
      ? { externalProviderSessionId: externalIdentity.externalProviderSessionId }
      : {}),
    ...(externalIdentity.externalProviderTurnId
      ? { externalProviderTurnId: externalIdentity.externalProviderTurnId }
      : {}),
  }
}
