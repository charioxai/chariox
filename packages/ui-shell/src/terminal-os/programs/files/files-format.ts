// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import type { detectFormat } from "@chariox/terminal-domain/files"

/** The domain's format detection; the viewer takes it as a parameter so a test can give it its own. */
export type DetectFormat = typeof detectFormat

const units = ["B", "KB", "MB", "GB", "TB"] as const

/** "12.4 MB": decimal units, one decimal below ten. */
export function byteLabel(bytes: number): string {
  let value = bytes, unit = 0
  while (value >= 1000 && unit < units.length - 1) { value /= 1000; unit++ }
  return `${unit === 0 || value >= 10 ? Math.round(value) : Math.round(value * 10) / 10} ${units[unit]}`
}

let formatter: Intl.DateTimeFormat | null = null
export const dateLabel = (ms: number | null): string => {
  if (ms === null) return "—"
  formatter ??= new Intl.DateTimeFormat(undefined, { dateStyle: "medium", timeStyle: "short" })
  return formatter.format(ms)
}
