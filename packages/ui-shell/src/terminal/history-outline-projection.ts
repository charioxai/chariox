// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import {
  terminalExternalProviderObservedSource,
} from "./external-provider-observation.js"
import type {
  TerminalOutputEntry,
  TerminalTurnState,
} from "./runtime-state.js"
import {
  CHARIOX_PROMPT_ORIGIN,
  terminalPromptOriginIsExternal,
} from "./prompt-origin.js"










export function reconcileObservedCopiesOfCharioxTurns(
  entriesByKey: Map<string, TerminalOutputEntry>,
  turns: Map<string, TerminalTurnState>,
): boolean {
  let changed = reconcileIdentifiedCharioxTurnCopies(entriesByKey, turns)
  const entryKeysByTurn = new Map<string, string[]>()
  const userPromptByTurn = new Map<string, TerminalOutputEntry>()
  for (const [key, entry] of entriesByKey) {
    const turnId = entry.turnId
    if (!turnId) continue
    let keys = entryKeysByTurn.get(turnId)
    if (!keys) { keys = []; entryKeysByTurn.set(turnId, keys) }
    keys.push(key)
    if (entry.role === "user" && !userPromptByTurn.has(turnId)) {
      userPromptByTurn.set(turnId, entry)
    }
  }
  for (const observedTurn of [...turns.values()]) {
    const observedPrompt = userPromptByTurn.get(observedTurn.id)
    if (!observedPrompt) {
      continue
    }
    const isExternalObservedPrompt = Boolean(
      terminalPromptOriginIsExternal(observedTurn.kernelPromptOrigin)
      || terminalPromptOriginIsExternal(observedPrompt.promptOrigin)
      || observedPrompt.source === terminalExternalProviderObservedSource,
    )
    const hasLegacyObservedIdentity = observedTurn.id.startsWith("observed-")
    const hasStructuredWorkflowHandoff = workflowHandoffPayloadFingerprint(observedPrompt.text) !== null
    const isIdentifiedCharioxPrompt = Boolean(
      observedTurn.kernelPromptId
      || observedPrompt.promptId
      || observedTurn.kernelSourceAttachmentId
      || observedPrompt.sourceAttachmentId,
    ) && !isExternalObservedPrompt
    if (
      isIdentifiedCharioxPrompt
      || (
        !isExternalObservedPrompt
        && !hasLegacyObservedIdentity
        && !hasStructuredWorkflowHandoff
      )
    ) {
      continue
    }
    let ownedTurn: TerminalTurnState | undefined
    let bestDelta = Infinity
    for (const candidate of turns.values()) {
      if (
        candidate.id === observedTurn.id
        || candidate.agentId !== observedTurn.agentId
        || terminalPromptOriginIsExternal(candidate.kernelPromptOrigin)
        || Math.abs(observedTurn.startedAtMs - candidate.startedAtMs) > 30_000
      ) {
        continue
      }
      const candidatePrompt = userPromptByTurn.get(candidate.id)
      if (!candidatePrompt || !terminalPromptCopiesMatch(candidatePrompt.text, observedPrompt.text)) {
        continue
      }
      const attachmentId = candidate.kernelSourceAttachmentId
      const workflowCopy = Boolean(
        attachmentId?.startsWith("workflow-run:")
        && observedPrompt.text.includes(attachmentId.slice("workflow-run:".length)),
      )
      const ownedCharioxPrompt = Boolean(
        candidate.kernelPromptId
        && (candidate.kernelPromptOrigin === CHARIOX_PROMPT_ORIGIN || attachmentId),
      )
      if (!workflowCopy && !ownedCharioxPrompt) {
        continue
      }
      const delta = Math.abs(candidate.startedAtMs - observedTurn.startedAtMs)
      if (!ownedTurn || delta < bestDelta || (delta === bestDelta && candidate.startedAtMs > ownedTurn.startedAtMs)) {
        ownedTurn = candidate
        bestDelta = delta
      }
    }
    if (!ownedTurn) {
      continue
    }
    const ownedPrompt = userPromptByTurn.get(ownedTurn.id)
    ownedTurn.kernelExternalProvider = undefined
    ownedTurn.kernelExternalProviderSessionId = undefined
    ownedTurn.kernelExternalProviderTurnId = undefined
    let ownedKeys = entryKeysByTurn.get(ownedTurn.id)
    if (!ownedKeys) { ownedKeys = []; entryKeysByTurn.set(ownedTurn.id, ownedKeys) }
    for (const key of ownedKeys) {
      const entry = entriesByKey.get(key)
      if (!entry) continue
      const updated = charioxOwnedEntryFromObservedCopy(entry, ownedTurn)
      entriesByKey.set(key, updated)
      if (updated.role === "user" && ownedPrompt === entry) {
        userPromptByTurn.set(ownedTurn.id, updated)
      }
    }
    const observedKeys = entryKeysByTurn.get(observedTurn.id) ?? []
    for (const key of observedKeys) {
      const entry = entriesByKey.get(key)
      if (!entry) continue
      entriesByKey.delete(key)
      if (entry.role === "user" && ownedPrompt) {
        continue
      }
      const retargeted = charioxOwnedEntryFromObservedCopy(entry, ownedTurn)
      if (ownedTurnHasEquivalentAssistant(entriesByKey, ownedKeys, retargeted)) {
        continue
      }
      const hadKey = entriesByKey.has(retargeted.key)
      entriesByKey.set(retargeted.key, retargeted)
      if (!hadKey) ownedKeys.push(retargeted.key)
      if (retargeted.role === "user" && !userPromptByTurn.has(ownedTurn.id)) {
        userPromptByTurn.set(ownedTurn.id, retargeted)
      }
    }
    entryKeysByTurn.delete(observedTurn.id)
    userPromptByTurn.delete(observedTurn.id)
    turns.delete(observedTurn.id)
    changed = true
  }
  return changed
}

function reconcileIdentifiedCharioxTurnCopies(
  entriesByKey: Map<string, TerminalOutputEntry>,
  turns: Map<string, TerminalTurnState>,
): boolean {
  let changed = false
  const entriesByTurn = new Map<string, TerminalOutputEntry[]>()
  for (const entry of entriesByKey.values()) {
    const turnId = entry.turnId
    if (!turnId) continue
    let list = entriesByTurn.get(turnId)
    if (!list) { list = []; entriesByTurn.set(turnId, list) }
    list.push(entry)
  }
  const promptIdentity = (turn: TerminalTurnState): string | null => {
    const turnEntries = entriesByTurn.get(turn.id) ?? []
    const prompt = turnEntries.find((entry) => entry.role === "user")
    if (
      terminalPromptOriginIsExternal(turn.kernelPromptOrigin)
      || terminalPromptOriginIsExternal(prompt?.promptOrigin)
      || prompt?.source === terminalExternalProviderObservedSource
    ) {
      return null
    }
    const identifiedPromptId = turn.kernelPromptId ?? prompt?.promptId
    if (identifiedPromptId) {
      return identifiedPromptId
    }
    if (prompt || turnEntries.some((entry) => (
      terminalPromptOriginIsExternal(entry.promptOrigin)
      || entry.source === terminalExternalProviderObservedSource
    ))) {
      return null
    }
    const continuationPromptIds = new Set<string>()
    for (const entry of turnEntries) {
      const trimmed = entry.promptId?.trim()
      if (trimmed) continuationPromptIds.add(trimmed)
    }
    return continuationPromptIds.size === 1
      ? continuationPromptIds.values().next().value ?? null
      : null
  }
  const copiesByPromptId = new Map<string, TerminalTurnState[]>()
  for (const turn of turns.values()) {
    const promptId = promptIdentity(turn)
    if (promptId) {
      let copies = copiesByPromptId.get(promptId)
      if (!copies) { copies = []; copiesByPromptId.set(promptId, copies) }
      copies.push(turn)
    }
  }
  for (const [promptId, copies] of copiesByPromptId) {
    if (copies.length < 2) {
      continue
    }
    const canonical = copies.find((turn) => turn.id === promptId)
      ?? copies.find((turn) => turn.historyObserved)
      ?? copies[0]
    let canonicalEntries = entriesByTurn.get(canonical.id)
    if (!canonicalEntries) { canonicalEntries = []; entriesByTurn.set(canonical.id, canonicalEntries) }
    for (const duplicate of copies) {
      if (duplicate === canonical) {
        continue
      }
      canonical.startedAtMs = Math.min(canonical.startedAtMs, duplicate.startedAtMs)
      canonical.lastEntryAtMs = Math.max(canonical.lastEntryAtMs, duplicate.lastEntryAtMs)
      if (duplicate.completedAtMs !== undefined) {
        canonical.completedAtMs = Math.max(canonical.completedAtMs ?? 0, duplicate.completedAtMs)
      }
      canonical.kernelObservedActive ||= duplicate.kernelObservedActive
      canonical.historyObserved ||= duplicate.historyObserved
      canonical.kernelPromptId ??= duplicate.kernelPromptId ?? promptId
      canonical.kernelProviderRunId ??= duplicate.kernelProviderRunId
      canonical.kernelSourceAttachmentId ??= duplicate.kernelSourceAttachmentId
      canonical.kernelPromptOrigin ??= duplicate.kernelPromptOrigin
      const duplicateEntries = entriesByTurn.get(duplicate.id)
      if (duplicateEntries) {
        for (const entry of duplicateEntries) {
          entry.turnId = canonical.id
          entry.promptId ??= promptId
          entry.promptOrigin ??= canonical.kernelPromptOrigin
          entry.providerRunId ??= canonical.kernelProviderRunId
          entry.sourceAttachmentId ??= canonical.kernelSourceAttachmentId
          canonicalEntries.push(entry)
        }
        entriesByTurn.delete(duplicate.id)
      }
      turns.delete(duplicate.id)
      changed = true
    }
  }
  return changed
}

function terminalPromptCopiesMatch(ownedPrompt: string, observedPrompt: string): boolean {
  if (ownedPrompt.trim() === observedPrompt.trim()) {
    return true
  }
  const ownedHandoff = workflowHandoffPayloadFingerprint(ownedPrompt)
  return ownedHandoff !== null && ownedHandoff === workflowHandoffPayloadFingerprint(observedPrompt)
}

function workflowHandoffPayloadFingerprint(text: string): string | null {
  const open = "<workflow-handoff-payloads>"
  const close = "</workflow-handoff-payloads>"
  const start = text.indexOf(open)
  if (start < 0) {
    return null
  }
  const payloadStart = start + open.length
  const end = text.indexOf(close, payloadStart)
  if (end < 0) {
    return null
  }
  try {
    return JSON.stringify(canonicalJsonValue(JSON.parse(text.slice(payloadStart, end).trim())))
  } catch {
    return null
  }
}

function canonicalJsonValue(value: unknown): unknown {
  if (Array.isArray(value)) {
    return value.map(canonicalJsonValue)
  }
  if (!value || typeof value !== "object") {
    return value
  }
  return Object.fromEntries(
    Object.entries(value as Record<string, unknown>)
      .sort(([left], [right]) => left.localeCompare(right))
      .map(([key, child]) => [key, canonicalJsonValue(child)]),
  )
}

function ownedTurnHasEquivalentAssistant(
  entriesByKey: ReadonlyMap<string, TerminalOutputEntry>,
  ownedKeys: readonly string[],
  incoming: TerminalOutputEntry,
): boolean {
  if (incoming.role !== "assistant") {
    return false
  }
  const incomingText = incoming.text.trim()
  for (const key of ownedKeys) {
    const candidate = entriesByKey.get(key)
    if (candidate && candidate.role === incoming.role && candidate.text.trim() === incomingText) {
      return true
    }
  }
  return false
}

function charioxOwnedEntryFromObservedCopy(
  entry: TerminalOutputEntry,
  ownedTurn: TerminalTurnState,
): TerminalOutputEntry {
  const {
    externalObservation: _externalObservation,
    externalProvider: _externalProvider,
    externalProviderSessionId: _externalProviderSessionId,
    externalProviderTurnId: _externalProviderTurnId,
    observedAtMs: _observedAtMs,
    source: _source,
    ...ownedEntry
  } = entry
  return {
    ...ownedEntry,
    turnId: ownedTurn.id,
    promptId: ownedTurn.kernelPromptId,
    promptOrigin: ownedTurn.kernelPromptOrigin ?? CHARIOX_PROMPT_ORIGIN,
    sourceAttachmentId: ownedTurn.kernelSourceAttachmentId,
    ...(entry.role === "user" ? { createdAtMs: ownedTurn.startedAtMs } : {}),
  }
}



// Protocol ≥508 kernels send a preview (a tool call's snapshot without output,
// or a thought's first line) so an unloaded row reads like the loaded one.
























// Protocol ≥508 kernels send one blob per thought (with a preview): one row
// each. Older kernels split a thought across blobs, merged per turn.
