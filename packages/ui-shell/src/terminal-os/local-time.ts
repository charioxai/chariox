// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
let shortDateFormatter: Intl.DateTimeFormat | undefined
let fullDateFormatter: Intl.DateTimeFormat | undefined
let clockTimeFormatter: Intl.DateTimeFormat | undefined

const sameLocalDay = (left: Date, right: Date) =>
  left.getFullYear() === right.getFullYear() && left.getMonth() === right.getMonth() && left.getDate() === right.getDate()

function dayLabel(date: Date, now: Date) {
  if (sameLocalDay(date, now)) return "Today"
  const yesterday = new Date(now.getFullYear(), now.getMonth(), now.getDate() - 1)
  if (sameLocalDay(date, yesterday)) return "Yesterday"
  const formatter = date.getFullYear() === now.getFullYear()
    ? shortDateFormatter ??= new Intl.DateTimeFormat(undefined, { month: "short", day: "numeric" })
    : fullDateFormatter ??= new Intl.DateTimeFormat(undefined, { month: "short", day: "numeric", year: "numeric" })
  return formatter.format(date)
}

export function localDay(stamp: number, now = new Date()) {
  return dayLabel(new Date(stamp), now)
}

/** "Today, 10:40", "Yesterday, 08:41" or "Oct 31, 09:16". */
export function localTime(stamp: number, now = new Date(), compact = false) {
  const date = new Date(stamp)
  const day = dayLabel(date, now)
  clockTimeFormatter ??= new Intl.DateTimeFormat(undefined, { hour: "2-digit", minute: "2-digit", hourCycle: "h23" })
  const time = clockTimeFormatter.format(date)
  if (compact) return day === "Today" ? time : `${day} ${time}`
  return `${day}, ${time}`
}
