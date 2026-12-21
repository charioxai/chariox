// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
export type InstantValue = Date | number | string

const zonedRfc3339 = /^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}(?:\.\d{1,9})?(?:Z|[+-]\d{2}:\d{2})$/i

export function parseInstant(value: InstantValue): Date | null {
  if (value instanceof Date) {
    return Number.isFinite(value.getTime()) ? new Date(value.getTime()) : null
  }
  if (typeof value === "number") {
    const date = new Date(value)
    return Number.isFinite(date.getTime()) ? date : null
  }
  const normalized = value.trim()
  if (!zonedRfc3339.test(normalized)) {
    return null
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
