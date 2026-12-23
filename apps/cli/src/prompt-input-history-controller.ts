import {
  promptHistoryEntryListsEqual,
  pushPromptHistoryEntry,
} from "@chariox/kernel-client/prompt-history"

type PromptInputHistoryEntry = {
  sequence: number
  text: string
}

type PromptSessionStateUpdate = {
  promptHistory?: readonly string[]
  promptDraft?: string | null
}

type PromptInputHistoryControllerOptions = {
  getCurrentSessionId: () => string | null
  getAttachmentId: () => string | null
  getEntries: () => readonly string[]
  setEntries: (entries: readonly string[]) => void
  resetNavigation: () => void
  clearDraftPersistQueue: () => void
  persistPromptState: (sessionId: string, next: PromptSessionStateUpdate) => Promise<void>
  recordPromptInputHistory: (
    sessionId: string,
    attachmentId: string | null,
    kind: "command",
    text: string,
  ) => Promise<PromptInputHistoryEntry>
  onSharedHistoryPersistFailed: (sessionId: string, error: unknown) => void
  onPromptEchoPersistFailed: (sessionId: string, error: unknown) => void
  onPromptStatePersistFailed: (sessionId: string, error: unknown) => void
  onRecordSharedHistoryFailed: (sessionId: string, error: unknown) => void
}

export type PromptInputHistoryController = {
  latestSequence(): number
  setLatestSequence(sequence: number): void
  replaceFromHydration(
    sessionId: string,
    entries: readonly string[],
    latestSequence: number,
  ): Promise<void>
  appendShared(sessionId: string, entries: readonly PromptInputHistoryEntry[]): boolean
  appendEcho(text: string): boolean
  recordPromptAreaEntry(sessionId: string | null, rawPrompt: string): boolean
}

export function createPromptInputHistoryController(
  options: PromptInputHistoryControllerOptions,
): PromptInputHistoryController {
  let latestSequence = 0
  const normalizeSequence = (sequence: number): number | null => (
    typeof sequence === "number" && Number.isSafeInteger(sequence) && sequence >= 0
      ? sequence
      : null
  )

  const persistHistory = (
    sessionId: string,
    entries: readonly string[],
    onError: (sessionId: string, error: unknown) => void,
  ) => {
    void options.persistPromptState(sessionId, {
      promptHistory: entries,
    }).catch((error) => {
      onError(sessionId, error)
    })
  }

  const controller: PromptInputHistoryController = {
    latestSequence() {
      return latestSequence
    },
    setLatestSequence(sequence) {
      const normalized = normalizeSequence(sequence)
      if (normalized !== null) {
        latestSequence = normalized
      }
    },
    async replaceFromHydration(sessionId, entries, nextLatestSequence) {
      const normalized = normalizeSequence(nextLatestSequence)
      latestSequence = normalized ?? 0
      const safeEntries = Array.isArray(entries) ? entries : []
      options.setEntries(safeEntries)
      options.resetNavigation()
      await options.persistPromptState(sessionId, {
        promptHistory: safeEntries,
      })
    },
    appendShared(sessionId, entries) {
      if (options.getCurrentSessionId() !== sessionId || !Array.isArray(entries) || entries.length === 0) {
        return false
      }

      const currentEntries = options.getEntries()
      let nextEntries = currentEntries
      const sorted = [...entries].sort((left, right) => {
        const leftSeq = normalizeSequence(left?.sequence) ?? Number.MAX_SAFE_INTEGER
        const rightSeq = normalizeSequence(right?.sequence) ?? Number.MAX_SAFE_INTEGER
        return leftSeq - rightSeq
      })
      for (const entry of sorted) {
        if (!entry || typeof entry.text !== "string") continue
        const seq = normalizeSequence(entry.sequence)
        if (seq !== null) {
          latestSequence = Math.max(latestSequence, seq)
        }
        nextEntries = pushPromptHistoryEntry(nextEntries, entry.text)
      }
      if (promptHistoryEntryListsEqual(nextEntries, currentEntries)) {
        return false
      }

      options.setEntries(nextEntries)
      persistHistory(sessionId, nextEntries, options.onSharedHistoryPersistFailed)
      return true
    },
    appendEcho(text) {
      const sessionId = options.getCurrentSessionId()
      if (!sessionId) {
        return false
      }

      const currentEntries = options.getEntries()
      const nextEntries = pushPromptHistoryEntry(currentEntries, text)
      if (promptHistoryEntryListsEqual(nextEntries, currentEntries)) {
        return false
      }

      options.setEntries(nextEntries)
      persistHistory(sessionId, nextEntries, options.onPromptEchoPersistFailed)
      return true
    },
    recordPromptAreaEntry(sessionId, rawPrompt) {
      if (!sessionId) {
        return false
      }

      const nextEntries = pushPromptHistoryEntry(options.getEntries(), rawPrompt)
      options.setEntries(nextEntries)
      options.resetNavigation()
      options.clearDraftPersistQueue()
      void options.persistPromptState(sessionId, {
        promptHistory: nextEntries,
        promptDraft: "",
      }).catch((error) => {
        options.onPromptStatePersistFailed(sessionId, error)
      })

      // The selected package path stays in this terminal's local history.
      // Shared kernel history must receive no terminal filesystem path.
      if (rawPrompt.trimStart().startsWith("/") && !/^\/app\s+install(?:\s|$)/.test(rawPrompt.trimStart())) {
        void options.recordPromptInputHistory(
          sessionId,
          options.getAttachmentId(),
          "command",
          rawPrompt.trimEnd(),
        ).then((entry) => {
          controller.appendShared(sessionId, [entry])
        }).catch((error) => {
          options.onRecordSharedHistoryFailed(sessionId, error)
        })
      }
      return true
    },
  }

  return controller
}
