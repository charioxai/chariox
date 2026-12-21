// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// APP-CONFIRM-01: the App and publisher a person confirms an action for, as the kernel wrote them from the verified release.
// The App's own preview is pixels in the card's browser region, or, when no App Tab shows it, plain rows the App's backend
// answered (`preview`); none of the six frame words is App-supplied text. The kernel also states the exact `input` it will run.

export interface AppConfirmation {
  readonly installationId: string
  readonly appId: string
  readonly appName: string
  readonly publisherId: string
  readonly publisherName: string
  readonly actionName: string
  /** The exact input the kernel runs on Confirm, as the kernel formatted it (stable pretty JSON as the agent supplied it, cut with a byte count). */
  readonly input: string
  /** The App's own rows for this exact input; the kernel bounded them. Absent when a Tab shows the preview. */
  readonly preview?: readonly { readonly label: string; readonly value: string }[]
}

export const isAppConfirmationInteraction = (interactionId: string): boolean => interactionId.startsWith("app-confirm-")

/** Whether an `app_view_confirmation` interaction carries structured backend preview rows and needs no protected browser region review. */
export function hasInlineAppConfirmationPreview(interaction: { readonly appConfirmation?: AppConfirmation; readonly browserRegion?: unknown }): boolean {
  return Boolean(interaction.appConfirmation?.preview?.length && !interaction.browserRegion)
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
    || key === "input"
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

/** The frame an `app_confirmation` card field states, or undefined when it is not exactly the kernel's seven words (and, when a backend supplied it, well-formed preview rows). */
export function readAppConfirmation(value: unknown): AppConfirmation | undefined {
  if (value === null || typeof value !== "object" || Array.isArray(value)) return undefined
  const record = value as Record<string, unknown>
  let frameKeys = 0
  for (const key in record) {
    if (!hasOwn.call(record, key) || key === "preview") continue
    if (!isFrameField(key)) return undefined
    frameKeys++
  }
  if (frameKeys !== 7) return undefined
  const rawPreview = record.preview
  const preview = rawPreview === undefined ? undefined : readPreview(rawPreview)
  if (preview === null) return undefined
  const installationId = record.installation_id
  const appId = record.app_id
  const appName = record.app_name
  const publisherId = record.publisher_id
  const publisherName = record.publisher_name
  const actionName = record.action_name
  const input = record.input
  if (
    !isText(installationId)
    || !isText(appId)
    || !isText(appName)
    || !isText(publisherId)
    || !isText(publisherName)
    || !isText(actionName)
    || !isText(input)
  ) return undefined
  return preview
    ? { installationId, appId, appName, publisherId, publisherName, actionName, input, preview }
    : { installationId, appId, appName, publisherId, publisherName, actionName, input }
}
