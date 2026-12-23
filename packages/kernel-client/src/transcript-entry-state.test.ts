import assert from "node:assert/strict"
import test from "node:test"

import {
  applyTranscriptPromptMetadata,
  assignMatchingUntrackedTranscriptEntriesToTurn,
  computeCurrentTranscriptTurnId,
  computeMaxTranscriptEntryId,
  computeNextTranscriptEntryId,
  computeNextTranscriptTurnId,
  createTranscriptSteeredPromptEntry,
  createTranscriptUserPromptTurn,
  createNextTranscriptEntry,
  kernelRecordTranscriptMetadata,
  presentTranscriptPromptMetadataFields,
  reindexTranscriptEntries,
  retargetEquivalentTranscriptTurnSiblings,
  shouldSkipConsecutiveTranscriptEntry,
  transcriptEntryRuntimeOptions,
  transcriptHasTrailingUserPrompt,
  transcriptRetentionSlice,
  trimSingleTrailingNewline,
  type TranscriptTurnAssignmentEntry,
  type TranscriptEntryStateEntry,
} from "./transcript-entry-state.js"

test("trimSingleTrailingNewline removes only one final newline", () => {
  assert.equal(trimSingleTrailingNewline("hello\n"), "hello")
  assert.equal(trimSingleTrailingNewline("hello\n\n"), "hello\n")
  assert.equal(trimSingleTrailingNewline("hello"), "hello")
})

test("reindexTranscriptEntries assigns ids after the starting id without mutating entries", () => {
  const entries = [
    entry(99, "user", "one"),
    entry(100, "assistant", "two"),
  ]
  const reindexed = reindexTranscriptEntries(entries, 10)

  assert.deepEqual(reindexed.map((item) => item.id), [11, 12])
  assert.deepEqual(entries.map((item) => item.id), [99, 100])
})

test("applyTranscriptPromptMetadata writes prompt identity fields", () => {
  const item: {
    promptId?: string | null
    promptOrigin?: string | null
    sourceAttachmentId?: string | null
    externalProvider?: string | null
    externalProviderSessionId?: string | null
    externalProviderTurnId?: string | null
  } = {
    promptId: "old-prompt",
  }

  assert.equal(applyTranscriptPromptMetadata(item, {
    promptId: "prompt-1",
    promptOrigin: "external",
    sourceAttachmentId: "attachment-1",
    externalProvider: "codex",
    externalProviderSessionId: "thread-1",
    externalProviderTurnId: "turn-1",
  }), item)
  assert.deepEqual(item, {
    promptId: "prompt-1",
    promptOrigin: "external",
    sourceAttachmentId: "attachment-1",
    externalProvider: "codex",
    externalProviderSessionId: "thread-1",
    externalProviderTurnId: "turn-1",
  })
})

test("applyTranscriptPromptMetadata can preserve existing prompt identity fields", () => {
  const item = {
    promptId: "prompt-existing",
    promptOrigin: undefined as string | null | undefined,
    sourceAttachmentId: null as string | null | undefined,
    externalProvider: undefined as string | null | undefined,
    externalProviderSessionId: null as string | null | undefined,
    externalProviderTurnId: undefined as string | null | undefined,
  }

  applyTranscriptPromptMetadata(item, {
    promptId: "prompt-next",
    promptOrigin: "external",
    sourceAttachmentId: "attachment-next",
    externalProvider: "codex",
    externalProviderSessionId: "thread-1",
    externalProviderTurnId: "turn-1",
  }, { preserveExisting: true })

  assert.deepEqual(item, {
    promptId: "prompt-existing",
    promptOrigin: "external",
    sourceAttachmentId: null,
    externalProvider: "codex",
    externalProviderSessionId: "thread-1",
    externalProviderTurnId: "turn-1",
  })
})

test("kernelRecordTranscriptMetadata projects prompt and external identity fields", () => {
  assert.deepEqual(kernelRecordTranscriptMetadata({
    prompt_id: "external:codex:thread-1:turn-1",
    prompt_origin: " External ",
    source_attachment_id: "attachment-1",
  }), {
    promptId: "external:codex:thread-1:turn-1",
    promptOrigin: "external",
    sourceAttachmentId: "attachment-1",
    externalProvider: "codex",
    externalProviderSessionId: "thread-1",
    externalProviderTurnId: "turn-1",
  })

  assert.deepEqual(kernelRecordTranscriptMetadata({
    prompt_id: 42 as unknown as string,
    prompt_origin: true as unknown as string,
    source_attachment_id: false as unknown as string,
  }), {
    promptId: null,
    promptOrigin: null,
    sourceAttachmentId: null,
  })

  assert.deepEqual(kernelRecordTranscriptMetadata({
    prompt_id: "prompt-entry",
  }, { promptId: "turn-prompt" }), {
    promptId: "turn-prompt",
  })
})

test("presentTranscriptPromptMetadataFields omits undefined metadata fields", () => {
  assert.deepEqual(presentTranscriptPromptMetadataFields({
    promptId: undefined,
    promptOrigin: null,
    sourceAttachmentId: "attachment-1",
    externalProvider: undefined,
    externalProviderSessionId: "thread-1",
    externalProviderTurnId: null,
  }), {
    promptOrigin: null,
    sourceAttachmentId: "attachment-1",
    externalProviderSessionId: "thread-1",
    externalProviderTurnId: null,
  })
})

test("transcript turn id helpers project current and next turn identity", () => {
  assert.equal(computeCurrentTranscriptTurnId([
    entry(1, "user", "first", { turnId: 3 }),
    entry(2, "assistant", "reply", { turnId: 3 }),
    entry(3, "user", "second", { turnId: 7 }),
  ]), 7)
  assert.equal(computeCurrentTranscriptTurnId([
    entry(1, "assistant", "reply", { turnId: 3 }),
  ]), null)
  assert.equal(computeNextTranscriptTurnId([
    entry(1, "user", "first", { turnId: 3 }),
    entry(2, "assistant", "reply", { turnId: 9 }),
  ]), 10)
  assert.equal(computeNextTranscriptEntryId([
    entry(8, "user", "first"),
    entry(14, "assistant", "reply"),
  ]), 15)
  assert.equal(computeMaxTranscriptEntryId([
    entry(8, "user", "first"),
    entry(14, "assistant", "reply"),
  ]), 14)
  assert.equal(computeMaxTranscriptEntryId([]), 0)
})

test("transcriptHasTrailingUserPrompt dedupes prompt echoes by prompt id before text", () => {
  const entries = [
    entry(1, "user", "hello\n", { promptId: "prompt-1" }),
  ]

  assert.equal(transcriptHasTrailingUserPrompt(entries, "hello"), true)
  assert.equal(transcriptHasTrailingUserPrompt(entries, "changed display text", "prompt-1"), true)
  assert.equal(transcriptHasTrailingUserPrompt(entries, "hello\n", "prompt-2"), false)
  assert.equal(transcriptHasTrailingUserPrompt(entries, "other"), false)
  assert.equal(transcriptHasTrailingUserPrompt([
    entry(1, "assistant", "hello"),
  ], "hello"), false)
})

test("transcriptHasTrailingUserPrompt dedupes replayed prompt identity across interleaved entries", () => {
  const entries = [
    entry(1, "user", "hello", { promptId: "prompt-1" }),
    entry(2, "notice", "dispatch failed"),
  ]

  assert.equal(transcriptHasTrailingUserPrompt(entries, "changed display text", "prompt-1"), true)
  assert.equal(transcriptHasTrailingUserPrompt(entries, "hello", "prompt-2"), false)
})

test("transcriptHasTrailingUserPrompt treats serialized empty prompt ids as identity", () => {
  const entries = [
    entry(1, "user", "hello", { promptId: "" }),
  ]

  assert.equal(transcriptHasTrailingUserPrompt(entries, "changed display text", ""), true)
  assert.equal(transcriptHasTrailingUserPrompt(entries, "other", "prompt-1"), false)
})

test("createTranscriptUserPromptTurn projects prompt entry and turn identity", () => {
  assert.deepEqual(createTranscriptUserPromptTurn("hello\n", 9, {
    promptId: "prompt-1",
    sourceAttachmentId: "attachment-1",
    promptOrigin: "external",
  }), {
    entry: {
      role: "user",
      text: "hello",
      turnId: 9,
      promptId: "prompt-1",
      sourceAttachmentId: "attachment-1",
      promptOrigin: "external",
    },
    currentTurnId: 9,
    nextTurnId: 10,
  })
})

test("createTranscriptSteeredPromptEntry keeps steering out of turn tracking", () => {
  assert.deepEqual(createTranscriptSteeredPromptEntry("steer\n", {
    promptId: "prompt-1",
    sourceAttachmentId: "attachment-1",
    promptOrigin: "external",
  }), {
    role: "user",
    text: "steer",
    turnTracking: "none",
    promptId: "prompt-1",
    sourceAttachmentId: "attachment-1",
    promptOrigin: "external",
  })
  assert.equal(createTranscriptSteeredPromptEntry("\n"), null)
})

test("shouldSkipConsecutiveTranscriptEntry only deduplicates consecutive notices and errors", () => {
  assert.equal(
    shouldSkipConsecutiveTranscriptEntry(
      { role: "notice", text: "same", emphasis: "warning" },
      { role: "notice", text: "same", emphasis: "warning" },
    ),
    true,
  )
  assert.equal(
    shouldSkipConsecutiveTranscriptEntry(
      { role: "error", text: "same", emphasis: "error" },
      { role: "error", text: "same", emphasis: "error" },
    ),
    true,
  )
  assert.equal(
    shouldSkipConsecutiveTranscriptEntry(
      { role: "notice", text: "same", emphasis: "warning" },
      { role: "notice", text: "different", emphasis: "warning" },
    ),
    false,
  )
  assert.equal(
    shouldSkipConsecutiveTranscriptEntry(
      { role: "assistant", text: "same" },
      { role: "assistant", text: "same" },
    ),
    false,
  )
})

test("transcriptEntryRuntimeOptions projects caller counters", () => {
  assert.deepEqual(transcriptEntryRuntimeOptions({
    entryCounter: 9,
    currentTurnId: 4,
  }), {
    nextEntryId: 10,
    currentTurnId: 4,
  })
  assert.deepEqual(transcriptEntryRuntimeOptions({
    entryCounter: 0,
    currentTurnId: null,
  }), {
    nextEntryId: 1,
    currentTurnId: null,
  })
})

test("createNextTranscriptEntry assigns ids and inherits the active turn", () => {
  const next = createNextTranscriptEntry([
    entry(4, "user", "prompt", { turnId: 9 }),
    entry(8, "assistant", "working", { turnId: 9 }),
  ], {
    role: "tool",
    text: "tool output",
  })

  assert.deepEqual(next, entry(9, "tool", "tool output", { turnId: 9 }))
})

test("createNextTranscriptEntry accepts explicit runtime entry and turn identity", () => {
  const next = createNextTranscriptEntry([
    entry(4, "user", "previous", { turnId: 1 }),
  ], {
    role: "assistant",
    text: "reply",
  }, {
    nextEntryId: 12,
    currentTurnId: 7,
  })

  assert.deepEqual(next, entry(12, "assistant", "reply", { turnId: 7 }))
})

test("createNextTranscriptEntry preserves explicit turn ids", () => {
  const next = createNextTranscriptEntry([
    entry(4, "user", "prompt", { turnId: 9 }),
  ], {
    role: "assistant",
    text: "reply",
    turnId: 12,
  })

  assert.deepEqual(next, entry(5, "assistant", "reply", { turnId: 12 }))
})

test("assignMatchingUntrackedTranscriptEntriesToTurn assigns provider output to prompt turn", () => {
  const turnId = 7
  const entries: AssignmentEntry<number>[] = [
    assignmentEntry("prompt", "user", {
      promptId: "prompt-1",
      promptOrigin: "external",
      sourceAttachmentId: "attachment-1",
      providerRunId: "run-1",
      turnId: 7,
    }),
    assignmentEntry("assistant-by-prompt", "assistant", { promptId: "prompt-1", createdAtMs: 1_100 }),
    assignmentEntry("assistant-by-run", "assistant", { outputIdentity: "run-1:assistant", createdAtMs: 1_200 }),
    assignmentEntry("unrelated", "assistant", { promptId: "prompt-2", providerRunId: "run-2", createdAtMs: 1_300 }),
    assignmentEntry("already-assigned", "assistant", { promptId: "prompt-1", turnId: 9, createdAtMs: 1_400 }),
  ]
  const assignedAt: Array<[number, string, number | null]> = []

  const assigned = assignMatchingUntrackedTranscriptEntriesToTurn<number, AssignmentEntry<number>>(entries, entries[0]!, {
    turnId,
    onAssigned: (turnId, assignedEntry, assignedAtMs) => {
      assignedAt.push([turnId, assignedEntry.text, assignedAtMs])
    },
  })

  assert.equal(assigned, 2)
  assert.equal(entries[1]?.turnId, 7)
  assert.equal(entries[1]?.promptId, "prompt-1")
  assert.equal(entries[1]?.promptOrigin, "external")
  assert.equal(entries[1]?.sourceAttachmentId, "attachment-1")
  assert.equal(entries[1]?.providerRunId, "run-1")
  assert.equal(entries[2]?.turnId, 7)
  assert.equal(entries[2]?.promptId, "prompt-1")
  assert.equal(entries[2]?.promptOrigin, "external")
  assert.equal(entries[2]?.sourceAttachmentId, "attachment-1")
  assert.equal(entries[2]?.providerRunId, "run-1")
  assert.equal(entries[3]?.turnId, undefined)
  assert.equal(entries[4]?.turnId, 9)
  assert.deepEqual(assignedAt, [
    [7, "assistant-by-prompt", 1_100],
    [7, "assistant-by-run", 1_200],
  ])
})

test("assignMatchingUntrackedTranscriptEntriesToTurn assigns serialized empty prompt ids", () => {
  const entries: AssignmentEntry<number>[] = [
    assignmentEntry("prompt", "user", { promptId: "", turnId: 7 }),
    assignmentEntry("assistant", "assistant", { promptId: "", createdAtMs: 1_100 }),
  ]

  const assigned = assignMatchingUntrackedTranscriptEntriesToTurn<number, AssignmentEntry<number>>(entries, entries[0]!, {
    turnId: 7,
  })

  assert.equal(assigned, 1)
  assert.equal(entries[1]?.turnId, 7)
  assert.equal(entries[1]?.promptId, "")
})

test("assignMatchingUntrackedTranscriptEntriesToTurn accepts fallback prompt identity", () => {
  const turnId = "turn-1"
  const prompt: AssignmentEntry<string> = assignmentEntry("prompt", "user", { turnId })
  const entries: AssignmentEntry<string>[] = [
    prompt,
    assignmentEntry("assistant", "assistant", { providerRunId: "run-1" }),
  ]

  const assigned = assignMatchingUntrackedTranscriptEntriesToTurn<string, AssignmentEntry<string>>(entries, prompt, {
    turnId,
    providerRunId: "run-1",
  })

  assert.equal(assigned, 1)
  assert.equal(entries[1]?.turnId, "turn-1")
})

test("assignMatchingUntrackedTranscriptEntriesToTurn applies fallback prompt metadata", () => {
  const turnId = "turn-1"
  const prompt: AssignmentEntry<string> = assignmentEntry("prompt", "user", { turnId })
  const entries: AssignmentEntry<string>[] = [
    prompt,
    assignmentEntry("assistant", "assistant", { promptId: "prompt-1" }),
  ]

  const assigned = assignMatchingUntrackedTranscriptEntriesToTurn<string, AssignmentEntry<string>>(entries, prompt, {
    turnId,
    promptId: "prompt-1",
    promptOrigin: "external",
    sourceAttachmentId: "attachment-1",
  })

  assert.equal(assigned, 1)
  assert.equal(entries[1]?.turnId, "turn-1")
  assert.equal(entries[1]?.promptId, "prompt-1")
  assert.equal(entries[1]?.promptOrigin, "external")
  assert.equal(entries[1]?.sourceAttachmentId, "attachment-1")
})

test("assignMatchingUntrackedTranscriptEntriesToTurn assigns exact external provider turn identity", () => {
  const turnId = "turn-1"
  const prompt: AssignmentEntry<string> = assignmentEntry("prompt", "user", {
    turnId,
    promptOrigin: "external",
    externalProvider: "codex",
    externalProviderSessionId: "thread-1",
    externalProviderTurnId: "user-1",
  })
  const entries: AssignmentEntry<string>[] = [
    prompt,
    assignmentEntry("assistant", "assistant", {
      externalProvider: " CODEX ",
      externalProviderSessionId: " thread-1 ",
      externalProviderTurnId: " user-1 ",
    }),
    assignmentEntry("sparse", "assistant", {
      externalProvider: "codex",
      externalProviderSessionId: "thread-1",
    }),
  ]

  const assigned = assignMatchingUntrackedTranscriptEntriesToTurn<string, AssignmentEntry<string>>(entries, prompt, {
    turnId,
  })

  assert.equal(assigned, 1)
  assert.equal(entries[1]?.turnId, "turn-1")
  assert.equal(entries[1]?.promptOrigin, "external")
  assert.equal(entries[1]?.externalProvider, " CODEX ")
  assert.equal(entries[1]?.externalProviderSessionId, " thread-1 ")
  assert.equal(entries[1]?.externalProviderTurnId, " user-1 ")
  assert.equal(entries[2]?.turnId, undefined)
})

test("assignMatchingUntrackedTranscriptEntriesToTurn rejects sparse external provider turn identity", () => {
  const turnId = "turn-1"
  const prompt: AssignmentEntry<string> = assignmentEntry("prompt", "user", {
    turnId,
    promptOrigin: "external",
    externalProvider: "codex",
    externalProviderSessionId: "thread-1",
  })
  const entries: AssignmentEntry<string>[] = [
    prompt,
    assignmentEntry("assistant", "assistant", {
      externalProvider: "codex",
      externalProviderSessionId: "thread-1",
    }),
  ]

  const assigned = assignMatchingUntrackedTranscriptEntriesToTurn<string, AssignmentEntry<string>>(entries, prompt, {
    turnId,
  })

  assert.equal(assigned, 0)
  assert.equal(entries[1]?.turnId, undefined)
})

test("assignMatchingUntrackedTranscriptEntriesToTurn rejects provider-run matches with conflicting exact external identity", () => {
  const turnId = 7
  const entries: AssignmentEntry<number>[] = [
    assignmentEntry("prompt", "user", {
      promptOrigin: "external",
      providerRunId: "history",
      externalProvider: "codex",
      externalProviderSessionId: "thread-1",
      externalProviderTurnId: "user-1",
      turnId,
    }),
    assignmentEntry("assistant-conflict", "assistant", {
      providerRunId: "history",
      externalProvider: "codex",
      externalProviderSessionId: "thread-1",
      externalProviderTurnId: "user-2",
      createdAtMs: 1_100,
    }),
    assignmentEntry("assistant-match", "assistant", {
      providerRunId: "history",
      externalProvider: "codex",
      externalProviderSessionId: "thread-1",
      externalProviderTurnId: "user-1",
      createdAtMs: 1_200,
    }),
  ]

  const assigned = assignMatchingUntrackedTranscriptEntriesToTurn<number, AssignmentEntry<number>>(entries, entries[0]!, {
    turnId,
  })

  assert.equal(assigned, 1)
  assert.equal(entries[1]?.turnId, undefined)
  assert.equal(entries[2]?.turnId, turnId)
})

test("retargetEquivalentTranscriptTurnSiblings moves same-turn siblings to canonical turn", () => {
  const entries: AssignmentEntry<number>[] = [
    assignmentEntry("equivalent", "assistant", { turnId: 3, outputIdentity: "run-1:assistant", createdAtMs: 1_100 }),
    assignmentEntry("tool", "tool", { turnId: 3, createdAtMs: 1_200 }),
    assignmentEntry("other-turn", "assistant", { turnId: 4, createdAtMs: 1_300 }),
    assignmentEntry("user", "user", { turnId: 3, createdAtMs: 1_400 }),
  ]
  const retargetedAt: Array<[number, string, number | null]> = []

  const retargeted = retargetEquivalentTranscriptTurnSiblings<number, AssignmentEntry<number>>(entries, {
    entry: entries[0]!,
    previousTurnId: 3,
  }, assignmentEntry("canonical", "assistant", {
    turnId: 8,
    promptId: "prompt-1",
    promptOrigin: "external",
    sourceAttachmentId: "attachment-1",
    providerRunId: "run-1",
  }), {
    onRetargeted: (turnId, retargetedEntry, retargetedAtMs) => {
      retargetedAt.push([turnId, retargetedEntry.text, retargetedAtMs])
    },
  })

  assert.equal(retargeted, 1)
  assert.equal(entries[0]?.turnId, 3)
  assert.equal(entries[1]?.turnId, 8)
  assert.equal(entries[1]?.promptId, "prompt-1")
  assert.equal(entries[1]?.promptOrigin, "external")
  assert.equal(entries[1]?.sourceAttachmentId, "attachment-1")
  assert.equal(entries[1]?.providerRunId, "run-1")
  assert.equal(entries[2]?.turnId, 4)
  assert.equal(entries[3]?.turnId, 3)
  assert.deepEqual(retargetedAt, [[8, "tool", 1_200]])
})

test("retargetEquivalentTranscriptTurnSiblings rejects sparse external identity for external turns", () => {
  const entries: AssignmentEntry<number>[] = [
    assignmentEntry("equivalent", "assistant", { turnId: 3, outputIdentity: "run-1:assistant" }),
    assignmentEntry("tool", "tool", {
      turnId: 3,
      externalProvider: null,
      externalProviderSessionId: null,
      externalProviderTurnId: null,
    }),
  ]

  const retargeted = retargetEquivalentTranscriptTurnSiblings<number, AssignmentEntry<number>>(entries, {
    entry: entries[0]!,
    previousTurnId: 3,
  }, assignmentEntry("canonical", "assistant", {
    turnId: 8,
    externalProvider: "codex",
    externalProviderSessionId: "thread-1",
    externalProviderTurnId: "user-1",
  }))

  assert.equal(retargeted, 0)
  assert.equal(entries[1]?.turnId, 3)
  assert.equal(entries[1]?.externalProvider, null)
  assert.equal(entries[1]?.externalProviderSessionId, null)
  assert.equal(entries[1]?.externalProviderTurnId, null)
})

test("retargetEquivalentTranscriptTurnSiblings rejects conflicting exact external identities", () => {
  const entries: AssignmentEntry<string>[] = [
    assignmentEntry("equivalent", "assistant", {
      turnId: "history-turn",
      outputIdentity: "external:codex:thread-1:user-1:assistant",
      externalProvider: "codex",
      externalProviderSessionId: "thread-1",
      externalProviderTurnId: "user-1",
      createdAtMs: 1_100,
    }),
    assignmentEntry("conflicting-tool", "tool", {
      turnId: "history-turn",
      externalProvider: "codex",
      externalProviderSessionId: "thread-1",
      externalProviderTurnId: "user-2",
      createdAtMs: 1_200,
    }),
    assignmentEntry("matching-tool", "tool", {
      turnId: "history-turn",
      externalProvider: "codex",
      externalProviderSessionId: "thread-1",
      externalProviderTurnId: "user-1",
      createdAtMs: 1_300,
    }),
  ]

  const retargeted = retargetEquivalentTranscriptTurnSiblings<string, AssignmentEntry<string>>(entries, {
    entry: entries[0]!,
    previousTurnId: "history-turn",
  }, assignmentEntry("canonical", "assistant", {
    turnId: "canonical-turn",
    externalProvider: "codex",
    externalProviderSessionId: "thread-1",
    externalProviderTurnId: "user-1",
  }))

  assert.equal(retargeted, 1)
  assert.equal(entries[1]?.turnId, "history-turn")
  assert.equal(entries[2]?.turnId, "canonical-turn")
})

test("transcriptRetentionSlice trims old entries by count", () => {
  const entries = [
    entry(1, "assistant", "one"),
    entry(2, "assistant", "two"),
    entry(3, "assistant", "three"),
  ]

  const slice = transcriptRetentionSlice(entries, { maxEntries: 2, maxChars: 1_000 })

  assert.equal(slice.changed, true)
  assert.deepEqual(slice.removed.map((item) => item.id), [1])
  assert.deepEqual(slice.kept.map((item) => item.id), [2, 3])
  assert.deepEqual(entries.map((item) => item.id), [1, 2, 3])
})

test("transcriptRetentionSlice trims by characters while keeping the latest entry", () => {
  const slice = transcriptRetentionSlice([
    entry(1, "assistant", "older"),
    entry(2, "assistant", "large-current-entry"),
  ], { maxEntries: 10, maxChars: 4 })

  assert.equal(slice.changed, true)
  assert.deepEqual(slice.removed.map((item) => item.id), [1])
  assert.deepEqual(slice.kept.map((item) => item.id), [2])
})

test("transcriptRetentionSlice reports unchanged entries", () => {
  const slice = transcriptRetentionSlice([
    entry(1, "assistant", "one"),
  ], { maxEntries: 2, maxChars: 10 })

  assert.equal(slice.changed, false)
  assert.deepEqual(slice.removed, [])
  assert.deepEqual(slice.kept.map((item) => item.id), [1])
})

test("transcript entry id and turn id helpers ignore non-finite or negative values", () => {
  assert.deepEqual(
    reindexTranscriptEntries([entry(1, "user", "a"), entry(2, "assistant", "b")], Number.NaN).map((e) => e.id),
    [1, 2],
  )
  assert.equal(computeCurrentTranscriptTurnId([
    entry(1, "user", "ok", { turnId: 2 }),
    entry(2, "user", "bad", { turnId: Number.NaN }),
    entry(3, "user", "neg", { turnId: -1 }),
  ]), 2)
  assert.equal(computeNextTranscriptTurnId([
    entry(1, "user", "ok", { turnId: 3 }),
    entry(2, "user", "bad", { turnId: Number.NaN }),
    entry(3, "user", "inf", { turnId: Number.POSITIVE_INFINITY }),
  ]), 4)
  assert.equal(computeMaxTranscriptEntryId([
    entry(5, "user", "ok"),
    entry(Number.NaN, "assistant", "bad"),
    entry(Number.POSITIVE_INFINITY, "assistant", "inf"),
  ]), 5)
})

function entry(
  id: number,
  role: string,
  text: string,
  overrides: Partial<TranscriptEntryStateEntry> = {},
): TranscriptEntryStateEntry {
  return {
    id,
    role,
    text,
    ...overrides,
  }
}

type AssignmentEntry<TTurnId extends string | number> = TranscriptTurnAssignmentEntry<TTurnId> & {
  readonly text: string
}

function assignmentEntry<TTurnId extends string | number>(
  text: string,
  role: string,
  overrides: {
    readonly turnId?: TTurnId
    readonly turnTracking?: "none"
    readonly promptId?: string | null
    readonly promptOrigin?: string | null
    readonly sourceAttachmentId?: string | null
    readonly providerRunId?: string | null
    readonly externalProvider?: string | null
    readonly externalProviderSessionId?: string | null
    readonly externalProviderTurnId?: string | null
    readonly outputIdentity?: string | null
    readonly createdAtMs?: number | null
  } = {},
): AssignmentEntry<TTurnId> {
  return {
    role,
    text,
    ...overrides,
  }
}
