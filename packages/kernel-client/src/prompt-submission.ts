import type { PromptAttachmentPart, PromptReceipt, PromptSubmittedPayload, RuntimeSession } from "./kernel-types.js"
import type { TranscriptPromptMetadata } from "./transcript-entry-state.js"
import { sessionActivePromptIdForAgent } from "./session-prompt-identity.js"
import {
  sessionHasTurnWork,
  sessionProjectedStreamingAgentId,
  sessionQueuedPromptCount,
} from "./session-prompt-work.js"

export type PromptSubmissionAttachmentInput = Pick<PromptAttachmentPart, "url" | "mime" | "filename">

export type PromptAgentAliasRoute = {
  readonly alias: string
  readonly prompt: string
}

export type PromptSubmittedResponsePayload = PromptSubmittedPayload

export type PromptSubmitPreparationDecision =
  | { readonly action: "clear_empty" }
  | { readonly action: "workspace_shell" }
  | { readonly action: "instructions_editor_open" }
  | {
    readonly action: "continue"
    readonly trimmedPrompt: string
    readonly allowSlashCommandSubmission: boolean
  }

export type DetachedPromptBootstrapResult = "unhandled" | "handled" | "bootstrapped"

export type DetachedPromptSubmitDecision =
  | { readonly action: "flash_start_or_join_session" }
  | { readonly action: "flash_attachments_require_session" }
  | { readonly action: "bootstrap" }
  | { readonly action: "keep_bootstrap_handled" }
  | { readonly action: "submit_bootstrapped_prompt" }
  | { readonly action: "flash_no_session_and_clear" }

export function formatPromptSubmissionBody(rawPrompt: string): string {
  return rawPrompt.trim() ? (rawPrompt.endsWith("\n") ? rawPrompt : `${rawPrompt}\n`) : ""
}

export function formatPromptAgentAliasAddress(alias: string): string {
  const trimmedAlias = alias.trim()
  return /[\s"\\]/.test(trimmedAlias) ? `@${JSON.stringify(trimmedAlias)}` : `@${trimmedAlias}`
}

export function parsePromptAgentAliasRoute(prompt: string): PromptAgentAliasRoute | null {
  const leadingTrimmed = prompt.trimStart()
  if (!leadingTrimmed.startsWith("@")) {
    return null
  }
  const route = leadingTrimmed.slice(1)
  if (route.startsWith('"')) {
    const aliasEnd = quotedAliasEnd(route)
    if (aliasEnd === null) {
      return null
    }
    const remainder = route.slice(aliasEnd)
    if (remainder && !/^\s/.test(remainder)) {
      return null
    }
    try {
      const alias = JSON.parse(route.slice(0, aliasEnd))
      if (typeof alias !== "string" || !alias.trim()) {
        return null
      }
      return {
        alias,
        prompt: remainder.trimStart(),
      }
    } catch {
      return null
    }
  }
  const aliasEnd = route.search(/\s/)
  const alias = aliasEnd < 0 ? route : route.slice(0, aliasEnd)
  if (!alias) {
    return null
  }
  return {
    alias,
    prompt: aliasEnd < 0 ? "" : route.slice(aliasEnd).trimStart(),
  }
}

function quotedAliasEnd(route: string): number | null {
  let escaped = false
  for (let index = 1; index < route.length; index += 1) {
    const character = route[index]
    if (escaped) {
      escaped = false
    } else if (character === "\\") {
      escaped = true
    } else if (character === '"') {
      return index + 1
    }
  }
  return null
}

function hasPendingAttachments(count: number): boolean {
  return Number.isFinite(count) && count > 0
}

export function promptSubmitPreparationDecision(options: {
  readonly rawPrompt: string
  readonly pendingAttachmentCount: number
  readonly workflowScreenShowing: boolean
  readonly workspaceShellCommand: boolean
  readonly workflowNodeInstructionsEditorOpen: boolean
  readonly workflowCommandInput: boolean
}): PromptSubmitPreparationDecision {
  const trimmedPrompt = options.rawPrompt.trim()
  if (!trimmedPrompt && !hasPendingAttachments(options.pendingAttachmentCount)) {
    return { action: "clear_empty" }
  }
  if (options.workflowScreenShowing && options.workspaceShellCommand) {
    return { action: "workspace_shell" }
  }
  if (options.workflowNodeInstructionsEditorOpen && !trimmedPrompt.startsWith("/")) {
    return { action: "instructions_editor_open" }
  }
  return {
    action: "continue",
    trimmedPrompt,
    allowSlashCommandSubmission: !options.workflowScreenShowing || options.workflowCommandInput,
  }
}

export function detachedPromptSubmitDecision(options: {
  readonly trimmedPrompt: string
  readonly pendingAttachmentCount: number
  readonly bootstrapResult?: DetachedPromptBootstrapResult | null
  readonly attachedAfterBootstrap?: boolean
}): DetachedPromptSubmitDecision {
  if (options.trimmedPrompt.startsWith("/")) {
    return { action: "flash_start_or_join_session" }
  }
  if (hasPendingAttachments(options.pendingAttachmentCount)) {
    return { action: "flash_attachments_require_session" }
  }
  if (!options.bootstrapResult) {
    return { action: "bootstrap" }
  }
  if (options.bootstrapResult === "handled") {
    return { action: "keep_bootstrap_handled" }
  }
  if (options.bootstrapResult === "bootstrapped" && options.attachedAfterBootstrap) {
    return { action: "submit_bootstrapped_prompt" }
  }
  return { action: "flash_no_session_and_clear" }
}

export function promptSubmissionAttachmentsToParts(
  attachments: readonly PromptSubmissionAttachmentInput[],
): PromptAttachmentPart[] {
  return attachments.map((file) => ({
    url: file.url,
    mime: file.mime,
    filename: file.filename,
  }))
}

export function resolvePromptSubmissionTargetAgentId(options: {
  readonly requestedTargetAgentId?: string | null
  readonly hasAgent: (agentId: string) => boolean
}): string | null {
  const requestedTargetAgentId = options.requestedTargetAgentId ?? null
  return requestedTargetAgentId && options.hasAgent(requestedTargetAgentId)
    ? requestedTargetAgentId
    : null
}

export function promptSubmittedPayloadFromResponse(
  response: Record<string, unknown>,
): PromptSubmittedResponsePayload | null {
  const payload = response.PromptSubmitted
  return payload && typeof payload === "object" && !Array.isArray(payload)
    ? payload as PromptSubmittedResponsePayload
    : null
}

export function expectPromptSubmittedPayload(response: Record<string, unknown>): PromptSubmittedPayload {
  const payload = promptSubmittedPayloadFromResponse(response)
  if (!payload) {
    throw new Error("unexpected response variant: expected PromptSubmitted")
  }
  return payload as PromptSubmittedPayload
}

export function promptSubmissionOutcomeName(payload: { readonly outcome?: Record<string, unknown> | null }): string {
  const outcome = payload?.outcome
  if (!outcome || typeof outcome !== "object" || Array.isArray(outcome)) {
    return "unknown"
  }
  return Object.keys(outcome)[0] ?? "unknown"
}

export function promptSubmittedPromptIdFromResponse(
  response: Record<string, unknown>,
  targetAgentId: string,
): string | null {
  const payload = promptSubmittedPayloadFromResponse(response)
  return payload ? promptSubmissionPrompt(payload, targetAgentId)?.id ?? null : null
}

export function promptSubmissionTargetAgentId(payload: Pick<PromptSubmittedPayload, "outcome">): string | null {
  return promptSubmissionPrompt(payload)?.target_agent_id ?? null
}

export function promptSubmissionTranscriptMetadata(
  payload: Pick<PromptSubmittedPayload, "outcome">,
  targetAgentId: string | null,
): TranscriptPromptMetadata {
  const prompt = promptSubmissionPrompt(payload, targetAgentId)
  return prompt ? { promptId: prompt.id } : {}
}

export function promptSubmissionPrompt(
  payload: { readonly outcome?: Record<string, unknown> | null },
  targetAgentId?: string | null,
): PromptReceipt | null {
  const outcome = payload?.outcome
  if (!outcome || typeof outcome !== "object" || Array.isArray(outcome)) return null
  const variant = Object.hasOwn(outcome, "Started")
    ? outcome.Started
    : Object.hasOwn(outcome, "Queued")
      ? outcome.Queued
      : undefined
  if (!variant || typeof variant !== "object" || Array.isArray(variant)) return null
  const prompt = (variant as { prompt?: Partial<PromptReceipt> }).prompt
  if (
    !prompt
    || typeof prompt !== "object"
    || Array.isArray(prompt)
    || typeof prompt.id !== "string"
    || !prompt.id.trim()
    || typeof prompt.target_agent_id !== "string"
    || !prompt.target_agent_id.trim()
  ) {
    return null
  }
  return targetAgentId && prompt.target_agent_id !== targetAgentId ? null : prompt as PromptReceipt
}

export function formatPromptSubmissionStatusLine(options: {
  readonly outcomeName: string
  readonly activePromptId?: string | null
}): string {
  return options.outcomeName === "Queued"
    ? `Prompt queued behind ${options.activePromptId ?? "the active turn"}.`
    : "Prompt submitted."
}

export function promptSubmissionRuntimeState(options: {
  readonly session: RuntimeSession
  readonly outcomeName: string
  readonly submittedTargetAgentId?: string | null
}): {
  readonly streamingAgentId: string | null
  readonly working: boolean
} {
  const projectedStreamingAgentId = sessionProjectedStreamingAgentId(options.session)
  if (options.outcomeName === "Queued") {
    return {
      streamingAgentId: projectedStreamingAgentId,
      working: sessionHasTurnWork(options.session),
    }
  }
  return {
    streamingAgentId: projectedStreamingAgentId ?? options.submittedTargetAgentId ?? null,
    working: sessionHasTurnWork(options.session) || options.submittedTargetAgentId != null,
  }
}

export function promptSubmissionSuccessTransition(options: {
  readonly session: RuntimeSession
  readonly outcomeName: string
  readonly submittedTargetAgentId?: string | null
}): {
  readonly shouldAppendUserPrompt: boolean
  readonly activePromptId: string | null
  readonly queuedPromptCount: number
  readonly statusLine: string
  readonly streamingAgentId: string | null
  readonly working: boolean
} {
  const activePromptId = sessionActivePromptIdForAgent(options.session, options.submittedTargetAgentId)
  const runtimeState = promptSubmissionRuntimeState(options)
  return {
    shouldAppendUserPrompt: options.outcomeName !== "Queued",
    activePromptId,
    queuedPromptCount: sessionQueuedPromptCount(options.session, options.submittedTargetAgentId),
    statusLine: formatPromptSubmissionStatusLine({
      outcomeName: options.outcomeName,
      activePromptId,
    }),
    streamingAgentId: runtimeState.streamingAgentId,
    working: runtimeState.working,
  }
}

export function promptSubmissionFailureRuntimeState(session: RuntimeSession): {
  readonly streamingAgentId: string | null
  readonly working: boolean
} {
  return {
    streamingAgentId: sessionProjectedStreamingAgentId(session),
    working: sessionHasTurnWork(session),
  }
}

export function promptSubmissionFailureTransition(options: {
  readonly session: RuntimeSession
  readonly submittingAgentId?: string | null
}): {
  readonly clearBusyAgentId: string | null
  readonly submittingAgentId: null
  readonly submitting: false
  readonly streamingAgentId: string | null
  readonly working: boolean
} {
  const runtimeState = promptSubmissionFailureRuntimeState(options.session)
  return {
    clearBusyAgentId: options.submittingAgentId ?? null,
    submittingAgentId: null,
    submitting: false,
    streamingAgentId: runtimeState.streamingAgentId,
    working: runtimeState.working,
  }
}
