// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { formatToolDisplay, type ToolDisplay } from "@chariox/tool-display"

const MAX_CACHE_ENTRIES = 256
const MAX_CACHE_BYTES = 2 * 1024 * 1024
const MAX_ENTRY_BYTES = 512 * 1024

const displayCache = new Map<string, ToolDisplay | null>()
let displayCacheBytes = 0
let lastOversized: { readonly text: string; readonly display: ToolDisplay | null } | null = null

function parseToolDisplayUncached(text: string): ToolDisplay | null {
  try {
    const parsed = JSON.parse(text) as Record<string, unknown>
    // Observed provider copies can carry "id": null; the tool name still titles them.
    // An imported Codex custom tool call names its tool `name`.
    const tool = typeof parsed?.tool === "string" ? parsed.tool : typeof parsed?.name === "string" ? parsed.name : undefined
    if (!parsed || (typeof parsed.id !== "string" && tool === undefined)) return null
    return formatToolDisplay({ ...parsed, ...(tool === undefined ? {} : { tool }), id: String(parsed.id ?? "") } as Parameters<typeof formatToolDisplay>[0])
  } catch {
    return null
  }
}

/** One mapping for live and historical tools in every terminal presentation. */
export function parseToolDisplay(text: string): ToolDisplay | null {
  if (text.length > MAX_ENTRY_BYTES) {
    if (lastOversized !== null && lastOversized.text === text) return lastOversized.display
    const display = parseToolDisplayUncached(text)
    lastOversized = { text, display }
    return display
  }
  const hit = displayCache.get(text)
  if (hit !== undefined) {
    // Refresh recency so visible transcript entries stay warm across rerenders.
    displayCache.delete(text)
    displayCache.set(text, hit)
    return hit
  }
  const display = parseToolDisplayUncached(text)
  while (displayCache.size >= MAX_CACHE_ENTRIES || displayCacheBytes + text.length > MAX_CACHE_BYTES) {
    const oldest = displayCache.keys().next().value
    if (oldest === undefined) break
    displayCache.delete(oldest)
    displayCacheBytes -= oldest.length
  }
  displayCache.set(text, display)
  displayCacheBytes += text.length
  return display
}
