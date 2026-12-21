const ABSOLUTE_RFC3339_PATTERN = /^(\d{4})-(\d{2})-(\d{2})T(\d{2}):(\d{2}):(\d{2})(?:\.\d+)?(?:Z|([+-])(\d{2}):(\d{2}))$/

export function parseAbsoluteInstantMs(value: string): number {
  const match = typeof value === "string" ? ABSOLUTE_RFC3339_PATTERN.exec(value) : null
  if (!match) {
    throw new Error("timestamp must be RFC 3339 with an explicit timezone")
  }
  const year = Number(match[1])
  const month = Number(match[2])
  const day = Number(match[3])
  const hour = Number(match[4])
  const minute = Number(match[5])
  const second = Number(match[6])
  const offsetHour = match[8] !== undefined ? Number(match[8]) : 0
  const offsetMinute = match[9] !== undefined ? Number(match[9]) : 0
  const calendarDate = new Date(Date.UTC(year, month - 1, day))
  const validCalendarDate =
    month >= 1
    && month <= 12
    && day >= 1
    && calendarDate.getUTCFullYear() === year
    && calendarDate.getUTCMonth() === month - 1
    && calendarDate.getUTCDate() === day
    && hour <= 23
    && minute <= 59
    && second <= 59
    && offsetHour <= 23
    && offsetMinute <= 59
  if (!validCalendarDate) {
    throw new Error("timestamp must be a valid RFC 3339 instant")
  }
  const milliseconds = Date.parse(value)
  if (!Number.isFinite(milliseconds)) {
    throw new Error("timestamp must be a valid RFC 3339 instant")
  }
  return milliseconds
}

export function parseAbsoluteInstantMsOrNull(value: string): number | null {
  try {
    return parseAbsoluteInstantMs(value)
  } catch {
    return null
  }
}

export function canonicalUtcInstant(value: string): string {
  return new Date(parseAbsoluteInstantMs(value)).toISOString()
}
