// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
import type { RuntimeNoticeKind } from "./kernel-types-history.js"
import { formatLocalClockOrDay } from "./local-clock.js"

export type TerminalRuntimeNoticeEffect = "failure" | "info"

/** Parse a wire or stored notice_kind strictly: missing or unknown stays undefined (never defaulted to "status"). */
export function parseRuntimeNoticeKind(value: unknown): RuntimeNoticeKind | undefined {
  return value === "status" || value === "error" || value === "internal"
    ? value
    : undefined
}

/**
 * The one shared visibility rule for web, phone, transcript-view, kernel-client, and terminal:
 * an agent's conversation shows a notice ONLY when its kind is "error" (real errors for the person
 * and usage-over notices on protocol 1124). "status", "internal", missing, and unknown kinds are hidden
 * for both new and stored history rows without altering stored history.
 */
export function runtimeNoticeShouldRenderInAgentPane(
  message: string,
  noticeKind?: unknown,
): boolean {
  return typeof message === "string"
    && message.trim().length > 0
    && parseRuntimeNoticeKind(noticeKind) === "error"
}

export function runtimeNoticeEffect(noticeKind?: unknown): TerminalRuntimeNoticeEffect {
  return parseRuntimeNoticeKind(noticeKind) === "error" ? "failure" : "info"
}

export function runtimeNoticeEntryRole(noticeKind?: unknown): "error" | "status" {
  return parseRuntimeNoticeKind(noticeKind) === "error" ? "error" : "status"
}

const MONTHS: Readonly<Record<string, number>> = {
  jan: 0, feb: 1, mar: 2, apr: 3, may: 4, jun: 5,
  jul: 6, aug: 7, sep: 8, oct: 9, nov: 10, dec: 11,
}

const FULL_UTC_PATTERN = /\b(\d{4})-(\d{2})-(\d{2})[ T](\d{2}):(\d{2})(?::(\d{2}))?\s*(?:UTC|Z)\b/g
const MONTH_DAY_UTC_PATTERN = /\b(Jan|Feb|Mar|Apr|May|Jun|Jul|Aug|Sep|Oct|Nov|Dec)\s+(\d{1,2}),?\s+(\d{2}):(\d{2})\s+UTC\b/g
const CLOCK_ONLY_UTC_PATTERN = /\b(\d{2}):(\d{2})\s+UTC\b/g

function formatLocalInstant(
  instantMs: number,
  referenceMs: number,
  timeZone?: string,
): string {
  return formatLocalClockOrDay(instantMs, referenceMs, timeZone)
}

function resolveClockOnlyUtcMs(hour: number, minute: number, referenceMs: number): number {
  const ref = new Date(referenceMs)
  let candidate = Date.UTC(ref.getUTCFullYear(), ref.getUTCMonth(), ref.getUTCDate(), hour, minute, 0)
  // A reset time written as HH:MM UTC is near/after the notice timestamp; if it wraps past midnight UTC, roll forward a day.
  if (candidate < referenceMs - 12 * 3_600_000) {
    candidate += 24 * 3_600_000
  }
  return candidate
}

/** Format shown runtime notice text for a person: convert UTC clocks into the person's local time. */
export function formatRuntimeNoticeMessage(
  message: string,
  options: { readonly timestampMs?: number | undefined; readonly timeZone?: string | undefined } = {},
): string {
  if (!message || !/\b(?:UTC|Z)\b/.test(message)) return message
  const referenceMs = typeof options.timestampMs === "number" && Number.isFinite(options.timestampMs)
    ? options.timestampMs
    : Date.now()
  const timeZone = options.timeZone
  let formatted = message.replace(
    FULL_UTC_PATTERN,
    (match, y: string, mo: string, d: string, h: string, mi: string, s?: string) => {
      const year = Number(y), month = Number(mo), day = Number(d), hour = Number(h), minute = Number(mi), second = s ? Number(s) : 0
      if (month < 1 || month > 12 || day < 1 || day > 31 || hour > 23 || minute > 59 || second > 59) return match
      return formatLocalInstant(Date.UTC(year, month - 1, day, hour, minute, second), referenceMs, timeZone)
    },
  )
  formatted = formatted.replace(
    MONTH_DAY_UTC_PATTERN,
    (match, mon: string, d: string, h: string, mi: string) => {
      const month = MONTHS[mon.toLowerCase()]
      const day = Number(d), hour = Number(h), minute = Number(mi)
      if (month === undefined || day < 1 || day > 31 || hour > 23 || minute > 59) return match
      const ref = new Date(referenceMs)
      let year = ref.getUTCFullYear()
      let candidate = Date.UTC(year, month, day, hour, minute, 0)
      if (candidate < referenceMs - 180 * 86_400_000) {
        candidate = Date.UTC(year + 1, month, day, hour, minute, 0)
      }
      return formatLocalInstant(candidate, referenceMs, timeZone)
    },
  )
  formatted = formatted.replace(
    CLOCK_ONLY_UTC_PATTERN,
    (match, h: string, mi: string) => {
      const hour = Number(h), minute = Number(mi)
      if (hour > 23 || minute > 59) return match
      return formatLocalInstant(resolveClockOnlyUtcMs(hour, minute, referenceMs), referenceMs, timeZone)
    },
  )
  return formatted
}
