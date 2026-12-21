// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Client-side pre-activation draft handoff, staged generation swap checkpointing,
// and trusted-chrome recovery state for App views (Stage 1 Plan Section 4.3.2).
import type { ClientStorage, ClientStorageKey, KernelEventRecord, KernelId } from "@chariox/terminal-domain"

export const MAX_INLINE_DRAFT_BYTES = 192 * 1024
export const MAX_HOST_DRAFT_BYTES = 2 * 1024 * 1024
export const DEFAULT_PREPARE_DEADLINE_MS = 5_000
export const MAX_BEFORE_UPDATE_HANDLERS = 8

export interface DraftReference {
  readonly refId: string
  readonly totalBytes: number
  readonly sha256: string
}

export interface CapturedDraft {
  readonly entityId: string
  readonly baseRevision: string
  /** Inline UTF-8 JSON/text draft (excluded when stored purely as a pinned `draftRef`). */
  readonly draft: string | null
  readonly draftRef: DraftReference | null
  readonly totalBytes: number
  readonly sha256: string
}

export interface PossiblySentStep {
  readonly generation: string
  readonly operationId: string
  readonly method: string
  readonly inputDigest: string
}

export interface TerminalHandoffOutcome {
  readonly status: "user_canceled"
  readonly step: number
  readonly reason: string
}

export interface QueuedHandoffInput {
  readonly seq: number
  readonly payload: unknown
  readonly attempt: number
  readonly possiblySent: PossiblySentStep | null
  readonly terminalOutcome: TerminalHandoffOutcome | null
}

export interface HandoffCheckpoint {
  readonly handoffId: string
  readonly kernelId: KernelId
  readonly installationId: string
  readonly windowId: string
  readonly generation: string
  readonly nextGeneration: string | null
  readonly baseDraft: CapturedDraft | null
  readonly inFlightDraftSnapshot: CapturedDraft | null
  readonly checkpointSeq: number
  readonly queuedInputs: readonly QueuedHandoffInput[]
  readonly draftRestored: boolean
  readonly fenced: boolean
}

export type AppViewHandoffPhase = "idle" | "preparing" | "staging" | "recovery"

export type AppViewRecoveryReason =
  | "mount_failed"
  | "prepare_timeout"
  | "prepare_failed"
  | "draft_conflict"
  | "restore_failed"
  | "apply_failed"

export interface AppViewRecoveryState {
  readonly reason: AppViewRecoveryReason
  readonly message: string
  readonly hasDraft: boolean
  readonly checkpoint: HandoffCheckpoint | null
}

export type AppViewKernelEvent =
  | {
    readonly kind: "prepare_update"
    readonly installationId: string
    readonly handoffId?: string
    readonly viewId: string | null
    readonly generation: string
    readonly nextGeneration: string | null
    readonly deadlineMs: number
    readonly participants?: readonly string[]
  }
  | {
    readonly kind: "generation_changed"
    readonly installationId: string
    readonly handoffId?: string
    readonly generation: string
    readonly fromGeneration?: string
  }
  | {
    readonly kind: "update_aborted"
    readonly installationId: string
    readonly handoffId?: string
    readonly generation: string | null
    readonly reason?: string | null
  }

const zeroEffectCodes = new Set(["APP_VIEW_STALE", "APP_UPDATE_PREPARING", "not_admitted", "update_preempted"])
const vaultMarkerKeys = new Set(["__charioxVaultFilled", "vaultHandle", "vault_handle", "vaultFilled", "vault_filled"])
const storagePrefix = "chariox.app-view.handoff.v1"
const utf8Encoder = new TextEncoder()

const isPlain = (value: unknown): value is Record<string, unknown> => value !== null && typeof value === "object" && !Array.isArray(value)

/** Deterministic replay operation ID: `handoff:<handoff_id>:<seq>:<step>:<attempt>`. */
export function handoffOperationId(handoffId: string, seq: number, step: number, attempt: number): string {
  return `handoff:${handoffId}:${seq}:${step}:${attempt}`
}

/** Whether a failure proves authoritative zero backend effect so `attempt` may safely advance. */
export function isAuthoritativeZeroEffect(code: unknown): boolean {
  return typeof code === "string" && zeroEffectCodes.has(code)
}

/** Recursively removes Vault-filled field values before persisting or exporting a client draft. */
export function scrubVaultFields(value: unknown): unknown {
  if (Array.isArray(value)) return value.map(scrubVaultFields)
  if (!isPlain(value)) return value
  if (value.__charioxVaultFilled === true || value.vaultFilled === true || value.vault_filled === true || typeof value.vaultHandle === "string" || typeof value.vault_handle === "string") {
    return null
  }
  const clean: Record<string, unknown> = {}
  for (const [key, entry] of Object.entries(value)) {
    if (vaultMarkerKeys.has(key)) continue
    clean[key] = scrubVaultFields(entry)
  }
  return clean
}

export function utf8ByteLength(text: string): number {
  return utf8Encoder.encode(text).length
}

/** Validates and bounds a captured draft payload (≤ 2 MiB host cap, Vault-scrubbed). */
export function normalizeCapturedDraft(input: unknown): CapturedDraft | null {
  if (!isPlain(input)) return null
  const entityId = typeof input.entity_id === "string" ? input.entity_id : typeof input.entityId === "string" ? input.entityId : ""
  const baseRevision = typeof input.base_revision === "string" ? input.base_revision : typeof input.baseRevision === "string" ? input.baseRevision : ""
  if (!entityId || !baseRevision) return null

  const rawRef = isPlain(input.draft_ref) ? input.draft_ref : isPlain(input.draftRef) ? input.draftRef : null
  let draftRef: DraftReference | null = null
  if (rawRef) {
    const refId = typeof rawRef.ref_id === "string" ? rawRef.ref_id : typeof rawRef.refId === "string" ? rawRef.refId : ""
    const totalBytes = Number(rawRef.total_bytes ?? rawRef.totalBytes)
    const sha256 = typeof rawRef.sha256 === "string" ? rawRef.sha256 : ""
    if (!refId || !Number.isSafeInteger(totalBytes) || totalBytes < 0 || totalBytes > MAX_HOST_DRAFT_BYTES || !sha256) return null
    draftRef = { refId, totalBytes, sha256 }
  }

  let draft: string | null = null
  let totalBytes = draftRef?.totalBytes ?? 0
  if (input.draft !== undefined && input.draft !== null) {
    const serialized = typeof input.draft === "string" ? input.draft : JSON.stringify(scrubVaultFields(input.draft))
    totalBytes = utf8ByteLength(serialized)
    if (totalBytes > MAX_HOST_DRAFT_BYTES) return null
    draft = serialized
  }
  if (draft === null && draftRef === null) return null

  const sha256 = typeof input.sha256 === "string" && input.sha256 ? input.sha256 : draftRef?.sha256 ?? ""
  return { entityId, baseRevision, draft, draftRef, totalBytes, sha256 }
}

export function createHandoffCheckpoint(params: {
  readonly handoffId: string
  readonly kernelId: KernelId
  readonly installationId: string
  readonly windowId?: string
  readonly generation: string
  readonly nextGeneration?: string | null
  readonly baseDraft?: CapturedDraft | null
}): HandoffCheckpoint {
  return {
    handoffId: params.handoffId,
    kernelId: params.kernelId,
    installationId: params.installationId,
    windowId: params.windowId ?? "default",
    generation: params.generation,
    nextGeneration: params.nextGeneration ?? null,
    baseDraft: params.baseDraft ?? null,
    inFlightDraftSnapshot: null,
    checkpointSeq: -1,
    queuedInputs: [],
    draftRestored: false,
    fenced: true,
  }
}

export function latestQueuedSeq(checkpoint: HandoffCheckpoint): number {
  const last = checkpoint.queuedInputs.at(-1)
  return last ? last.seq : -1
}

export function enqueueFencedInput(checkpoint: HandoffCheckpoint, payload: unknown): HandoffCheckpoint {
  const seq = latestQueuedSeq(checkpoint) + 1
  return {
    ...checkpoint,
    queuedInputs: [...checkpoint.queuedInputs, { seq, payload, attempt: 0, possiblySent: null, terminalOutcome: null }],
  }
}

function findQueuedInputIndex(inputs: readonly QueuedHandoffInput[], seq: number): number {
  if (seq >= 0 && seq < inputs.length && inputs[seq]?.seq === seq) return seq
  return inputs.findIndex(entry => entry.seq === seq)
}

export function nextUndispatchedInput(checkpoint: HandoffCheckpoint): QueuedHandoffInput | null {
  const index = findQueuedInputIndex(checkpoint.queuedInputs, checkpoint.checkpointSeq + 1)
  return index >= 0 ? checkpoint.queuedInputs[index]! : null
}

/** Records a verified `handoffApplied` acknowledgement atomically before any next input may dispatch. */
export function recordHandoffApplied(checkpoint: HandoffCheckpoint, ack: {
  readonly handoffId: string
  readonly draftRestored: boolean
  readonly appliedThroughSeq: number
  readonly updatedDraft?: CapturedDraft | null
}): HandoffCheckpoint {
  if (ack.handoffId !== checkpoint.handoffId) return checkpoint
  const nextSeq = Math.max(checkpoint.checkpointSeq, ack.appliedThroughSeq)
  return {
    ...checkpoint,
    draftRestored: checkpoint.draftRestored || ack.draftRestored,
    checkpointSeq: nextSeq,
    baseDraft: ack.updatedDraft ?? checkpoint.baseDraft,
    inFlightDraftSnapshot: null,
  }
}

/** Advances a queued input's replay `attempt` ONLY after an authoritative zero-effect receipt. */
export function advanceInputAttempt(checkpoint: HandoffCheckpoint, seq: number, errorCode: unknown): HandoffCheckpoint {
  if (!isAuthoritativeZeroEffect(errorCode)) return checkpoint
  const index = findQueuedInputIndex(checkpoint.queuedInputs, seq)
  if (index < 0) return checkpoint
  const nextInputs = checkpoint.queuedInputs.slice()
  const entry = nextInputs[index]!
  nextInputs[index] = { ...entry, attempt: entry.attempt + 1, possiblySent: null }
  return { ...checkpoint, queuedInputs: nextInputs }
}

/** Records a user-terminal cancellation/denial so retries never re-dispatch canceled steps. */
export function recordTerminalOutcome(checkpoint: HandoffCheckpoint, seq: number, outcome: TerminalHandoffOutcome): HandoffCheckpoint {
  const index = findQueuedInputIndex(checkpoint.queuedInputs, seq)
  if (index < 0) return checkpoint
  const nextInputs = checkpoint.queuedInputs.slice()
  const entry = nextInputs[index]!
  nextInputs[index] = { ...entry, terminalOutcome: outcome, possiblySent: null }
  return { ...checkpoint, queuedInputs: nextInputs }
}

/** Synchronous swap and checkpoint cleanup require BOTH `draftRestored === true` AND `checkpointSeq === latestQueuedSeq`. */
export function canSwapReplacement(checkpoint: HandoffCheckpoint): boolean {
  return checkpoint.draftRestored && checkpoint.checkpointSeq >= latestQueuedSeq(checkpoint)
}

const checkpointKey = (
  kernelId: KernelId,
  installationId: string,
  windowId = "default",
  preSerialized?: string,
): ClientStorageKey<HandoffCheckpoint | null> => ({
  name: `${storagePrefix}:${kernelId}:${installationId}:${windowId}`,
  parse: stored => {
    if (!stored) return null
    try {
      const parsed = JSON.parse(stored) as unknown
      if (parsed === null) return null
      if (!isPlain(parsed) || typeof parsed.handoffId !== "string" || parsed.kernelId !== kernelId || parsed.installationId !== installationId || parsed.windowId !== windowId) {
        return undefined
      }
      return parsed as unknown as HandoffCheckpoint
    } catch {
      return undefined
    }
  },
  serialize: value => value === null ? "" : (preSerialized ?? JSON.stringify(value)),
})

export function saveHandoffCheckpoint(storage: ClientStorage | null | undefined, checkpoint: HandoffCheckpoint): boolean {
  if (!storage) return false
  try {
    const serialized = JSON.stringify(checkpoint)
    if (utf8ByteLength(serialized) > MAX_HOST_DRAFT_BYTES + 64 * 1024) return false
    return storage.write(checkpointKey(checkpoint.kernelId, checkpoint.installationId, checkpoint.windowId, serialized), checkpoint).saved
  } catch {
    return false
  }
}

export function loadHandoffCheckpoint(storage: ClientStorage | null | undefined, kernelId: KernelId, installationId: string, windowId = "default"): HandoffCheckpoint | null {
  if (!storage) return null
  try {
    return storage.read(checkpointKey(kernelId, installationId, windowId)) ?? null
  } catch {
    return null
  }
}

export function clearHandoffCheckpoint(storage: ClientStorage | null | undefined, kernelId: KernelId, installationId: string, windowId = "default"): void {
  if (!storage) return
  try {
    storage.write(checkpointKey(kernelId, installationId, windowId), null)
  } catch {
    // Ignore storage write errors during teardown.
  }
}

/** Serializes retained draft & unapplied inputs for user copy/export, excluding Vault-filled fields. */
export function formatRecoveryExport(checkpoint: HandoffCheckpoint | null): string {
  if (!checkpoint) return ""
  const activeDraft = checkpoint.inFlightDraftSnapshot ?? checkpoint.baseDraft
  const pendingInputs = checkpoint.queuedInputs.filter(entry => entry.seq > checkpoint.checkpointSeq)
  return JSON.stringify({
    handoffId: checkpoint.handoffId,
    installationId: checkpoint.installationId,
    generation: checkpoint.generation,
    draft: activeDraft ? { entityId: activeDraft.entityId, baseRevision: activeDraft.baseRevision, draft: activeDraft.draft, draftRef: activeDraft.draftRef } : null,
    pendingInputs: pendingInputs.map(entry => ({ seq: entry.seq, payload: scrubVaultFields(entry.payload) })),
  }, null, 2)
}

export function recoveryMessageFor(reason: AppViewRecoveryReason): string {
  switch (reason) {
    case "draft_conflict": return "Your unsaved changes conflict with a newer saved version. Keep a copy or retry."
    case "prepare_timeout":
    case "prepare_failed": return "Could not save your draft before updating this App. Your draft is kept here."
    case "restore_failed": return "Could not restore your unsaved draft into the updated App. Retry or copy your draft."
    case "apply_failed": return "Could not apply all queued edits after updating this App. Retry or copy your draft."
    case "mount_failed": return "This App view could not open. Retry or copy your saved draft."
  }
}

/** Converts a captured draft carrying a pinned `draftRef` into the exact protocol-1024 `AppViewDraftRef` wire shape. */
export function toAppViewDraftRefWire(draft: CapturedDraft | null | undefined): {
  readonly ref_id: string
  readonly total_bytes: number
  readonly sha256: string
  readonly entity_id: string
  readonly base_revision: string
} | undefined {
  if (!draft?.draftRef) return undefined
  return {
    ref_id: draft.draftRef.refId,
    total_bytes: draft.draftRef.totalBytes,
    sha256: draft.draftRef.sha256,
    entity_id: draft.entityId,
    base_revision: draft.baseRevision,
  }
}

/** Parses one protocol-1024 `AppViewHandoffNotice` entry from `UserAppViewsChanged.handoffs`. */
export function parseAppViewHandoffNotice(raw: unknown): AppViewKernelEvent | null {
  if (!isPlain(raw)) return null
  const kind = typeof raw.kind === "string" ? raw.kind : ""
  const installationId = typeof raw.installation_id === "string" ? raw.installation_id : typeof raw.installationId === "string" ? raw.installationId : ""
  const handoffId = typeof raw.handoff_id === "string" && raw.handoff_id ? raw.handoff_id : typeof raw.handoffId === "string" && raw.handoffId ? raw.handoffId : undefined
  const fromGeneration = typeof raw.from_generation === "string" ? raw.from_generation : typeof raw.generation === "string" ? raw.generation : ""
  const nextGeneration = typeof raw.next_generation === "string" ? raw.next_generation : typeof raw.nextGeneration === "string" ? raw.nextGeneration : null
  if (!installationId) return null

  if (kind === "prepare_update") {
    if (!fromGeneration) return null
    const rawDeadline = Number(raw.deadline_ms ?? raw.deadlineMs ?? DEFAULT_PREPARE_DEADLINE_MS)
    const deadlineMs = Number.isFinite(rawDeadline) && rawDeadline > 0 ? Math.min(rawDeadline, DEFAULT_PREPARE_DEADLINE_MS) : DEFAULT_PREPARE_DEADLINE_MS
    const participants = Array.isArray(raw.participants) ? raw.participants.filter((p): p is string => typeof p === "string") : undefined
    return {
      kind: "prepare_update",
      installationId,
      ...(handoffId ? { handoffId } : {}),
      viewId: null,
      generation: fromGeneration,
      nextGeneration,
      deadlineMs,
      ...(participants && participants.length > 0 ? { participants } : {}),
    }
  }
  if (kind === "generation_changed") {
    const generation = nextGeneration || fromGeneration
    if (!generation) return null
    return {
      kind: "generation_changed",
      installationId,
      ...(handoffId ? { handoffId } : {}),
      generation,
      ...(fromGeneration ? { fromGeneration } : {}),
    }
  }
  if (kind === "update_aborted") {
    const reason = typeof raw.reason === "string" ? raw.reason : null
    return {
      kind: "update_aborted",
      installationId,
      ...(handoffId ? { handoffId } : {}),
      generation: fromGeneration || null,
      reason,
    }
  }
  return null
}

/** Parses protocol-1024 `UserAppViewsChanged.handoffs` notices AND direct App view update events. */
export function parseAppViewKernelEvents(record: KernelEventRecord): readonly AppViewKernelEvent[] {
  const raw = record as unknown as Record<string, unknown>
  const payload = isPlain(raw.payload) ? raw.payload : isPlain(raw.data) ? raw.data : raw
  const changed = isPlain(payload.UserAppViewsChanged) ? payload.UserAppViewsChanged : payload
  if (Array.isArray(changed.handoffs)) {
    return changed.handoffs.flatMap(entry => {
      const parsed = parseAppViewHandoffNotice(entry)
      return parsed ? [parsed] : []
    })
  }
  const single = parseAppViewKernelEvent(record)
  return single ? [single] : []
}

/** Parses kernel-pushed App view update events (`AppViewPrepareUpdate`, `AppViewGenerationChanged`, `AppViewUpdateAborted`). */
export function parseAppViewKernelEvent(record: KernelEventRecord): AppViewKernelEvent | null {
  const name = record.event
  const raw = record as unknown as Record<string, unknown>
  const payload = isPlain(raw.payload) ? raw.payload : isPlain(raw.data) ? raw.data : raw
  const installationId = typeof payload.installation_id === "string" ? payload.installation_id : typeof payload.installationId === "string" ? payload.installationId : ""
  if (!installationId) return null
  const handoffId = typeof payload.handoff_id === "string" && payload.handoff_id ? payload.handoff_id : typeof payload.handoffId === "string" && payload.handoffId ? payload.handoffId : undefined

  if (name === "app_view_prepare_update" || name === "AppViewPrepareUpdate") {
    const generation = typeof payload.generation === "string" ? payload.generation : typeof payload.from_generation === "string" ? payload.from_generation : ""
    if (!generation) return null
    const viewId = typeof payload.view_id === "string" ? payload.view_id : typeof payload.viewId === "string" ? payload.viewId : null
    const nextGeneration = typeof payload.next_generation === "string" ? payload.next_generation : typeof payload.nextGeneration === "string" ? payload.nextGeneration : null
    const rawDeadline = Number(payload.deadline_ms ?? payload.deadlineMs ?? DEFAULT_PREPARE_DEADLINE_MS)
    const deadlineMs = Number.isFinite(rawDeadline) && rawDeadline > 0 ? Math.min(rawDeadline, DEFAULT_PREPARE_DEADLINE_MS) : DEFAULT_PREPARE_DEADLINE_MS
    return { kind: "prepare_update", installationId, ...(handoffId ? { handoffId } : {}), viewId, generation, nextGeneration, deadlineMs }
  }
  if (name === "app_view_generation_changed" || name === "AppViewGenerationChanged") {
    const generation = typeof payload.next_generation === "string" ? payload.next_generation : typeof payload.generation === "string" ? payload.generation : ""
    if (!generation) return null
    return { kind: "generation_changed", installationId, ...(handoffId ? { handoffId } : {}), generation }
  }
  if (name === "app_view_update_aborted" || name === "AppViewUpdateAborted") {
    const generation = typeof payload.generation === "string" ? payload.generation : typeof payload.from_generation === "string" ? payload.from_generation : null
    return { kind: "update_aborted", installationId, ...(handoffId ? { handoffId } : {}), generation }
  }
  return null
}
