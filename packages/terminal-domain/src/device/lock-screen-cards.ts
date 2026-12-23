// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The lock screen's cover-sheet cards (protocol 1041 `LockState.cards`), checked where the lock screen draws them rather than in the
// eager lock-state parser, so a cold load does not carry this check (kernel-lock.ts keeps `cards` as the kernel sent it).
import type { LockScreenCard, LockScreenCardKind, LockScreenSound } from "@chariox/kernel-client/lock"
import { isRecord } from "../data/sanitize.js"

const lockScreenCardKinds: ReadonlySet<string> = new Set<LockScreenCardKind>([
  "needs_you",
  "message",
  "call",
  "notice",
])

/** The well-formed cards of `LockState.cards`, in the kernel's order; a malformed card is left out, and anything but a list is none. */
export function parseLockScreenCards(value: unknown): readonly LockScreenCard[] {
  if (!Array.isArray(value)) return []
  const out: LockScreenCard[] = []
  for (const item of value) {
    if (!isRecord(item)) continue
    if (typeof item.card_id !== "string" || !item.card_id.trim()) continue
    if (typeof item.kind !== "string" || !lockScreenCardKinds.has(item.kind)) continue
    if (typeof item.title !== "string" || !item.title.trim()) continue
    const createdAtMs = item.created_at_ms
    if (typeof createdAtMs !== "number" || !Number.isSafeInteger(createdAtMs) || createdAtMs < 0) continue
    const body = typeof item.body === "string" && item.body.trim() ? item.body : undefined
    const rawOrigin = typeof item.origin_label === "string" ? item.origin_label.replace(/[\x00-\x1f\x7f]/g, " ").trim().slice(0, 80) : ""
    const originLabel = rawOrigin || undefined
    out.push({
      card_id: item.card_id,
      kind: item.kind as LockScreenCardKind,
      ...(originLabel !== undefined ? { origin_label: originLabel } : {}),
      title: item.title,
      ...(body !== undefined ? { body } : {}),
      created_at_ms: createdAtMs,
    })
  }
  return out
}

/** `LockState.sound` (protocol 1073), or null when it is not one. */
export function parseLockScreenSound(value: unknown): LockScreenSound | null {
  if (!isRecord(value) || typeof value.title !== "string" || !value.title.trim() || typeof value.playing !== "boolean") return null
  return { title: value.title, playing: value.playing, ...(typeof value.line === "string" && value.line.trim() ? { line: value.line } : {}) }
}
