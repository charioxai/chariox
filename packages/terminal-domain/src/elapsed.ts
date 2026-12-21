// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
const minute = 60_000

const units = [
  ["y", 365 * 24 * 60],
  ["M", 30 * 24 * 60],
  ["w", 7 * 24 * 60],
  ["d", 24 * 60],
  ["h", 60],
  ["m", 1],
] as const

/** Compact relative time: the two largest units, for example "1d 4h". */
export function formatElapsed(timestamp: number, now = Date.now()): string {
  let remaining = Math.max(0, Math.floor((now - timestamp) / minute))
  const parts: string[] = []

  for (const [label, size] of units) {
    const value = Math.floor(remaining / size)
    if (!value) continue
    parts.push(`${value}${label}`)
    remaining -= value * size
    if (parts.length === 2) break
  }

  return parts.join(" ") || "0m"
}
