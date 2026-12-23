// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import type {
  TerminalAgentState,
  TerminalOutputEntry,
  TerminalTurnState,
  TerminalUserPromptDuplicate,
} from "./runtime-state.js"
import {
  externalProviderObservedDisambiguatedKey,
  externalProviderObservedExactIdentityConflicts,
  externalProviderObservedExactIdentityMatches,
  isExternalProviderObservedSource,
  type ExternalProviderObservedIdentityFields,
  mergeExternalProviderObservedTranscriptFields,
  mergeExternalProviderObservedSource,
} from "./external-provider-observation.js"
import {
  shouldReplaceTerminalUserPromptEntry,
  terminalUserPromptReplacementDistanceMs,
} from "../terminal-user-prompt-dedupe.js"
import {
  isTerminalHistoryId,
  terminalHistorySequenceIdPrefix,
  terminalHistorySequenceFromSourceEntryId,
} from "./terminal-history-identity.js"
import {
  compareTerminalHistoryOutputEntries,
  terminalOutputHistorySequence,
} from "./history-output-ordering.js"
import {
  terminalOutputEntryText,
} from "./terminal-output-entry-text.js"
import {
  terminalPromptOriginIsExternal,
} from "./prompt-origin.js"
import {
  hasTerminalTurnId,
} from "./turn-state.js"

type ReplaceDuplicateTerminalUserPromptEntryOptions = {
  nowMs: () => number
  noteTurnEntryAt?: (turnId: string, createdAtMs: number) => void
}

type TerminalEquivalentOutputEntry = {
  readonly key: string
  readonly entry: TerminalOutputEntry
  readonly previousTurnId?: string
}

type AssignMatchingUntrackedTerminalOutputEntriesOptions = {
  readonly turnId: string
  readonly promptId?: string | null
  readonly providerRunId?: string | null
  readonly externalProvider?: string | null
  readonly externalProviderSessionId?: string | null
  readonly externalProviderTurnId?: string | null
  readonly nowMs: () => number
  readonly noteTurnEntryAt?: (turnId: string, createdAtMs: number) => void
}

type RetargetEquivalentTerminalOutputTurnSiblingsOptions = {
  readonly nowMs: () => number
  readonly noteTurnEntryAt?: (turnId: string, createdAtMs: number) => void
}

type MergeTerminalOutputEntryOptions = {
  readonly text?: "append" | "replace" | "preserve"
}

type TerminalExistingOutputEntryMergeOptions = {
  readonly append?: boolean
  readonly replace?: boolean
  readonly turnId?: string
  readonly createdAtMs: number
}

type TerminalExistingOutputEntryMergeResult = {
  readonly applied: boolean
  readonly patchCandidate: boolean
}

type TerminalHistoryBlobReplacementSnapshot = {
  readonly entryKey: string
  readonly placeholder: TerminalOutputEntry
  readonly previousEntries: readonly [string, TerminalOutputEntry][]
  readonly previousKeys: ReadonlySet<string>
}

type TerminalHistoryBlobReplacementResult = {
  readonly insertedKeys: readonly string[]
}

function mergedTerminalOutputEntriesForProjection(
  entries: readonly TerminalOutputEntry[],
): readonly TerminalOutputEntry[] {
  const entriesByKey = new Map<string, TerminalOutputEntry>()
  for (const entry of entries) {
    const projected = cloneTerminalOutputEntry(entry)
    const existing = entriesByKey.get(projected.key)
    if (existing) {
      if (externalProviderObservedExactIdentityConflicts(existing, projected)) {
        const disambiguated = disambiguatedExternalProjectionEntry(projected, entriesByKey)
        entriesByKey.set(disambiguated.key, disambiguated)
        continue
      }
      mergeTerminalOutputEntry(projected, existing)
    }
    const equivalent = existing ?? equivalentTerminalProjectionOutputEntry(entriesByKey, projected)
    if (equivalent && equivalent.key !== projected.key) {
      mergeTerminalOutputEntry(equivalent, projected, {
        text: terminalEquivalentProjectionTextPolicy(equivalent, projected),
      })
      equivalent.createdAtMs = equivalent.createdAtMs ?? projected.createdAtMs
      continue
    }
    entriesByKey.set(projected.key, projected)
  }
  return [...entriesByKey.entries()]
    .sort((left, right) => compareTerminalOutputEntriesForProjection(left[1], right[1], left[0], right[0]))
    .map(([, entry]) => entry)
}

function equivalentTerminalProjectionOutputEntry(
  entriesByKey: ReadonlyMap<string, TerminalOutputEntry>,
  incoming: TerminalOutputEntry,
): TerminalOutputEntry | null {
  if (incoming.role === "user" && incoming.promptRole === "steering") {
    for (const existing of entriesByKey.values()) {
      if (terminalSteeringPromptEntriesRepresentSameEvent(existing, incoming)) {
        return existing
      }
    }
    return null
  }
  if (incoming.role === "user") {
    const incomingPrompt = terminalUserPromptDedupeEntry(incoming)
    for (const existing of entriesByKey.values()) {
      if (
        existing.role !== "user"
        || existing.promptRole === "steering"
        || existing.agentId !== incoming.agentId
        || externalProviderObservedExactIdentityConflicts(existing, incoming)
      ) {
        continue
      }
      const existingPrompt = terminalUserPromptDedupeEntry(existing)
      if (
        shouldReplaceTerminalUserPromptEntry(existingPrompt, incomingPrompt)
        || shouldReplaceTerminalUserPromptEntry(incomingPrompt, existingPrompt)
      ) {
        return existing
      }
    }
    return null
  }
  if (incoming.role === "error") {
    const fingerprint = terminalProviderErrorFingerprint(incoming)
    if (!fingerprint) {
      return null
    }
    for (const existing of entriesByKey.values()) {
      if (
        existing.role === "error"
        && existing.agentId === incoming.agentId
        && terminalProviderErrorRunIdentityMatches(existing, incoming)
        && (!existing.turnId || !incoming.turnId || existing.turnId === incoming.turnId)
        && (!existing.promptId || !incoming.promptId || existing.promptId === incoming.promptId)
        && terminalProviderErrorFingerprint(existing) === fingerprint
      ) {
        return existing
      }
    }
    return null
  }
  if (
    (incoming.role !== "assistant" && incoming.role !== "reasoning" && incoming.role !== "tool")
    || !incoming.providerRunId
    || !hasTerminalTurnId(incoming.turnId)
  ) {
    return null
  }
  for (const existing of entriesByKey.values()) {
    const matchingOutputIdentity = Boolean(
      existing.outputIdentity
      && incoming.outputIdentity
      && existing.outputIdentity === incoming.outputIdentity,
    )
    const matchingExactOutputIdentity = terminalOutputEntriesShareExactOutputIdentity(existing, incoming)
    if (
      existing.role !== incoming.role
      || existing.agentId !== incoming.agentId
      || existing.turnId !== incoming.turnId
      || externalProviderObservedExactIdentityConflicts(existing, incoming)
      || (
        incoming.role !== "tool"
        && !matchingExactOutputIdentity
        && !existing.text.includes(incoming.text)
        && !incoming.text.includes(existing.text)
      )
      || (!matchingOutputIdentity && !coveredProviderOutputSiblings(existing, incoming))
      || (!matchingExactOutputIdentity && terminalOutputEntriesCrossTool(entriesByKey.values(), existing, incoming))
    ) {
      continue
    }
    return existing
  }
  return null
}

function terminalEquivalentProjectionTextPolicy(
  existing: TerminalOutputEntry,
  incoming: TerminalOutputEntry,
): MergeTerminalOutputEntryOptions["text"] {
  if (terminalOutputEntriesShareExactOutputIdentity(existing, incoming)) {
    return incoming.text.length > existing.text.length ? "replace" : "preserve"
  }
  if (existing.role === "tool" && incoming.role === "tool") {
    const existingHasHistory = terminalOutputEntryHasHistorySource(existing)
    const incomingHasHistory = terminalOutputEntryHasHistorySource(incoming)
    if (existingHasHistory !== incomingHasHistory) {
      return incomingHasHistory ? "replace" : "preserve"
    }
  }
  return incoming.text.includes(existing.text) ? "replace" : "preserve"
}

function terminalOutputEntryHasHistorySource(entry: TerminalOutputEntry): boolean {
  return [...(entry.sourceEntryIds ?? [])].some(isTerminalHistoryId)
}

function disambiguatedExternalProjectionEntry(
  entry: TerminalOutputEntry,
  entriesByKey: ReadonlyMap<string, TerminalOutputEntry>,
): TerminalOutputEntry {
  return {
    ...entry,
    key: externalProviderObservedDisambiguatedKey(entry.key, entry, (key) => entriesByKey.has(key)),
  }
}

export function terminalOutputEntriesForTurnRender(
  entries: readonly TerminalOutputEntry[],
  turns: ReadonlyMap<string, TerminalTurnState>,
): TerminalOutputEntry[] {
  return [...mergedTerminalOutputEntriesForProjection(entries)]
    .filter((entry) => entry.historyBlob?.reconcilingLiveEntries !== true)
    .sort((left, right) =>
      compareTerminalOutputEntriesForTurnRender(left, right, left.key, right.key, turns),
    )
}

export function terminalOutputEntriesForAgentTurnRender(
  agent: Pick<TerminalAgentState, "entries">,
  turns: ReadonlyMap<string, TerminalTurnState>,
): TerminalOutputEntry[] {
  return terminalOutputEntriesForTurnRender(
    [...agent.entries.values()],
    turns,
  )
}

function compareTerminalOutputEntriesForProjection(
  left: TerminalOutputEntry,
  right: TerminalOutputEntry,
  leftKey: string,
  rightKey: string,
): number {
  if (hasTerminalTurnId(left.turnId) && hasTerminalTurnId(right.turnId) && left.turnId === right.turnId) {
    const steeringOrder = compareSameTurnSteeringEntries(left, right)
    if (steeringOrder !== 0) {
      return steeringOrder
    }
  }
  return compareTerminalHistoryOutputEntries(left, right, leftKey, rightKey)
}

export function beginTerminalHistoryBlobEntryReplacement(
  agent: TerminalAgentState,
  entryKey: string,
): TerminalHistoryBlobReplacementSnapshot | null {
  const placeholder = agent.entries.get(entryKey) ?? null
  if (!placeholder?.historyBlob) {
    return null
  }
  const previousEntries = [...agent.entries]
  const previousKeys = new Set(agent.entries.keys())
  agent.entries.delete(entryKey)
  return {
    entryKey,
    placeholder,
    previousEntries,
    previousKeys,
  }
}

export function finishTerminalHistoryBlobEntryReplacement(
  agent: TerminalAgentState,
  snapshot: TerminalHistoryBlobReplacementSnapshot,
): TerminalHistoryBlobReplacementResult {
  const insertedEntries = [...agent.entries].filter(([key]) => !snapshot.previousKeys.has(key))
  const currentEntries = new Map(agent.entries)
  agent.entries.clear()
  for (const [key, entry] of snapshot.previousEntries) {
    if (key === snapshot.entryKey) {
      for (const [insertedKey, insertedEntry] of insertedEntries) {
        const existing = agent.entries.get(insertedKey)
        if (existing) {
          mergeTerminalOutputEntry(existing, insertedEntry, { text: "append" })
        } else {
          agent.entries.set(insertedKey, insertedEntry)
        }
      }
      continue
    }
    const current = currentEntries.get(key) ?? entry
    agent.entries.set(key, current)
  }
  return {
    insertedKeys: insertedEntries.map(([key]) => key),
  }
}

export function findDuplicateTerminalUserPromptEntry(
  agent: TerminalAgentState,
  entry: TerminalOutputEntry,
): TerminalUserPromptDuplicate | null {
  if (entry.role !== "user" || entry.turnTracking === "none") {
    return null
  }
  let duplicate: TerminalUserPromptDuplicate | null = null
  let duplicateDistance = Number.POSITIVE_INFINITY
  const incoming = terminalUserPromptDedupeEntry(entry)
  for (const [key, existing] of agent.entries) {
    if (key === entry.key || existing.role !== "user") {
      continue
    }
    const candidate = terminalUserPromptDedupeEntry(existing, key)
    const sameSteeringEvent = terminalSteeringPromptEntriesRepresentSameEvent(existing, entry)
    if (
      entry.promptRole === "steering"
        ? !sameSteeringEvent
        : !shouldReplaceTerminalUserPromptEntry(candidate, incoming)
    ) {
      continue
    }
    const distance = terminalUserPromptReplacementDistanceMs(candidate, incoming)
    if (distance >= duplicateDistance) {
      continue
    }
    duplicate = { key, entry: existing }
    duplicateDistance = distance
  }
  return duplicate
}

function terminalSteeringPromptEntriesRepresentSameEvent(
  existing: TerminalOutputEntry,
  incoming: TerminalOutputEntry,
): boolean {
  if (
    existing.promptRole !== "steering"
    || incoming.promptRole !== "steering"
    || existing.text.trim() !== incoming.text.trim()
  ) {
    return false
  }
  const existingIdentity = terminalSteeringPromptEventIdentity(existing)
  const incomingIdentity = terminalSteeringPromptEventIdentity(incoming)
  return Boolean(existingIdentity && incomingIdentity && existingIdentity === incomingIdentity)
}

function terminalSteeringPromptEventIdentity(entry: TerminalOutputEntry): string | null {
  for (const value of [entry.outputIdentity, entry.key]) {
    const markerIndex = value?.lastIndexOf("steering-prompt:") ?? -1
    if (value && markerIndex >= 0) {
      return value.slice(markerIndex + "steering-prompt:".length).trim() || null
    }
  }
  const optimisticPrefix = entry.agentId
    ? `steered-prompt:${entry.agentId}:`
    : "steered-prompt:"
  if (entry.key.startsWith(optimisticPrefix)) {
    return entry.key.slice(optimisticPrefix.length).trim() || null
  }
  return entry.promptId?.trim() || null
}

export function replaceDuplicateTerminalUserPromptEntry(
  agent: TerminalAgentState,
  duplicate: TerminalUserPromptDuplicate,
  entry: TerminalOutputEntry,
  options: ReplaceDuplicateTerminalUserPromptEntryOptions,
): TerminalOutputEntry {
  const keepSteeringDisplayEntry = duplicate.entry.promptRole === "steering"
  const keepCharioxOwnedPrompt = !duplicate.entry.externalProvider
    && Boolean(entry.externalProvider)
    && Boolean(duplicate.entry.sourceAttachmentId)
    && !terminalPromptOriginIsExternal(duplicate.entry.promptOrigin)
  const replacementKey = keepSteeringDisplayEntry || keepCharioxOwnedPrompt ? duplicate.key : entry.key
  const turnId = keepCharioxOwnedPrompt
    ? duplicate.entry.turnId ?? entry.turnId
    : isHistoryEntry(entry) && hasTerminalTurnId(entry.turnId)
      ? entry.turnId
      : duplicate.entry.turnId ?? entry.turnId
  const createdAtMs = duplicate.entry.createdAtMs ?? entry.createdAtMs ?? options.nowMs()
  const merged: TerminalOutputEntry = keepCharioxOwnedPrompt
    ? {
        ...entry,
        ...duplicate.entry,
        key: replacementKey,
        turnId,
        createdAtMs,
        text: terminalOutputEntryText(duplicate.entry.role, duplicate.entry.text),
        attachments: richerTerminalOutputEntryAttachments(duplicate.entry, entry),
      }
    : {
        ...duplicate.entry,
        ...entry,
        key: replacementKey,
        promptRole: keepSteeringDisplayEntry ? "steering" : entry.promptRole,
        turnId,
        createdAtMs,
        text: terminalOutputEntryText(entry.role, entry.text),
        attachments: richerTerminalOutputEntryAttachments(duplicate.entry, entry),
      }
  mergeTerminalOutputEntrySourceIds(merged, entry)
  const entries = [...agent.entries]
  agent.entries.clear()
  for (const [key, value] of entries) {
    if (key === duplicate.key) {
      agent.entries.set(replacementKey, merged)
    } else {
      agent.entries.set(key, value)
    }
  }
  if (hasTerminalTurnId(turnId) && merged.turnTracking !== "none") {
    options.noteTurnEntryAt?.(turnId, createdAtMs)
  }
  return merged
}

function terminalOutputEntryAlreadyApplied(
  existing: TerminalOutputEntry,
  incoming: TerminalOutputEntry,
): boolean {
  if (!existing.sourceEntryIds || !incoming.sourceEntryIds) {
    return false
  }
  for (const sourceEntryId of incoming.sourceEntryIds) {
    if (existing.sourceEntryIds.has(sourceEntryId)) {
      return true
    }
  }
  return false
}

export function applyTerminalExistingOutputEntryMerge(
  existing: TerminalOutputEntry,
  incoming: TerminalOutputEntry,
  options: TerminalExistingOutputEntryMergeOptions,
): TerminalExistingOutputEntryMergeResult {
  const patchCandidate = Boolean(options.append && !options.replace)
  if (patchCandidate && terminalOutputEntryAlreadyApplied(existing, incoming)) {
    return {
      applied: false,
      patchCandidate,
    }
  }
  mergeTerminalOutputEntry(existing, incoming, {
    text: patchCandidate ? "append" : "replace",
  })
  existing.turnId = options.turnId
  existing.createdAtMs = existing.createdAtMs ?? options.createdAtMs
  return {
    applied: true,
    patchCandidate,
  }
}


export function assignMatchingUntrackedTerminalOutputEntriesToTurn(
  agent: TerminalAgentState,
  promptEntry: TerminalOutputEntry,
  options: AssignMatchingUntrackedTerminalOutputEntriesOptions,
): number {
  const promptId = promptEntry.promptId ?? options.promptId
  const providerRunId = promptEntry.providerRunId ?? options.providerRunId
  const externalIdentity = terminalTurnAssignmentExternalIdentity(promptEntry, options)
  const hasPromptId = hasTerminalPromptIdentity(promptId)
  const canonicalPromptIdentity = normalizedTerminalPromptIdentity(options.promptId)
    ?? terminalOutputEntryCanonicalPromptIdentity(promptEntry)
  const hasProviderRunId = Boolean(providerRunId)
  const hasExternalIdentity = terminalTurnAssignmentHasExactExternalIdentity(externalIdentity)
  if (!hasPromptId && !hasProviderRunId && !hasExternalIdentity) {
    return 0
  }
  let assigned = 0
  for (const entry of agent.entries.values()) {
    if (
      entry.key === promptEntry.key
      || entry.role === "user"
      || hasTerminalTurnId(entry.turnId)
      || entry.turnTracking === "none"
    ) {
      continue
    }
    const matchesPrompt = hasPromptId && entry.promptId === promptId
    const matchesProviderRun = hasProviderRunId && (
      entry.providerRunId === providerRunId
      || entry.outputIdentity?.startsWith(`${providerRunId}:`) === true
    )
    const matchesExternalIdentity = hasExternalIdentity
      && externalProviderObservedExactIdentityMatches(entry, externalIdentity)
    if (externalProviderObservedExactIdentityConflicts(entry, externalIdentity)) {
      continue
    }
    const entryCanonicalPromptIdentity = terminalOutputEntryCanonicalPromptIdentity(entry)
    if (
      canonicalPromptIdentity
      && entryCanonicalPromptIdentity
      && canonicalPromptIdentity !== entryCanonicalPromptIdentity
    ) {
      continue
    }
    if (!matchesPrompt && !matchesProviderRun && !matchesExternalIdentity) {
      continue
    }
    entry.turnId = options.turnId
    applyTerminalOutputTurnAssignmentMetadata(entry, {
      promptId,
      promptOrigin: promptEntry.promptOrigin,
      sourceAttachmentId: promptEntry.sourceAttachmentId,
      providerRunId,
      externalProvider: externalIdentity.externalProvider,
      externalProviderSessionId: externalIdentity.externalProviderSessionId,
      externalProviderTurnId: externalIdentity.externalProviderTurnId,
    })
    options.noteTurnEntryAt?.(options.turnId, entry.createdAtMs ?? options.nowMs())
    assigned += 1
  }
  return assigned
}

function hasTerminalPromptIdentity(value: string | null | undefined): value is string {
  return value !== null && value !== undefined
}

function terminalOutputEntryCanonicalPromptIdentity(entry: TerminalOutputEntry): string | null {
  const promptId = normalizedTerminalPromptIdentity(entry.promptId)
  if (promptId) {
    return promptId
  }
  if (
    isHistoryEntry(entry)
    && hasTerminalTurnId(entry.turnId)
    && !isTerminalHistoryId(entry.turnId)
  ) {
    return entry.turnId.trim() || null
  }
  return null
}

function terminalOutputEntriesHaveCanonicalPromptConflict(
  left: TerminalOutputEntry,
  right: TerminalOutputEntry,
): boolean {
  const leftIdentity = terminalOutputEntryCanonicalPromptIdentity(left)
  const rightIdentity = terminalOutputEntryCanonicalPromptIdentity(right)
  return Boolean(leftIdentity && rightIdentity && leftIdentity !== rightIdentity)
}

function normalizedTerminalPromptIdentity(value: string | null | undefined): string | null {
  const normalized = value?.trim() ?? ""
  return normalized || null
}

function terminalTurnAssignmentExternalIdentity(
  promptEntry: TerminalOutputEntry,
  options: AssignMatchingUntrackedTerminalOutputEntriesOptions,
): ExternalProviderObservedIdentityFields {
  const externalProvider = promptEntry.externalProvider ?? options.externalProvider
  const externalProviderSessionId = promptEntry.externalProviderSessionId ?? options.externalProviderSessionId
  const externalProviderTurnId = promptEntry.externalProviderTurnId ?? options.externalProviderTurnId
  return {
    ...(externalProvider !== undefined ? { externalProvider } : {}),
    ...(externalProviderSessionId !== undefined ? { externalProviderSessionId } : {}),
    ...(externalProviderTurnId !== undefined ? { externalProviderTurnId } : {}),
  }
}

function terminalTurnAssignmentHasExactExternalIdentity(
  identity: ExternalProviderObservedIdentityFields,
): boolean {
  return externalProviderObservedExactIdentityMatches(identity, identity)
}

export function retargetEquivalentTerminalOutputTurnSiblings(
  agent: TerminalAgentState,
  equivalentOutput: TerminalEquivalentOutputEntry,
  canonicalEntry: TerminalOutputEntry,
  options: RetargetEquivalentTerminalOutputTurnSiblingsOptions,
): number {
  if (
    !hasTerminalTurnId(canonicalEntry.turnId)
    || !hasTerminalTurnId(equivalentOutput.previousTurnId)
    || canonicalEntry.turnId === equivalentOutput.previousTurnId
  ) {
    return 0
  }
  let retargeted = 0
  const oldTurnId = equivalentOutput.previousTurnId
  for (const sibling of agent.entries.values()) {
    if (
      sibling.key === equivalentOutput.key
      || sibling.role === "user"
      || sibling.turnId !== oldTurnId
      || sibling.turnTracking === "none"
      || terminalOutputEntriesHaveCanonicalPromptConflict(sibling, canonicalEntry)
      || externalProviderObservedExactIdentityConflicts(sibling, canonicalEntry)
    ) {
      continue
    }
    sibling.turnId = canonicalEntry.turnId
    applyTerminalOutputTurnAssignmentMetadata(sibling, canonicalEntry)
    options.noteTurnEntryAt?.(canonicalEntry.turnId, sibling.createdAtMs ?? options.nowMs())
    retargeted += 1
  }
  return retargeted
}

function applyTerminalOutputTurnAssignmentMetadata(
  entry: TerminalOutputEntry,
  metadata: Pick<TerminalOutputEntry,
    | "promptId"
    | "promptOrigin"
    | "sourceAttachmentId"
    | "providerRunId"
    | "externalProvider"
    | "externalProviderSessionId"
    | "externalProviderTurnId"
  >,
): void {
  if (entry.promptId === undefined && metadata.promptId !== undefined) {
    entry.promptId = metadata.promptId
  }
  if (entry.promptOrigin === undefined && metadata.promptOrigin !== undefined) {
    entry.promptOrigin = metadata.promptOrigin
  }
  if (entry.sourceAttachmentId === undefined && metadata.sourceAttachmentId !== undefined) {
    entry.sourceAttachmentId = metadata.sourceAttachmentId
  }
  if (entry.providerRunId === undefined && metadata.providerRunId !== undefined) {
    entry.providerRunId = metadata.providerRunId
  }
  if (entry.externalProvider === undefined && metadata.externalProvider !== undefined) {
    entry.externalProvider = metadata.externalProvider
  }
  if (entry.externalProviderSessionId === undefined && metadata.externalProviderSessionId !== undefined) {
    entry.externalProviderSessionId = metadata.externalProviderSessionId
  }
  if (entry.externalProviderTurnId === undefined && metadata.externalProviderTurnId !== undefined) {
    entry.externalProviderTurnId = metadata.externalProviderTurnId
  }
}

function mergeTerminalOutputEntrySourceIds(
  existing: TerminalOutputEntry,
  incoming: TerminalOutputEntry,
): void {
  if (!incoming.sourceEntryIds) {
    return
  }
  existing.sourceEntryIds ??= new Set()
  for (const sourceEntryId of incoming.sourceEntryIds) {
    existing.sourceEntryIds.add(sourceEntryId)
  }
}

function mergeTerminalOutputEntryHydratedBlobIds(
  existing: TerminalOutputEntry,
  incoming: TerminalOutputEntry,
): void {
  if (!incoming.hydratedHistoryBlobIds) {
    return
  }
  existing.hydratedHistoryBlobIds ??= new Set()
  for (const blobId of incoming.hydratedHistoryBlobIds) {
    existing.hydratedHistoryBlobIds.add(blobId)
  }
}

export function mergeTerminalOutputEntry(
  existing: TerminalOutputEntry,
  incoming: TerminalOutputEntry,
  options: MergeTerminalOutputEntryOptions = {},
): void {
  if (options.text === "append") {
    existing.text = unseenPersistedDelta(existing, incoming)
      ? existing.text + incoming.text
      : appendTerminalOutputEntryText(existing.text, incoming.text)
  } else if (options.text === "replace") {
    existing.text = incoming.text
  }
  existing.sourceText = incoming.sourceText ?? existing.sourceText
  mergeTerminalOutputEntryAttachments(existing, incoming)
  mergeTerminalOutputEntryDurableMetadata(existing, incoming)
  mergeTerminalOutputEntrySourceIds(existing, incoming)
  mergeTerminalOutputEntryHydratedBlobIds(existing, incoming)
  mergeTerminalHistoryBlobEntry(existing, incoming, options.text === "replace")
}

function mergeTerminalOutputEntryDurableMetadata(
  existing: TerminalOutputEntry,
  incoming: TerminalOutputEntry,
): void {
  existing.turnId ??= incoming.turnId
  existing.promptId ??= incoming.promptId
  existing.promptOrigin ??= incoming.promptOrigin
  existing.promptRole ??= incoming.promptRole
  existing.promptAuthor ??= incoming.promptAuthor
  existing.providerRunId ??= incoming.providerRunId
  existing.sourceAttachmentId ??= incoming.sourceAttachmentId
  existing.createdAtMs ??= incoming.createdAtMs
  existing.historyTurnSummary ||= incoming.historyTurnSummary
  existing.source = mergeExternalProviderObservedSource(existing.source, incoming.source)
  existing.outputIdentity ??= incoming.outputIdentity
  mergeExternalProviderObservedTranscriptFields(existing, incoming)
}

export function mergeTerminalOutputEntryAttachments(
  existing: TerminalOutputEntry,
  incoming: TerminalOutputEntry,
): void {
  const attachments = richerTerminalOutputEntryAttachments(existing, incoming)
  if (!attachments) {
    return
  }
  existing.attachments = attachments
}

export function mergeTerminalHistoryBlobEntry(
  existing: TerminalOutputEntry,
  incoming: TerminalOutputEntry,
  replace = false,
): void {
  if (
    existing.role !== "reasoning"
    || incoming.role !== "reasoning"
    || !existing.historyBlob
    || !incoming.historyBlob
  ) {
    return
  }
  if (replace) {
    existing.text = incoming.historyBlob.summary
    existing.historyBlob = {
      ...incoming.historyBlob,
      blobIds: uniqueHistoryBlobIds(incoming.historyBlob.blobIds ?? [incoming.historyBlob.blobId]),
    }
    return
  }
  const summary = appendHistoryBlobSummary(existing.historyBlob.summary, incoming.historyBlob.summary)
  existing.text = summary
  existing.historyBlob = {
    ...existing.historyBlob,
    summary,
    totalChars: existing.historyBlob.totalChars + incoming.historyBlob.totalChars,
    blobIds: uniqueHistoryBlobIds([
      ...(existing.historyBlob.blobIds ?? [existing.historyBlob.blobId]),
      ...(incoming.historyBlob.blobIds ?? [incoming.historyBlob.blobId]),
    ]),
    loaded: false,
    loading: existing.historyBlob.loading || incoming.historyBlob.loading,
    error: existing.historyBlob.error ?? incoming.historyBlob.error,
  }
}

function terminalUserPromptDedupeEntry(entry: TerminalOutputEntry, key = entry.key) {
  return {
    key,
    promptId: entry.promptId,
    promptOrigin: entry.promptOrigin,
    sourceAttachmentId: entry.sourceAttachmentId,
    externalProvider: entry.externalProvider,
    externalProviderSessionId: entry.externalProviderSessionId,
    externalProviderTurnId: entry.externalProviderTurnId,
    text: entry.text,
    createdAtMs: entry.createdAtMs,
    attachmentCount: entry.attachments?.length ?? 0,
  }
}

function cloneTerminalOutputEntry(entry: TerminalOutputEntry): TerminalOutputEntry {
  const cloned = {
    ...entry,
    ...(entry.sourceEntryIds ? { sourceEntryIds: new Set(entry.sourceEntryIds) } : {}),
    ...(entry.hydratedHistoryBlobIds
      ? { hydratedHistoryBlobIds: new Set(entry.hydratedHistoryBlobIds) }
      : {}),
  }
  if (cloned.role === "error") {
    cloned.text = terminalProviderErrorMessageCore(cloned.text)
  }
  return cloned
}

function terminalProviderErrorFingerprint(entry: TerminalOutputEntry): string | null {
  if (entry.role !== "error" || !entry.agentId) {
    return null
  }
  const core = terminalProviderErrorMessageCore(entry.text)
    .toLowerCase()
    .replace(/\s+/g, " ")
    .trim()
  return core || null
}

function terminalProviderErrorRunIdentityMatches(
  existing: TerminalOutputEntry,
  incoming: TerminalOutputEntry,
): boolean {
  if (existing.providerRunId && incoming.providerRunId) {
    return existing.providerRunId === incoming.providerRunId
  }
  if (existing.providerRunId || incoming.providerRunId) {
    return true
  }
  if (existing.createdAtMs === undefined || incoming.createdAtMs === undefined) {
    return false
  }
  return Math.abs(existing.createdAtMs - incoming.createdAtMs) <= 5_000
}

function terminalProviderErrorMessageCore(message: string): string {
  let core = message.trim()
  core = core.replace(/^\*\*[^*\n]+ error\*\*\s*/i, "")
  core = core.replace(/^Provider prompt dispatch failed:\s*/i, "")
  core = core.replace(/^Prompt dispatch failed after acknowledgement:\s*/i, "")
  return core.trim() || message.trim()
}

function richerTerminalOutputEntryAttachments(
  existing: TerminalOutputEntry,
  incoming: TerminalOutputEntry,
): TerminalOutputEntry["attachments"] {
  const merged = mergeTerminalOutputEntryAttachmentSets(existing.attachments, incoming.attachments)
  if (merged) {
    return merged
  }
  const existingScore = terminalOutputAttachmentSetScore(existing.attachments)
  const incomingScore = terminalOutputAttachmentSetScore(incoming.attachments)
  return incomingScore > existingScore
    ? cloneTerminalOutputAttachments(incoming.attachments)
    : cloneTerminalOutputAttachments(existing.attachments)
}

function mergeTerminalOutputEntryAttachmentSets(
  existing: TerminalOutputEntry["attachments"],
  incoming: TerminalOutputEntry["attachments"],
): TerminalOutputEntry["attachments"] | null {
  if (!existing?.length || !incoming?.length) {
    return null
  }
  const existingByIdentity = terminalOutputAttachmentsByIdentity(existing)
  const incomingByIdentity = terminalOutputAttachmentsByIdentity(incoming)
  if (!existingByIdentity.size || !incomingByIdentity.size) {
    return null
  }
  const sharedIdentities = [...incomingByIdentity.keys()].filter((identity) => existingByIdentity.has(identity))
  if (sharedIdentities.length === 0) {
    return null
  }
  const base = existing.length >= incoming.length ? existing : incoming
  const alternateByIdentity = base === existing ? incomingByIdentity : existingByIdentity
  const merged = base.map((attachment) => {
    const alternate = terminalOutputAttachmentIdentityCandidates(attachment)
      .map((identity) => alternateByIdentity.get(identity))
      .find((candidate) => candidate !== undefined)
    return { ...(alternate ? richerTerminalOutputAttachment(attachment, alternate) : attachment) }
  })
  const mergedIdentities = new Set(merged.flatMap((attachment) => terminalOutputAttachmentIdentityCandidates(attachment)))
  for (const attachment of base === existing ? incoming : existing) {
    const alreadyMerged = terminalOutputAttachmentIdentityCandidates(attachment).some((identity) => mergedIdentities.has(identity))
    if (!alreadyMerged) {
      merged.push({ ...attachment })
      for (const identity of terminalOutputAttachmentIdentityCandidates(attachment)) {
        mergedIdentities.add(identity)
      }
    }
  }
  return merged
}

function cloneTerminalOutputAttachments(
  attachments: TerminalOutputEntry["attachments"],
): TerminalOutputEntry["attachments"] {
  return attachments?.map((attachment) => ({ ...attachment }))
}

function terminalOutputAttachmentsByIdentity(
  attachments: NonNullable<TerminalOutputEntry["attachments"]>,
): Map<string, NonNullable<TerminalOutputEntry["attachments"]>[number]> {
  const byIdentity = new Map<string, NonNullable<TerminalOutputEntry["attachments"]>[number]>()
  for (const attachment of attachments) {
    for (const identity of terminalOutputAttachmentIdentityCandidates(attachment)) {
      byIdentity.set(identity, attachment)
    }
  }
  return byIdentity
}

function terminalOutputAttachmentIdentityCandidates(
  attachment: NonNullable<TerminalOutputEntry["attachments"]>[number],
): string[] {
  const candidates = new Set<string>([attachment.id])
  if (attachment.previewUrl) {
    candidates.add(attachment.previewUrl)
  }
  const sourceAttachmentId = terminalPromptAttachmentSourceId(attachment.id)
    ?? terminalPromptAttachmentSourceId(attachment.previewUrl)
  if (sourceAttachmentId) {
    candidates.add(`source:${sourceAttachmentId}`)
  }
  return [...candidates]
}

function terminalPromptAttachmentSourceId(value: string | null | undefined): string | null {
  if (!value) {
    return null
  }
  const match = /(?:^|\/)prompt-attachment\/([^/]+)/.exec(value)
  if (match?.[1]) {
    try {
      return decodeURIComponent(match[1])
    } catch {
      return match[1]
    }
  }
  return value.includes("/") ? null : value
}

function richerTerminalOutputAttachment<T extends NonNullable<TerminalOutputEntry["attachments"]>[number]>(
  left: T,
  right: T,
): T {
  return terminalOutputAttachmentScore(right) > terminalOutputAttachmentScore(left) ? right : left
}

function terminalOutputAttachmentSetScore(attachments: TerminalOutputEntry["attachments"]): number {
  if (!attachments?.length) {
    return 0
  }
  return attachments.reduce((sum, attachment) => sum + terminalOutputAttachmentScore(attachment), 0)
}

function terminalOutputAttachmentScore(
  attachment: NonNullable<TerminalOutputEntry["attachments"]>[number],
): number {
  const previewScore = terminalOutputAttachmentPreviewScore(attachment.previewUrl)
  const nameScore = attachment.filename && attachment.filename !== "attachment" ? 1 : 0
  return 100 + previewScore + nameScore
}

function terminalOutputAttachmentPreviewScore(previewUrl: string | null | undefined): number {
  if (!previewUrl) {
    return 0
  }
  return /^(?:data|blob):/.test(previewUrl) ? 20 : 10
}

function isHistoryEntry(entry: TerminalOutputEntry): boolean {
  return [...(entry.sourceEntryIds ?? [])].some(isTerminalHistoryId)
}

// A repeated prefix is not evidence that messages on opposite sides of a tool
// are copies. Collapsing them moves the final answer before the tool and hides it.
function terminalOutputEntriesCrossTool(
  entries: Iterable<TerminalOutputEntry>,
  left: TerminalOutputEntry,
  right: TerminalOutputEntry,
): boolean {
  if (left.role !== "assistant" && left.role !== "reasoning") return false
  const compare = (a: TerminalOutputEntry, b: TerminalOutputEntry) =>
    compareTerminalHistoryOutputEntries(a, b, a.key, b.key)
  return [...entries].some(tool => tool.role === "tool"
    && tool.agentId === left.agentId && tool.turnId === left.turnId
    && compare(left, tool) * compare(tool, right) > 0)
}

function coveredProviderOutputSiblings(
  left: TerminalOutputEntry,
  right: TerminalOutputEntry,
): boolean {
  if (
    !left.providerRunId
    || !right.providerRunId
    || left.providerRunId !== right.providerRunId
    || !hasTerminalTurnId(left.turnId)
    || left.turnId !== right.turnId
  ) {
    return false
  }
  const coveredText = left.text.includes(right.text)
    ? right.text
    : right.text.includes(left.text)
      ? left.text
      : null
  return coveredText !== null && coveredText.trim().length >= 8
}

function compareTerminalOutputEntriesForTurnRender(
  left: TerminalOutputEntry,
  right: TerminalOutputEntry,
  leftKey: string,
  rightKey: string,
  turns: ReadonlyMap<string, TerminalTurnState>,
): number {
  const leftTurn = hasTerminalTurnId(left.turnId) ? turns.get(left.turnId) ?? null : null
  const rightTurn = hasTerminalTurnId(right.turnId) ? turns.get(right.turnId) ?? null : null
  const leftTurnOrder = leftTurn?.startedAtMs ?? left.createdAtMs ?? Number.MAX_SAFE_INTEGER
  const rightTurnOrder = rightTurn?.startedAtMs ?? right.createdAtMs ?? Number.MAX_SAFE_INTEGER
  if (hasTerminalTurnId(left.turnId) && hasTerminalTurnId(right.turnId) && left.turnId !== right.turnId && leftTurnOrder !== rightTurnOrder) {
    return leftTurnOrder - rightTurnOrder
  }
  if (hasTerminalTurnId(left.turnId) && !hasTerminalTurnId(right.turnId) && leftTurnOrder !== rightTurnOrder) {
    return leftTurnOrder - rightTurnOrder
  }
  if (!hasTerminalTurnId(left.turnId) && hasTerminalTurnId(right.turnId) && leftTurnOrder !== rightTurnOrder) {
    return leftTurnOrder - rightTurnOrder
  }
  if (hasTerminalTurnId(left.turnId) && hasTerminalTurnId(right.turnId) && left.turnId === right.turnId) {
    const promptOrder = terminalMainPromptSortValue(left) - terminalMainPromptSortValue(right)
    if (promptOrder !== 0) {
      return promptOrder
    }
    const steeringOrder = compareSameTurnSteeringEntries(left, right)
    if (steeringOrder !== 0) {
      return steeringOrder
    }
  }
  return compareTerminalHistoryOutputEntries(left, right, leftKey, rightKey)
}

function terminalMainPromptSortValue(entry: TerminalOutputEntry): number {
  return entry.role === "user" && entry.promptRole !== "steering" ? -1 : 0
}

function compareSameTurnSteeringEntries(
  left: TerminalOutputEntry,
  right: TerminalOutputEntry,
): number {
  if (!terminalOutputEntryIsSteeringPrompt(left) && !terminalOutputEntryIsSteeringPrompt(right)) {
    return 0
  }
  // Kernel history sequences decide when both sides have one; client clocks
  // only order a steer the kernel has not echoed yet.
  if (terminalOutputHistorySequence(left) !== null && terminalOutputHistorySequence(right) !== null) {
    return 0
  }
  return (left.createdAtMs ?? Number.MAX_SAFE_INTEGER) - (right.createdAtMs ?? Number.MAX_SAFE_INTEGER)
}

function terminalOutputEntryIsSteeringPrompt(entry: TerminalOutputEntry): boolean {
  return entry.role === "user" && entry.promptRole === "steering"
}

function entriesShareKernelOutputIdentity(
  left: TerminalOutputEntry,
  right: TerminalOutputEntry,
): boolean {
  return Boolean(
    left.outputIdentity
    && right.outputIdentity
    && left.outputIdentity === right.outputIdentity
    && left.providerRunId
    && right.providerRunId
    && left.providerRunId === right.providerRunId,
  )
}

function terminalOutputEntriesShareExactOutputIdentity(
  left: TerminalOutputEntry,
  right: TerminalOutputEntry,
): boolean {
  if (!entriesShareKernelOutputIdentity(left, right)) {
    return false
  }
  const broadIdentity = `${left.providerRunId}:${left.agentId}:${left.role}`
  return left.outputIdentity !== broadIdentity
}


function unseenPersistedDelta(existing: TerminalOutputEntry, incoming: TerminalOutputEntry): boolean {
  if ((incoming.role !== "assistant" && incoming.role !== "reasoning") || isExternalProviderObservedSource(incoming.source)) return false
  const incomingSequences = [...incoming.sourceEntryIds ?? []]
    .filter(id => id.startsWith(terminalHistorySequenceIdPrefix)).map(terminalHistorySequenceFromSourceEntryId)
    .filter((sequence): sequence is number => sequence !== null)
  const existingSequences = [...existing.sourceEntryIds ?? []]
    .filter(id => id.startsWith(terminalHistorySequenceIdPrefix) || isTerminalHistoryId(id)).map(terminalHistorySequenceFromSourceEntryId)
    .filter((sequence): sequence is number => sequence !== null)
  // A compact summary may add an earlier id while covering an already observed
  // suffix. Only a wholly later persisted range proves this text is a new delta.
  return incomingSequences.length > 0 && existingSequences.length > 0
    && Math.min(...incomingSequences) > Math.max(...existingSequences)
}

function appendTerminalOutputEntryText(existing: string, incoming: string): string {
  if (!incoming) {
    return existing
  }
  if (!existing) {
    return incoming
  }
  if (incoming.startsWith(existing)) {
    return incoming
  }
  return `${existing}${incoming}`
}

function appendHistoryBlobSummary(existing: string, incoming: string): string {
  if (!existing) {
    return incoming
  }
  if (!incoming) {
    return existing
  }
  if (/\s$/.test(existing) || /^\s|^[,.;:!?)-]/.test(incoming)) {
    return `${existing}${incoming}`
  }
  return `${existing} ${incoming}`
}

function uniqueHistoryBlobIds(blobIds: readonly string[]): readonly string[] {
  return [...new Set(blobIds)]
}

/** The history sequences an entry was built from, space-separated (a search hit names its transcript line by one: reveal-line.ts). */
export function entryHistorySequences(entry: Pick<TerminalOutputEntry, "sourceEntryIds">): string {
  return [...entry.sourceEntryIds ?? []].map(terminalHistorySequenceFromSourceEntryId).filter(sequence => sequence !== null).join(" ")
}
