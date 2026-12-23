// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
export type InstantValue = Date | number | string

const zonedRfc3339 = /^(\d{4})-(\d{2})-(\d{2})T(\d{2}):(\d{2}):(\d{2})(?:\.\d{1,9})?(?:Z|([+-])(\d{2}):(\d{2}))$/i

function daysInMonth(year: number, month: number): number {
  if (month === 2) {
    const leap = (year % 4 === 0 && year % 100 !== 0) || year % 400 === 0
    return leap ? 29 : 28
  }
  return month === 4 || month === 6 || month === 9 || month === 11 ? 30 : 31
}

export function parseInstant(value: InstantValue): Date | null {
  if (value instanceof Date) {
    return Number.isFinite(value.getTime()) ? new Date(value.getTime()) : null
  }
  if (typeof value === "number") {
    const date = new Date(value)
    return Number.isFinite(date.getTime()) ? date : null
  }
  if (typeof value !== "string") {
    return null
  }
  const normalized = value.trim()
  const match = zonedRfc3339.exec(normalized)
  if (!match) {
    return null
  }
  const year = Number(match[1])
  const month = Number(match[2])
  const day = Number(match[3])
  const hour = Number(match[4])
  const minute = Number(match[5])
  const second = Number(match[6])
  if (
    month < 1 || month > 12
    || day < 1 || day > daysInMonth(year, month)
    || hour > 23 || minute > 59 || second > 59
  ) {
    return null
  }
  if (match[8] !== undefined && match[9] !== undefined) {
    const offsetHour = Number(match[8])
    const offsetMinute = Number(match[9])
    if (offsetHour > 23 || offsetMinute > 59) {
      return null
    }
  }
  const date = new Date(normalized)
  return Number.isFinite(date.getTime()) ? date : null
}

export function canonicalUtcInstant(value: InstantValue): string | null {
  return parseInstant(value)?.toISOString() ?? null
}

export function instantMilliseconds(value: InstantValue): number | null {
  return parseInstant(value)?.getTime() ?? null
}

export function formatLocalInstant(
  value: InstantValue,
  options: Intl.DateTimeFormatOptions,
  locales?: Intl.LocalesArgument,
): string | null {
  const instant = parseInstant(value)
  if (!instant) {
    return null
  }
  return new Intl.DateTimeFormat(locales, options).format(instant)
}

export function formatCompactLocalInstant(value: InstantValue, timeZone?: string): string | null {
  const instant = parseInstant(value)
  if (!instant) {
    return null
  }
  const parts = new Intl.DateTimeFormat("en-CA", {
    year: "numeric",
    month: "2-digit",
    day: "2-digit",
    hour: "2-digit",
    minute: "2-digit",
    hourCycle: "h23",
    timeZone,
  }).formatToParts(instant)
  const valueByPart = new Map(parts.map((part) => [part.type, part.value]))
  return `${valueByPart.get("year")}-${valueByPart.get("month")}-${valueByPart.get("day")} ${valueByPart.get("hour")}:${valueByPart.get("minute")}`
}
