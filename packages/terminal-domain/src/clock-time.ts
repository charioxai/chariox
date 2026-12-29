// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The one way Chariox writes a time of day: 08:41, in every place and under every browser language. Dates keep the reader's own order.
const format = (options: Intl.DateTimeFormatOptions) => {
  // Building a formatter costs far more than using one.
  let formatter: Intl.DateTimeFormat | undefined
  return (at: number | Date): string => Number.isNaN(new Date(at).getTime()) ? "" : (formatter ??= new Intl.DateTimeFormat(undefined, { ...options, hourCycle: "h23" })).format(at)
}
const clock = { hour: "2-digit", minute: "2-digit" } as const
const numericDate = { year: "numeric", month: "numeric", day: "numeric" } as const

// A stamp that is no date reads as nothing.
/** "08:41" */
export const clockTime = format(clock)
/** "08:41:07" */
export const clockTimeWithSeconds = format({ ...clock, second: "2-digit" })
/** "Dec 23, 08:41" */
export const dayAndClockTime = format({ month: "short", day: "numeric", ...clock })
/** "Dec 23, 2026, 08:41" */
export const dateAndClockTime = format({ year: "numeric", month: "short", day: "numeric", ...clock })
/** "12/23/2026, 08:41:07" */
export const exactDateTime = format({ ...numericDate, ...clock, second: "2-digit" })

/** Quiet hours mirror the native time input, which follows the browser locale. */
export function formatQuietHoursClock(hour: number, minute: number, locale?: string): string {
  return new Intl.DateTimeFormat(locale, clock).format(new Date(2000, 0, 1, hour, minute))
}
