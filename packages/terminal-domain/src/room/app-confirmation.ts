// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// APP-CONFIRM-01: the App, publisher and kind of action a person is asked about, as the kernel wrote them from the verified
// release. The App's own rows for the call (`preview`) are plain text its backend answered; the kernel also states the exact
// `input` it will run.

import type { AppActionLabel } from "@chariox/kernel-client/kernel-types"
import { formatCalendarRange } from "@chariox/kernel-client/local-clock"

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
  readonly preview?: readonly { readonly label: string; readonly value: string }[]
}

export const isAppConfirmationInteraction = (interactionId: string): boolean => interactionId.startsWith("app-confirm-")

const CALENDAR_APP_ID = "com.chariox.calendar"
const ISO_RANGE = /^(\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}(?:\.\d+)?Z)\s*[–-]\s*(\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}(?:\.\d+)?Z)$/

function calendarWhenFromInput(input: string): { startMs: number; endMs: number; allDay: boolean } | null {
  try {
    const parsed = JSON.parse(input) as Record<string, unknown> | null
    if (!parsed || typeof parsed !== "object" || Array.isArray(parsed)) return null
    if (typeof parsed.startMs === "number" && Number.isFinite(parsed.startMs) && typeof parsed.endMs === "number" && Number.isFinite(parsed.endMs)) {
      return { startMs: parsed.startMs, endMs: parsed.endMs, allDay: parsed.allDay === true }
    }
  } catch {
    // Truncated or non-JSON input falls back to the preview row itself.
  }
  return null
}

function formatCalendarWhenRow(value: string, input: string): string {
  const fromInput = calendarWhenFromInput(input)
  if (fromInput) {
    return formatCalendarRange(fromInput.startMs, fromInput.endMs, fromInput.allDay) || value
  }
  const match = ISO_RANGE.exec(value.trim())
  if (!match) return value
  const startMs = Date.parse(match[1]!)
  const endMs = Date.parse(match[2]!)
  if (!Number.isFinite(startMs) || !Number.isFinite(endMs)) return value
  return formatCalendarRange(startMs, endMs, false) || value
}

/** What the card shows of the call: the App's own rows, or the input itself when the App has none. */
export function appConfirmationRows(confirmation: AppConfirmation): NonNullable<AppConfirmation["preview"]> {
  if (confirmation.preview) {
    if (confirmation.appId !== CALENDAR_APP_ID) return confirmation.preview
    return confirmation.preview.map(row =>
      row.label === "When" ? { label: row.label, value: formatCalendarWhenRow(row.value, confirmation.input) } : row,
    )
  }
  return confirmation.input === "{}" ? [] : [{ label: "Input", value: confirmation.input }]
}

const hasOwn = Object.prototype.hasOwnProperty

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

function readPreview(value: unknown): AppConfirmation["preview"] | null {
  if (!Array.isArray(value) || value.length === 0) return null
  const rows: { label: string; value: string }[] = []
  for (let i = 0; i < value.length; i++) {
    const row = value[i]
    if (row === null || typeof row !== "object" || Array.isArray(row)) return null
    const record = row as Record<string, unknown>
    for (const key in record) {
      if (hasOwn.call(record, key) && key !== "label" && key !== "value") return null
    }
    const label = record.label
    const text = record.value
    if (!isText(label) || !isText(text)) return null
    rows.push({ label, value: text })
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
