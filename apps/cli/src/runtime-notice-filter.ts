// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import {
  formatRuntimeNoticeMessage,
  runtimeNoticeShouldRenderInAgentPane as sharedRuntimeNoticeShouldRenderInAgentPane,
} from "@chariox/kernel-client"
import type { RuntimeNoticeRecord } from "./cli-types.js"

export function runtimeNoticeShouldRenderInAgentPane(
  notice: Pick<RuntimeNoticeRecord, "message" | "notice_kind">,
): boolean {
  return sharedRuntimeNoticeShouldRenderInAgentPane(notice.message, notice.notice_kind)
}

export function formatRuntimeNoticeForTerminal(message: string): string {
  return formatRuntimeNoticeMessage(message)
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
  finishInitialCatchup: () => void
}

const DEFAULT_CATCHUP_WINDOW_MS = 5_000

/** Tracks notices hydrated from SessionHistoryOutline during initial post-attach catch-up so a broadcast poll shows each notice once without suppressing future live notices. */
export function createHydratedNoticeDeduplicator(
  options: { readonly windowMs?: number; readonly now?: () => number } = {},
): HydratedNoticeDeduplicator {
  const windowMs = options.windowMs ?? DEFAULT_CATCHUP_WINDOW_MS
  const now = options.now ?? (() => Date.now())
  const counts = new Map<string, number>()
  let expiresAt = 0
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
      expiresAt = counts.size > 0 ? now() + windowMs : 0
    },
    consume(message) {
      if (counts.size === 0) return false
      if (now() > expiresAt) {
        counts.clear()
        return false
      }
      const key = message.trim()
      const remaining = counts.get(key) ?? 0
      if (remaining <= 0) return false
      if (remaining === 1) counts.delete(key)
      else counts.set(key, remaining - 1)
      return true
    },
    finishInitialCatchup() {
      counts.clear()
      expiresAt = 0
    },
  }
}
