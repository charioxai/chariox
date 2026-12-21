// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import {
  externalProviderObservedExactIdentityConflicts,
  externalProviderObservedExactIdentityMatches,
} from "./terminal/external-provider-observation.js"
import {
  normalizeTerminalPromptOrigin,
} from "./terminal/prompt-origin.js"

type TerminalUserPromptDedupeEntry = {
  readonly key: string
  readonly promptId?: string | null
  readonly promptOrigin?: string | null
  readonly sourceAttachmentId?: string | null
  readonly externalProvider?: string | null
  readonly externalProviderSessionId?: string | null
  readonly externalProviderTurnId?: string | null
  readonly text: string
  readonly createdAtMs?: number
  readonly attachmentCount?: number
}

const terminalUserPromptDuplicateWindowMs = 5 * 60 * 1_000

export function shouldReplaceTerminalUserPromptEntry(
  existing: TerminalUserPromptDedupeEntry,
  incoming: TerminalUserPromptDedupeEntry,
): boolean {
  if (matchingKernelPromptId(existing, incoming)) {
    return true
  }
  if (queuedPromptPromotionMatches(existing, incoming)) {
    return true
  }
  if (conflictingKernelPromptIds(existing, incoming)) {
    return false
  }
  if (observedCopyOfCharioxPrompt(existing, incoming)) {
    return true
  }
  if (conflictingPromptOrigins(existing, incoming)) {
    return false
  }
  if (matchingExternalProviderTurnIdentity(existing, incoming)) {
    return true
  }
  if (externalProviderObservedExactIdentityConflicts(existing, incoming)) {
    return false
  }
  if (!incomingUserPromptEntryCanReplace(incoming.key) || !existingUserPromptEntryCanBeReplaced(existing.key, incoming.key)) {
    return false
  }
  const normalizedText = normalizeTerminalUserPromptText(incoming.text)
  if (!normalizedText || normalizeTerminalUserPromptText(existing.text) !== normalizedText) {
    return false
  }
  if (
    (existing.attachmentCount ?? 0) !== (incoming.attachmentCount ?? 0)
    && !historyPromptCanReplaceAttachmentMismatch(existing.key, incoming.key)
  ) {
    return false
  }
  const incomingAt = incoming.createdAtMs ?? Date.now()
  const existingAt = existing.createdAtMs ?? incomingAt
  return Math.abs(existingAt - incomingAt) <= terminalUserPromptDuplicateWindowMs
}

function observedCopyOfCharioxPrompt(
  existing: TerminalUserPromptDedupeEntry,
  incoming: TerminalUserPromptDedupeEntry,
): boolean {
  const existingObserved = Boolean(existing.externalProvider && existing.externalProviderSessionId)
  const incomingObserved = Boolean(incoming.externalProvider && incoming.externalProviderSessionId)
  if (existingObserved === incomingObserved) {
    return false
  }
  const owned = existingObserved ? incoming : existing
  const observed = existingObserved ? existing : incoming
  if (
    !owned.sourceAttachmentId
    || !observed.externalProvider
    || !observed.externalProviderSessionId
  ) {
    return false
  }
  const normalizedText = normalizeTerminalUserPromptText(owned.text)
  if (!normalizedText || normalizeTerminalUserPromptText(observed.text) !== normalizedText) {
    return false
  }
  const incomingAt = incoming.createdAtMs ?? Date.now()
  const existingAt = existing.createdAtMs ?? incomingAt
  return Math.abs(existingAt - incomingAt) <= terminalUserPromptDuplicateWindowMs
}

function conflictingPromptOrigins(
  existing: TerminalUserPromptDedupeEntry,
  incoming: TerminalUserPromptDedupeEntry,
): boolean {
  const existingOrigin = normalizeTerminalPromptOrigin(existing.promptOrigin)
  const incomingOrigin = normalizeTerminalPromptOrigin(incoming.promptOrigin)
  return Boolean(existingOrigin && incomingOrigin && existingOrigin !== incomingOrigin)
}

function matchingKernelPromptId(
  existing: TerminalUserPromptDedupeEntry,
  incoming: TerminalUserPromptDedupeEntry,
): boolean {
  return Boolean(existing.promptId && incoming.promptId && existing.promptId === incoming.promptId)
}

function conflictingKernelPromptIds(
  existing: TerminalUserPromptDedupeEntry,
  incoming: TerminalUserPromptDedupeEntry,
): boolean {
  return Boolean(existing.promptId && incoming.promptId && existing.promptId !== incoming.promptId)
}

function queuedPromptPromotionMatches(
  existing: TerminalUserPromptDedupeEntry,
  incoming: TerminalUserPromptDedupeEntry,
): boolean {
  if (
    !existing.promptId
    || !incoming.promptId
    || isPendingPromptId(existing.promptId) === isPendingPromptId(incoming.promptId)
    || !existing.sourceAttachmentId
    || existing.sourceAttachmentId !== incoming.sourceAttachmentId
  ) {
    return false
  }
  const normalizedText = normalizeTerminalUserPromptText(incoming.text)
  if (!normalizedText || normalizeTerminalUserPromptText(existing.text) !== normalizedText) {
    return false
  }
  const incomingAt = incoming.createdAtMs ?? Date.now()
  const existingAt = existing.createdAtMs ?? incomingAt
  return Math.abs(existingAt - incomingAt) <= terminalUserPromptDuplicateWindowMs
}

function isPendingPromptId(value: string): boolean {
  return value.trim().startsWith("pending-prompt-")
}

function matchingExternalProviderTurnIdentity(
  existing: TerminalUserPromptDedupeEntry,
  incoming: TerminalUserPromptDedupeEntry,
): boolean {
  return externalProviderObservedExactIdentityMatches(existing, incoming)
}

export function terminalUserPromptReplacementDistanceMs(
  existing: TerminalUserPromptDedupeEntry,
  incoming: TerminalUserPromptDedupeEntry,
): number {
  const incomingAt = incoming.createdAtMs ?? Date.now()
  const existingAt = existing.createdAtMs ?? incomingAt
  return Math.abs(existingAt - incomingAt)
}

function incomingUserPromptEntryCanReplace(key: string): boolean {
  return key.startsWith("history:") || !key.startsWith("local-")
}

function existingUserPromptEntryCanBeReplaced(existingKey: string, incomingKey: string): boolean {
  if (existingKey.startsWith("local-") || existingKey.startsWith("steered-prompt:")) {
    return true
  }
  return incomingKey.startsWith("history:") && !existingKey.startsWith("history:")
}

function historyPromptCanReplaceAttachmentMismatch(existingKey: string, incomingKey: string): boolean {
  return incomingKey.startsWith("history:") && !existingKey.startsWith("history:")
}

function normalizeTerminalUserPromptText(value: string): string {
  return trimSingleTrailingNewline(value).trim()
}

function trimSingleTrailingNewline(text: string): string {
  return text.endsWith("\n") ? text.slice(0, -1) : text
}
