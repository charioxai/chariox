const suppressedAgentPaneNoticePatterns = [
  /^A queued message from attachment `[^`]+` was added to agent `[^`]+` in session `[^`]+` as `[^`]+`\. Queue depth is now \d+\.$/i,
  /^Attachment `[^`]+` steered queued prompt `[^`]+` to agent `[^`]+`\.$/i,
  /^Attachment `[^`]+` cancelled queued prompt `[^`]+` for agent `[^`]+`\.$/i,
  /^Attachment `[^`]+` updated queued prompt `[^`]+` for agent `[^`]+`\.$/i,
]

export function runtimeNoticeShouldRenderInAgentPane(message: string): boolean {
  const trimmed = message.trim()
  return trimmed.length > 0
    && !suppressedAgentPaneNoticePatterns.some((pattern) => pattern.test(trimmed))
}

export type HydratedNoticeDeduplicator = {
  recordFromEntries: (
    entries: readonly {
      readonly role: string
      readonly text: string
      readonly historyEntryIndex?: number
      readonly historySequence?: number
    }[],
  ) => void
  consume: (message: string) => boolean
}

/** Tracks notices hydrated from SessionHistoryOutline so a broadcast poll after attach shows each notice once. */
export function createHydratedNoticeDeduplicator(): HydratedNoticeDeduplicator {
  const counts = new Map<string, number>()
  return {
    recordFromEntries(entries) {
      counts.clear()
      for (const entry of entries) {
        if (entry.role !== "notice") continue
        if (entry.historyEntryIndex === undefined && entry.historySequence === undefined) continue
        const key = entry.text.trim()
        if (!key) continue
        counts.set(key, (counts.get(key) ?? 0) + 1)
      }
    },
    consume(message) {
      const key = message.trim()
      const remaining = counts.get(key) ?? 0
      if (remaining <= 0) return false
      if (remaining === 1) counts.delete(key)
      else counts.set(key, remaining - 1)
      return true
    },
  }
}
