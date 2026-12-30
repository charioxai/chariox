// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// APP-CONFIRM-01: the App, publisher and kind of action a person is asked about, as the kernel wrote them from the verified
// release. The App's own rows for the call (`preview`) are plain text its backend answered; the kernel also states the exact
// `input` it will run.

import type { AppActionLabel } from "@chariox/kernel-client/kernel-types"
import { formatCalendarRange } from "@chariox/kernel-client/local-clock"

export interface AppConfirmationTimeRange {
  readonly startMs: number
  readonly endMs: number
  readonly allDay: boolean
}

export interface AppConfirmationPreviewRow {
  readonly label: string
  readonly value: string
  readonly timeRange?: AppConfirmationTimeRange
}

export interface AppConfirmation {
  readonly installationId: string
  readonly appId: string
  readonly appName: string
  readonly publisherId: string
  readonly publisherName: string
  readonly actionName: string
  /** What the App calls this kind of action; the switch in Settings has the same name. */
  readonly groupName: string
  /** What the App says such an action does to the world. */
  readonly labels: readonly AppActionLabel[]
  /** The exact input the kernel runs on Confirm, as the kernel formatted it (stable pretty JSON as the agent supplied it, cut with a byte count). */
  readonly input: string
  /** The App's own rows for this exact input; the kernel bounded them. Absent when the App has none for it. */
  readonly preview?: readonly AppConfirmationPreviewRow[]
}

export const isAppConfirmationInteraction = (interactionId: string): boolean => interactionId.startsWith("app-confirm-")

/** What the card shows of the call: the App's own rows (rendering any structured `timeRange` in this screen's time zone and language), or the input itself when the App has none. */
export function appConfirmationRows(confirmation: AppConfirmation): readonly { readonly label: string; readonly value: string }[] {
  if (confirmation.preview) {
    let hasTimeRange = false
    for (let i = 0; i < confirmation.preview.length; i++) {
      if (confirmation.preview[i]!.timeRange) {
        hasTimeRange = true
        break
      }
    }
    if (!hasTimeRange) return confirmation.preview
    return confirmation.preview.map(row => {
      if (!row.timeRange) return row
      const formatted = formatCalendarRange(row.timeRange.startMs, row.timeRange.endMs, row.timeRange.allDay)
      return formatted ? { label: row.label, value: formatted } : { label: row.label, value: row.value }
    })
  }
  return confirmation.input === "{}" ? [] : [{ label: "Input", value: confirmation.input }]
}

const hasOwn = Object.prototype.hasOwnProperty
const TIME_RANGE_MAX_MS = 8_640_000_000_000_000
const DAY_MS = 86_400_000

const isText = (word: unknown): word is string => typeof word === "string" && word.trim().length > 0
// A call without input still states `{}`, so the input is never empty.

function isFrameField(key: string): boolean {
  return key === "installation_id"
    || key === "app_id"
    || key === "app_name"
    || key === "publisher_id"
    || key === "publisher_name"
    || key === "action_name"
    || key === "group_name"
    || key === "input"
}

const labelNames: readonly AppActionLabel[] = ["private", "reaches_people", "spends", "permanent", "security"]

function readLabels(value: unknown): readonly AppActionLabel[] | null {
  if (value === undefined) return []
  if (!Array.isArray(value)) return null
  const labels = labelNames.filter(label => value.includes(label))
  return labels.length === value.length ? labels : null
}

function readTimeRange(value: unknown): AppConfirmationTimeRange | null {
  if (value === null || typeof value !== "object" || Array.isArray(value)) return null
  const record = value as Record<string, unknown>
  for (const key in record) {
    if (hasOwn.call(record, key) && key !== "start_ms" && key !== "end_ms" && key !== "all_day") return null
  }
  const startMs = record.start_ms
  const endMs = record.end_ms
  if (
    typeof startMs !== "number" || !Number.isSafeInteger(startMs) || startMs < 0 || startMs > TIME_RANGE_MAX_MS
    || typeof endMs !== "number" || !Number.isSafeInteger(endMs) || endMs < 0 || endMs > TIME_RANGE_MAX_MS
    || endMs <= startMs
  ) return null
  const rawAllDay = record.all_day
  if (rawAllDay !== undefined && typeof rawAllDay !== "boolean") return null
  const allDay = rawAllDay === true
  if (allDay && (startMs % DAY_MS !== 0 || endMs % DAY_MS !== 0)) return null
  return { startMs, endMs, allDay }
}

function readPreview(value: unknown): AppConfirmation["preview"] | null {
  if (!Array.isArray(value) || value.length === 0) return null
  const rows: AppConfirmationPreviewRow[] = []
  for (let i = 0; i < value.length; i++) {
    const row = value[i]
    if (row === null || typeof row !== "object" || Array.isArray(row)) return null
    const record = row as Record<string, unknown>
    for (const key in record) {
      if (hasOwn.call(record, key) && key !== "label" && key !== "value" && key !== "time_range") return null
    }
    const label = record.label
    const text = record.value
    if (!isText(label) || !isText(text)) return null
    const rawRange = record.time_range
    if (rawRange !== undefined && rawRange !== null) {
      const timeRange = readTimeRange(rawRange)
      if (!timeRange) return null
      rows.push({ label, value: text, timeRange })
    } else {
      rows.push({ label, value: text })
    }
  }
  return rows
}

/** The frame an `app_confirmation` card field states, or undefined when it is not exactly the kernel's eight words (and well-formed labels and preview rows, when it has them). */
export function readAppConfirmation(value: unknown): AppConfirmation | undefined {
  if (value === null || typeof value !== "object" || Array.isArray(value)) return undefined
  const record = value as Record<string, unknown>
  let frameKeys = 0
  for (const key in record) {
    if (!hasOwn.call(record, key) || key === "preview" || key === "labels") continue
    if (!isFrameField(key)) return undefined
    frameKeys++
  }
  if (frameKeys !== 8) return undefined
  const rawPreview = record.preview
  const preview = rawPreview === undefined ? undefined : readPreview(rawPreview)
  const labels = readLabels(record.labels)
  if (preview === null || labels === null) return undefined
  const installationId = record.installation_id
  const appId = record.app_id
  const appName = record.app_name
  const publisherId = record.publisher_id
  const publisherName = record.publisher_name
  const actionName = record.action_name
  const groupName = record.group_name
  const input = record.input
  if (
    !isText(installationId)
    || !isText(appId)
    || !isText(appName)
    || !isText(publisherId)
    || !isText(publisherName)
    || !isText(actionName)
    || !isText(groupName)
    || !isText(input)
  ) return undefined
  return preview
    ? { installationId, appId, appName, publisherId, publisherName, actionName, groupName, labels, input, preview }
    : { installationId, appId, appName, publisherId, publisherName, actionName, groupName, labels, input }
}
