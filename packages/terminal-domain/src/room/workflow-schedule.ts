// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
export type WorkflowScheduleBuilderMode =
  | "every-minute"
  | "every-5-minutes"
  | "every-hour"
  | "daily"
  | "weekdays"
  | "weekly"
  | "monthly"
  | "custom-interval"
  | "advanced-cron"

export type WorkflowScheduleIntervalUnit = "minutes" | "hours"

function workflowScheduleCronTrigger(cron: string, timezone: string) {
  const expression = cron.trim()
  const normalizedTimezone = timezone.trim() || "UTC"
  return expression ? { kind: "cron" as const, expression, timezone: normalizedTimezone } : null
}

export function workflowScheduleTriggerFromBuilder(options: {
  readonly mode: WorkflowScheduleBuilderMode
  readonly cron: string
  readonly timezone: string
  readonly time: string
  readonly weekdays: readonly string[]
  readonly monthDay: string
  readonly intervalValue: string
  readonly intervalUnit: WorkflowScheduleIntervalUnit
}): { readonly trigger: ReturnType<typeof workflowScheduleCronTrigger> | { readonly kind: "interval"; readonly every_seconds: number } | null; readonly error: string } {
  const timezone = options.timezone.trim() || "UTC"
  if (options.mode === "every-minute") {
    return { trigger: { kind: "interval", every_seconds: 60 }, error: "" }
  }
  if (options.mode === "every-5-minutes") {
    return { trigger: { kind: "interval", every_seconds: 300 }, error: "" }
  }
  if (options.mode === "every-hour") {
    return { trigger: { kind: "cron", expression: "0 0 * * * *", timezone }, error: "" }
  }
  if (options.mode === "custom-interval") {
    const interval = parsePositiveInteger(options.intervalValue)
    if (!interval) {
      return { trigger: null, error: "Interval must be a positive integer" }
    }
    const multiplier = options.intervalUnit === "hours" ? 60 * 60 : 60
    return { trigger: { kind: "interval", every_seconds: interval * multiplier }, error: "" }
  }
  if (options.mode === "advanced-cron") {
    return { trigger: workflowScheduleCronTrigger(options.cron, timezone), error: "Enter a cron expression" }
  }

  const time = parseScheduleTime(options.time)
  if (!time) {
    return { trigger: null, error: "Enter a valid time" }
  }
  const prefix = `${time.second} ${time.minute} ${time.hour}`
  if (options.mode === "daily") {
    return { trigger: { kind: "cron", expression: `${prefix} * * *`, timezone }, error: "" }
  }
  if (options.mode === "weekdays") {
    return { trigger: { kind: "cron", expression: `${prefix} * * 1-5`, timezone }, error: "" }
  }
  if (options.mode === "weekly") {
    if (options.weekdays.length === 0) {
      return { trigger: null, error: "Select at least one day" }
    }
    return {
      trigger: { kind: "cron", expression: `${prefix} * * ${options.weekdays.join(",")}`, timezone },
      error: "",
    }
  }
  const monthDay = parsePositiveInteger(options.monthDay)
  if (!monthDay || monthDay > 31) {
    return { trigger: null, error: "Select a valid day of the month" }
  }
  return { trigger: { kind: "cron", expression: `${prefix} ${monthDay} * *`, timezone }, error: "" }
}

function parseScheduleTime(value: string): { readonly hour: number; readonly minute: number; readonly second: number } | null {
  const parts = value.split(":")
  if (parts.length !== 2 && parts.length !== 3) {
    return null
  }
  const [hourRaw, minuteRaw, secondRaw = "0"] = parts
  const hour = parseZeroBasedInteger(hourRaw)
  const minute = parseZeroBasedInteger(minuteRaw)
  const second = parseZeroBasedInteger(secondRaw)
  if (hour === null || minute === null || second === null || hour > 23 || minute > 59 || second > 59) {
    return null
  }
  return { hour, minute, second }
}

function parseZeroBasedInteger(value: string): number | null {
  if (!/^\d+$/.test(value)) {
    return null
  }
  return Number.parseInt(value, 10)
}

function parsePositiveInteger(value: string): number | null {
  const parsed = parseZeroBasedInteger(value.trim())
  return parsed && parsed > 0 ? parsed : null
}

export function parseOptionalPositiveInteger(value: string): number | null | undefined {
  const trimmed = value.trim().toLowerCase()
  if (!trimmed) {
    return undefined
  }
  if (trimmed === "null" || trimmed === "unbounded") {
    return null
  }
  const parsed = Number.parseInt(trimmed, 10)
  return String(parsed) === trimmed && parsed > 0 ? parsed : undefined
}
