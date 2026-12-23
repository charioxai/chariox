// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { kernelAccessRequester } from "@chariox/terminal-domain"
import type { RuntimeProviderLogin } from "@chariox/kernel-transport/provider-login-projection"
import type {
  TerminalRuntimeInteraction,
  TerminalRuntimeInteractionChoice,
  TerminalRuntimeInteractionCustomChoice,
  TerminalRuntimeState,
} from "./runtime-state.js"
import {
  readNumberField,
  readStringField,
} from "./kernel-response-parsing.js"

type RuntimeInteractionReconcileDeps = {
  readonly markAgentDirty?: (agentId: string) => void
  readonly onUnknownAgent?: (agentId: string, interactionId: string) => void
  readonly nowMs?: () => number
}

type TerminalRuntimeInteractionsProjectionResult = {
  readonly changedAgentIds: readonly string[]
  readonly unknownInteractions: readonly TerminalRuntimeInteractionUnknownAgent[]
}

type TerminalRuntimeInteractionUnknownAgent = {
  readonly agentId: string
  readonly interactionId: string
}

type TerminalRuntimeInteractionsDeltaProjection = {
  readonly session: Record<string, unknown>
  readonly activeInteractionCount: number
}

type TerminalRuntimeInteractionsChangedEventProjection = {
  readonly activeInteractions: readonly Record<string, unknown>[]
  readonly activeInteractionCount: number
}

type RuntimeInteractionNormalizeOptions = {
  readonly strict?: boolean
}

type TerminalRuntimeInteractionState = Pick<
  TerminalRuntimeState,
  "activeInteractionsByAgentId"
  | "interactionChoiceSelection"
  | "interactionCustomReplies"
  | "interactionErrors"
  | "interactionResponseInFlight"
>

export function setTerminalRuntimeInteractionChoiceSelectionState(
  state: Pick<TerminalRuntimeState, "interactionChoiceSelection">,
  interactionId: string,
  selectedIndex: number,
): boolean {
  const changed = state.interactionChoiceSelection.get(interactionId) !== selectedIndex
  state.interactionChoiceSelection.set(interactionId, selectedIndex)
  return changed
}

export function setTerminalRuntimeInteractionCustomReplyState(
  state: Pick<TerminalRuntimeState, "interactionCustomReplies">,
  interactionId: string,
  value: string | null,
): boolean {
  if (value === null) {
    return state.interactionCustomReplies.delete(interactionId)
  }
  const changed = state.interactionCustomReplies.get(interactionId) !== value
  state.interactionCustomReplies.set(interactionId, value)
  return changed
}

export function setTerminalRuntimeInteractionResponseInFlightState(
  state: Pick<TerminalRuntimeState, "interactionResponseInFlight">,
  interactionId: string,
  inFlight: boolean,
): boolean {
  if (inFlight) {
    const changed = !state.interactionResponseInFlight.has(interactionId)
    state.interactionResponseInFlight.add(interactionId)
    return changed
  }
  return state.interactionResponseInFlight.delete(interactionId)
}

export function clearTerminalRuntimeInteractionMetadataState(
  state: Omit<TerminalRuntimeInteractionState, "activeInteractionsByAgentId">,
  interactionId: string,
): boolean {
  const choiceChanged = state.interactionChoiceSelection.delete(interactionId)
  const customReplyChanged = state.interactionCustomReplies.delete(interactionId)
  const errorChanged = state.interactionErrors.delete(interactionId)
  const responseChanged = state.interactionResponseInFlight.delete(interactionId)
  return choiceChanged || customReplyChanged || errorChanged || responseChanged
}

export function clearTerminalRuntimeInteractionForAgentState(
  state: TerminalRuntimeInteractionState,
  agentId: string,
  interactionId: string,
): boolean {
  const activeChanged = state.activeInteractionsByAgentId.get(agentId)?.id === interactionId
    ? state.activeInteractionsByAgentId.delete(agentId)
    : false
  return clearTerminalRuntimeInteractionMetadataState(state, interactionId) || activeChanged
}

export function terminalRuntimeInteractionsProjection(session: Record<string, unknown>): unknown[] {
  const active = activeInteractionsFromSession(session)
  return active
    .map((interaction) => normalizeTerminalRuntimeInteraction(interaction))
    .filter((interaction): interaction is TerminalRuntimeInteraction => Boolean(interaction))
    .map((interaction) => JSON.parse(terminalRuntimeInteractionFingerprint(interaction)) as unknown)
}

export function reconcileTerminalRuntimeInteractions(
  state: TerminalRuntimeState,
  session: Record<string, unknown>,
  deps: RuntimeInteractionReconcileDeps,
): TerminalRuntimeInteractionsProjectionResult {
  const result = applyTerminalRuntimeInteractionsProjection(state, session, {
    nowMs: deps.nowMs,
  })
  for (const unknown of result.unknownInteractions) {
    deps.onUnknownAgent?.(unknown.agentId, unknown.interactionId)
  }
  for (const agentId of result.changedAgentIds) {
    deps.markAgentDirty?.(agentId)
  }
  return result
}

export function applyTerminalRuntimeInteractionsProjection(
  state: TerminalRuntimeState,
  session: Record<string, unknown>,
  options: Pick<RuntimeInteractionReconcileDeps, "nowMs"> = {},
): TerminalRuntimeInteractionsProjectionResult {
  const active = activeInteractionsFromSession(session)
  const nextByAgentId = new Map<string, TerminalRuntimeInteraction>()
  const nextKernelById = new Map<string, TerminalRuntimeInteraction>()
  const unknownInteractions: TerminalRuntimeInteractionUnknownAgent[] = []
  for (const rawInteraction of active) {
    const interaction = normalizeTerminalRuntimeInteraction(rawInteraction, options.nowMs)
    if (!interaction) {
      continue
    }
    // an acknowledged answer closes this request, even if an
    // older projection arrives while the kernel finishes the operation.
    if (state.interactionAcknowledgedAt.get(interaction.id) === interaction.requestedAtMs) continue
    if (interaction.kernelOperationId) {
      nextKernelById.set(interaction.id, interaction)
      continue
    }
    if (!interaction.agentId) continue
    if (!state.agents.has(interaction.agentId)) {
      unknownInteractions.push({
        agentId: interaction.agentId,
        interactionId: interaction.id,
      })
      continue
    }
    nextByAgentId.set(interaction.agentId, interaction)
  }

  const changedAgentIds = new Set<string>()
  for (const [agentId, interaction] of nextByAgentId) {
    const existing = state.activeInteractionsByAgentId.get(agentId)
    if (!existing || terminalRuntimeInteractionFingerprint(existing) !== terminalRuntimeInteractionFingerprint(interaction)) {
      changedAgentIds.add(agentId)
    }
  }
  for (const [agentId, interaction] of state.activeInteractionsByAgentId) {
    if (!nextByAgentId.has(agentId)) {
      changedAgentIds.add(agentId)
      clearTerminalRuntimeInteractionMetadataState(state, interaction.id)
    }
  }

  state.activeInteractionsByAgentId = nextByAgentId
  for (const [id] of state.activeKernelInteractionsById) {
    if (!nextKernelById.has(id)) clearTerminalRuntimeInteractionMetadataState(state, id)
  }
  state.activeKernelInteractionsById = nextKernelById
  for (const interaction of [...nextByAgentId.values(), ...nextKernelById.values()]) {
    const rawSelected = state.interactionChoiceSelection.get(interaction.id)
    const normalizedSelected = typeof rawSelected === "number" && Number.isFinite(rawSelected)
      ? Math.max(0, Math.floor(rawSelected))
      : 0
    const selectedIndex = Math.min(
      normalizedSelected,
      Math.max(0, interaction.choices.length + (interaction.customChoice ? 1 : 0) - 1),
    )
    setTerminalRuntimeInteractionChoiceSelectionState(state, interaction.id, selectedIndex)
  }
  return {
    changedAgentIds: [...changedAgentIds],
    unknownInteractions,
  }
}

export function terminalRuntimeInteractionsDeltaProjection(
  sessionId: string,
  activeInteractions: readonly Record<string, unknown>[],
): TerminalRuntimeInteractionsDeltaProjection {
  return {
    session: {
      id: sessionId,
      active_interactions: [...activeInteractions],
    },
    activeInteractionCount: activeInteractions.length,
  }
}

export function terminalRuntimeInteractionsChangedEventProjection(
  sessionId: string,
  event: object,
): TerminalRuntimeInteractionsChangedEventProjection {
  const payload = event as Record<string, unknown>
  const activeInteractions = Object.prototype.hasOwnProperty.call(payload, "active_interactions")
    ? payload.active_interactions
    : null
  if (!Array.isArray(activeInteractions) || activeInteractions.some((interaction) => !interaction || typeof interaction !== "object" || Array.isArray(interaction))) {
    throw new Error(`machine returned runtime interactions update for session ${sessionId} without active interactions`)
  }
  return {
    activeInteractions: [...activeInteractions] as Record<string, unknown>[],
    activeInteractionCount: activeInteractions.length,
  }
}

export function normalizeTerminalRuntimeInteraction(
  value: unknown,
  nowMs: () => number = () => Date.now(),
  options: RuntimeInteractionNormalizeOptions = {},
): TerminalRuntimeInteraction | null {
  if (!value || typeof value !== "object") {
    if (options.strict) {
      throw new Error("machine returned malformed runtime interactions")
    }
    return null
  }
  const id = readStringField(value, "id")
  const agentId = readStringField(value, "agent_id") ?? readStringField(value, "agentId")
  const kernelOperationId = readStringField(value, "kernel_operation_id") ?? readStringField(value, "kernelOperationId")
  const hasAgentSubject = Object.hasOwn(value, "agent_id") || Object.hasOwn(value, "agentId")
  const hasKernelSubject = Object.hasOwn(value, "kernel_operation_id") || Object.hasOwn(value, "kernelOperationId")
  const validSubject = hasAgentSubject !== hasKernelSubject
    && (hasAgentSubject ? Boolean(agentId?.trim()) : Boolean(kernelOperationId?.trim()))
  const kind = readStringField(value, "kind")
  const level = readStringField(value, "level")
  const message = readStringField(value, "message")
  const rawChoices = (value as Record<string, unknown>).choices
  if (!id || !validSubject || !message || !Array.isArray(rawChoices)
    || (hasKernelSubject && (kind !== "permission"
      || rawField(value, "custom_choice") != null || rawField(value, "customChoice") != null
      || rawField(value, "default_on_timeout") != null || rawField(value, "defaultOnTimeout") != null))) {
    if (options.strict) {
      throw new Error("machine returned malformed runtime interactions")
    }
    return null
  }
  const choices = rawChoices.map((choice) => {
    const normalized = normalizeTerminalRuntimeInteractionChoice(choice)
    if (!normalized && options.strict) {
      throw new Error("machine returned malformed runtime interactions")
    }
    return normalized
  }).filter((choice): choice is TerminalRuntimeInteractionChoice => Boolean(choice))
  if (!choices.length) {
    if (options.strict) {
      throw new Error("machine returned malformed runtime interactions")
    }
    return null
  }
  const customChoice = kind === "permission"
    ? null
    : normalizeTerminalRuntimeInteractionCustomChoice((value as Record<string, unknown>).custom_choice)
  const requester = kernelAccessRequester((value as Record<string, unknown>).requester)
  return {
    id,
    ...(requester ? {requester} : {}),
    agentId: hasAgentSubject ? agentId : null,
    ...(hasKernelSubject ? { kernelOperationId: kernelOperationId! } : {}),
    kind: kind === "permission" ? "permission" : "choice",
    level: level === "critical" || level === "warning" ? level : "info",
    title: readStringField(value, "title"),
    message,
    choices,
    customChoice,
    providerLogin: normalizeProviderLogin((value as Record<string, unknown>).provider_login),
    timeoutSec: readNumberField(value, "timeout_sec") ?? readNumberField(value, "timeoutSec"),
    defaultOnTimeout: readStringField(value, "default_on_timeout") ?? readStringField(value, "defaultOnTimeout"),
    requestedAtMs: readNumberField(value, "requested_at_ms") ?? readNumberField(value, "requestedAtMs") ?? nowMs(),
  }
}

function activeInteractionsFromSession(session: Record<string, unknown>): unknown[] {
  if (!Object.prototype.hasOwnProperty.call(session, "active_interactions")) {
    return []
  }
  const active = session.active_interactions
  if (!Array.isArray(active)) {
    return []
  }
  return active.filter((interaction) => interaction && typeof interaction === "object" && !Array.isArray(interaction))
}

function normalizeTerminalRuntimeInteractionCustomChoice(
  value: unknown,
): TerminalRuntimeInteractionCustomChoice | null {
  if (!value || typeof value !== "object") {
    return null
  }
  const id = readStringField(value, "id")
  const label = readStringField(value, "label")
  if (!id || !label) {
    return null
  }
  return {
    id,
    label,
    placeholder: readStringField(value, "placeholder"),
    minLength: readNumberField(value, "min_length") ?? readNumberField(value, "minLength"),
    maxLength: readNumberField(value, "max_length") ?? readNumberField(value, "maxLength"),
    inputKind: readInputKind(value),
  }
}

function normalizeTerminalRuntimeInteractionChoice(value: unknown): TerminalRuntimeInteractionChoice | null {
  if (!value || typeof value !== "object") {
    return null
  }
  const id = readStringField(value, "id")
  const label = readStringField(value, "label")
  if (!id || !label) {
    return null
  }
  const style = readStringField(value, "style")
  return {
    id,
    label,
    reply: readStringField(value, "reply") ?? undefined,
    style: style === "primary" || style === "secondary" || style === "danger" ? style : null,
    ...((value as Record<string, unknown>).requires_passkey === true ? { requiresPasskey: true as const } : {}),
  }
}

export function terminalRuntimeInteractionFingerprint(interaction: TerminalRuntimeInteraction): string {
  return JSON.stringify({
    id: interaction.id,
    ...(interaction.requester ? {requester: interaction.requester} : {}),
    ...(interaction.kernelOperationId ? { kernelOperationId: interaction.kernelOperationId } : { agentId: interaction.agentId }),
    kind: interaction.kind,
    level: interaction.level,
    title: interaction.title,
    message: interaction.message,
    choices: interaction.choices.map((choice) => ({
      id: choice.id,
      label: choice.label,
      style: choice.style ?? null,
      ...(choice.requiresPasskey ? { requiresPasskey: true } : {}),
    })),
    customChoice: interaction.customChoice,
    ...(interaction.providerLogin ? {providerLogin: interaction.providerLogin} : {}),
    timeoutSec: interaction.timeoutSec,
    defaultOnTimeout: interaction.defaultOnTimeout,
  })
}

function readInputKind(value: unknown): "text" | "secret" {
  const inputKind = readStringField(value, "input_kind") ?? readStringField(value, "inputKind")
  return inputKind === "secret" ? "secret" : "text"
}

function rawField(value: object, name: string): unknown {
  return (value as Record<string, unknown>)[name]
}

function normalizeProviderLogin(value: unknown): RuntimeProviderLogin | null {
  if (!value || typeof value !== "object" || Array.isArray(value)) return null
  const record = value as Record<string, unknown>
  const login = record.login
  if (typeof record.kernel_id !== "string" || typeof record.terminal_output_base64 !== "string"
    || record.terminal_output_base64.length > 96 * 1024
    || !login || typeof login !== "object" || Array.isArray(login)) return null
  const start = login as Record<string, unknown>
  if (!["provider", "account_profile", "login_kind"].every(key => typeof start[key] === "string")) return null
  for (const key of ["login_id", "auth_url", "verification_url", "user_code"]) {
    if (start[key] != null && typeof start[key] !== "string") return null
  }
  return value as RuntimeProviderLogin
}
