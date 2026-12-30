// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
// The single shared person-facing 24-hour local time formatter across kernel-client, terminal-domain, ui-shell, and CLI.
// Always uses 24-hour clock (`hourCycle: "h23"`) in the screen's local timezone unless a specific timezone is passed,
// never falling back to UTC and never printing "Z" or "UTC".

const MAX_DATE_MS = 8.64e15
const MAX_FORMATTERS = 64
const formatters = new Map<string, Intl.DateTimeFormat>()

type FormatKind =
  | "clock"
  | "clockSeconds"
  | "dayClock"
  | "dayMonth"
  | "monthDay"
  | "calendarDate"
  | "weekdayClock"
  | "dateClock"
  | "exact"
  | "compact"
  | "dateKey"

const FORMAT_OPTIONS: Record<FormatKind, { readonly locale: string | undefined; readonly options: Intl.DateTimeFormatOptions }> = {
  clock: { locale: undefined, options: { hour: "2-digit", minute: "2-digit", hourCycle: "h23" } },
  clockSeconds: { locale: undefined, options: { hour: "2-digit", minute: "2-digit", second: "2-digit", hourCycle: "h23" } },
  dayClock: { locale: undefined, options: { month: "short", day: "numeric", hour: "2-digit", minute: "2-digit", hourCycle: "h23" } },
  dayMonth: { locale: "en-GB", options: { day: "numeric", month: "short" } },
  monthDay: { locale: undefined, options: { month: "short", day: "numeric" } },
  calendarDate: { locale: undefined, options: { year: "numeric", month: "short", day: "numeric" } },
  weekdayClock: { locale: "en-GB", options: { weekday: "short", hour: "2-digit", minute: "2-digit", hourCycle: "h23" } },
  dateClock: { locale: undefined, options: { year: "numeric", month: "short", day: "numeric", hour: "2-digit", minute: "2-digit", hourCycle: "h23" } },
  exact: { locale: undefined, options: { year: "numeric", month: "numeric", day: "numeric", hour: "2-digit", minute: "2-digit", second: "2-digit", hourCycle: "h23" } },
  compact: { locale: "en-CA", options: { year: "numeric", month: "2-digit", day: "2-digit", hour: "2-digit", minute: "2-digit", hourCycle: "h23" } },
  dateKey: { locale: "en-CA", options: { year: "numeric", month: "2-digit", day: "2-digit" } },
}

function toValidDate(at: number | Date): Date | null {
  if (at instanceof Date) {
    const ms = at.getTime()
    return Number.isFinite(ms) ? at : null
  }
  if (!Number.isFinite(at) || Math.abs(at) > MAX_DATE_MS) return null
  const date = new Date(at)
  return Number.isFinite(date.getTime()) ? date : null
}

function envTimeZone(): string {
  return typeof process !== "undefined" && typeof process.env?.TZ === "string" ? process.env.TZ : ""
}

function getFormatter(kind: FormatKind, timeZone?: string): Intl.DateTimeFormat {
  const zone = typeof timeZone === "string" ? timeZone.trim() || undefined : undefined
  const key = `${kind}|${zone ?? `local:${envTimeZone()}`}`
  let formatter = formatters.get(key)
  if (formatter) return formatter
  const spec = FORMAT_OPTIONS[kind]
  try {
    formatter = new Intl.DateTimeFormat(spec.locale, zone ? { ...spec.options, timeZone: zone } : spec.options)
  } catch {
    // An invalid timezone falls back to the screen's local timezone, never UTC.
    formatter = new Intl.DateTimeFormat(spec.locale, spec.options)
  }
  if (formatters.size >= MAX_FORMATTERS) {
    const oldest = formatters.keys().next().value
    if (oldest !== undefined) formatters.delete(oldest)
  }
  formatters.set(key, formatter)
  return formatter
}

/** "08:41" (24h local time). */
export function clockTime(at: number | Date, timeZone?: string): string {
  const date = toValidDate(at)
  return date ? getFormatter("clock", timeZone).format(date) : ""
}

/** "08:41:07" (24h local time with seconds). */
export function clockTimeWithSeconds(at: number | Date, timeZone?: string): string {
  const date = toValidDate(at)
  return date ? getFormatter("clockSeconds", timeZone).format(date) : ""
}

/** "Dec 23, 08:41" (24h local time). */
export function dayAndClockTime(at: number | Date, timeZone?: string): string {
  const date = toValidDate(at)
  return date ? getFormatter("dayClock", timeZone).format(date) : ""
}

/** "23 Dec" (local calendar day and month). */
export function dayMonth(at: number | Date, timeZone?: string): string {
  const date = toValidDate(at)
  return date ? getFormatter("dayMonth", timeZone).format(date) : ""
}

/** "Tue 08:41" (24h local time with weekday). */
export function weekdayAndClockTime(at: number | Date, timeZone?: string): string {
  const date = toValidDate(at)
  return date ? getFormatter("weekdayClock", timeZone).format(date) : ""
}

/** "Dec 23, 2026, 08:41" (24h local time). */
export function dateAndClockTime(at: number | Date, timeZone?: string): string {
  const date = toValidDate(at)
  return date ? getFormatter("dateClock", timeZone).format(date) : ""
}

/** "12/23/2026, 08:41:07" (24h local date and time with seconds). */
export function exactDateTime(at: number | Date): string {
  const date = toValidDate(at)
  return date ? getFormatter("exact").format(date) : ""
}

/** "2026-12-23 08:41" (compact 24h local date and time, no Z, no UTC). */
export function compactLocalDateTime(at: number | Date, timeZone?: string): string {
  const date = toValidDate(at)
  if (!date) return ""
  const parts = getFormatter("compact", timeZone).formatToParts(date)
  const byType = new Map(parts.map(part => [part.type, part.value]))
  return `${byType.get("year")}-${byType.get("month")}-${byType.get("day")} ${byType.get("hour")}:${byType.get("minute")}`
}

/** "2026-12-28" in the local (or requested) calendar day, for same-day comparisons. */
export function localDateKey(at: number | Date, timeZone?: string): string {
  const date = toValidDate(at)
  return date ? getFormatter("dateKey", timeZone).format(date) : ""
}

/** "15:21" when on the same local day as `referenceMs`, else "Dec 29 00:20" (24h local time, h23). */
export function formatLocalClockOrDay(instantMs: number, referenceMs = instantMs, timeZone?: string): string {
  const clock = clockTime(instantMs, timeZone)
  if (!clock) return ""
  if (localDateKey(instantMs, timeZone) === localDateKey(referenceMs, timeZone)) return clock
  const date = toValidDate(instantMs)
  const day = date ? getFormatter("monthDay", timeZone).format(date) : ""
  return day ? `${day} ${clock}` : clock
}

/** The screen's current IANA time zone (e.g. "Europe/Madrid"), or undefined if unavailable. */
export function browserTimeZone(): string | undefined {
  try {
    const tz = Intl.DateTimeFormat().resolvedOptions().timeZone?.trim()
    return tz && tz.length <= 64 ? tz : undefined
  } catch {
    return undefined
  }
}

/** Wait due/expected clock: "19:09" within 24h, "Tue 19:09" when >= 24h away (24h local time). */
export function formatWaitClock(atMs: number, nowMs: number, timeZone?: string): string {
  const awayMs = atMs - nowMs
  return awayMs >= 24 * 60 * 60 * 1000 ? weekdayAndClockTime(atMs, timeZone) : clockTime(atMs, timeZone)
}

function sameCalendarYear(a: number, b: number, timeZone?: string): boolean {
  const left = localDateKey(a, timeZone)
  const right = localDateKey(b, timeZone)
  return left.length >= 4 && left.slice(0, 4) === right.slice(0, 4)
}

/** Calendar event start in the screen's timezone and reader's language (all-day stays on its calendar date in UTC). */
export function formatCalendarStart(startMs: number, allDay = false, referenceMs = Date.now(), timeZone?: string): string {
  const date = toValidDate(startMs)
  if (!date) return ""
  if (allDay) {
    const kind = sameCalendarYear(startMs, referenceMs, "UTC") ? "monthDay" : "calendarDate"
    return getFormatter(kind, "UTC").format(date)
  }
  return sameCalendarYear(startMs, referenceMs, timeZone)
    ? dayAndClockTime(date, timeZone)
    : dateAndClockTime(date, timeZone)
}

/** Calendar event span in the screen's timezone and reader's language. */
export function formatCalendarRange(startMs: number, endMs: number, allDay = false, referenceMs = Date.now(), timeZone?: string): string {
  if (!toValidDate(startMs) || !toValidDate(endMs)) return ""
  if (allDay) {
    const lastDayMs = endMs - 86_400_000
    if (lastDayMs <= startMs) return formatCalendarStart(startMs, true, referenceMs)
    return `${formatCalendarStart(startMs, true, referenceMs)} – ${formatCalendarStart(lastDayMs, true, referenceMs)}`
  }
  const start = formatCalendarStart(startMs, false, referenceMs, timeZone)
  if (localDateKey(startMs, timeZone) === localDateKey(endMs, timeZone)) {
    return `${start} – ${clockTime(endMs, timeZone)}`
  }
  return `${start} – ${formatCalendarStart(endMs, false, referenceMs, timeZone)}`
}

/** Format a Calendar reminder notice body from its structured `itemData` (`startMs`, `allDay`, optional `location`) in the screen's local time. */
export function formatCalendarReminderBody(
  body: string | null,
  itemData: unknown,
  referenceMs = Date.now(),
  timeZone?: string,
): string | null {
  if (!itemData || typeof itemData !== "object" || Array.isArray(itemData)) return body
  const data = itemData as Record<string, unknown>
  if (typeof data.startMs !== "number" || !Number.isFinite(data.startMs)) return body
  const startText = formatCalendarStart(data.startMs, data.allDay === true, referenceMs, timeZone)
  if (!startText) return body
  const explicitLocation = typeof data.location === "string" ? data.location.trim() : ""
  const fallbackLocation = !explicitLocation && body
    ? (() => {
        const sep = body.indexOf(" · ")
        return sep >= 0 ? body.slice(sep + 3).trim() : ""
      })()
    : ""
  const location = explicitLocation || fallbackLocation
  return location ? `${startText} · ${location}` : startText
}
