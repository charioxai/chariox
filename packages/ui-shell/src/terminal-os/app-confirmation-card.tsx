// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// What a person confirms for an App action, as the kernel's own card states it: the App and publisher it verified and the action's name.
// The App's own preview of the exact input sits directly on the card when its backend serves structured rows and no browser region is
// required; raw JSON input stays tucked under Technical details by default while remaining inspectable.
import { memo, useState } from "react"
import { runtimeCardCopy } from "@chariox/kernel-client/runtime-card-types"
import { hasInlineAppConfirmationPreview, type AppConfirmation, type RoomInteraction, type RoomInteractionChoice } from "@chariox/terminal-domain"
import { ActionControl } from "./action-control.js"

const isTruncatedInput = (input: string) => /\n… \d+ more bytes$/.test(input)

export { hasInlineAppConfirmationPreview }

/** Whether a choice cancels an `app_view_confirmation` card (kept visible/enabled even when styled secondary). */
export function isAppConfirmationCancelChoice(choice: Pick<RoomInteractionChoice, "id" | "style">): boolean {
  return choice.id === "cancel" || choice.style === "danger"
}

/** Plain-words heading for an `app_view_confirmation` card: prefers the kernel's plain title over raw `Confirm <action>` jargon. */
export function appConfirmationTitle(interaction: RoomInteraction, asker: string): string {
  const confirming = interaction.appConfirmation
  if (!confirming) return interaction.title
  const raw = interaction.title.trim()
  if (raw && raw !== `Confirm ${confirming.actionName}`) return raw
  if (hasInlineAppConfirmationPreview(interaction)) {
    const words = confirming.actionName.replace(/_/g, " ").trim()
    return words ? `${words.charAt(0).toUpperCase()}${words.slice(1)}?` : `${asker} asks you to confirm`
  }
  return `${asker} asks you to confirm ${confirming.actionName}`
}

/** Structured preview rows (`To`, `Subject`, `Text`, etc.) rendered inline on the card with zero raw JSON. */
export const AppConfirmationPreviewRows = memo(function AppConfirmationPreviewRows({ preview, className = "work-preview-rows" }: { readonly preview: NonNullable<AppConfirmation["preview"]>; readonly className?: string }) {
  return (
    <dl className={className} data-app-inline-preview>
      {preview.map((row, index) => <div key={index}><dt>{row.label}</dt><dd>{row.value}</dd></div>)}
    </dl>
  )
})

export const AppConfirmationDetail = memo(function AppConfirmationDetail({ confirmation, asker, title, onInspectFullInput }: { readonly confirmation: AppConfirmation; readonly asker: string; readonly title?: string; readonly onInspectFullInput?: () => Promise<string> }) {
  const [fullInput, setFullInput] = useState<string | null>(null)
  const [loading, setLoading] = useState(false)
  const [inspectError, setInspectError] = useState<string | null>(null)
  const truncated = isTruncatedInput(confirmation.input)

  const inspect = async () => {
    if (!onInspectFullInput || loading) return
    setLoading(true)
    setInspectError(null)
    try {
      setFullInput(await onInspectFullInput())
    } catch (error) {
      setInspectError(error instanceof Error ? error.message : "Could not load full input.")
    } finally {
      setLoading(false)
    }
  }

  const frameRows = (
    <dl className="pay-rows ap-ask-copy">
      <div><dt>App</dt><dd>{confirmation.appName}</dd></div>
      <div><dt>Publisher</dt><dd>{confirmation.publisherName}</dd></div>
      <div><dt>Action</dt><dd>{confirmation.actionName}</dd></div>
    </dl>
  )

  const rawInput = (
    <>
      {fullInput !== null
        ? <pre className="app-confirm-input" data-app-input data-app-full-input>{fullInput}</pre>
        : <pre className="app-confirm-input" data-app-input>{confirmation.input}</pre>}
      {truncated && onInspectFullInput && fullInput === null ? (
        <div className="work-editor-actions">
          <ActionControl action="interaction.answer"><button type="button" data-action="inspect-full-input" disabled={loading} onClick={() => { void inspect() }}>
            {runtimeCardCopy.app_view_confirmation.inspect_full_input}
          </button></ActionControl>
        </div>
      ) : null}
      {inspectError ? <p role="alert">{inspectError}</p> : null}
    </>
  )

  if (confirmation.preview?.length) {
    return <>
      <p className="ap-ask-text"><strong>{title || `${asker} asks you to confirm ${confirmation.actionName}`}</strong></p>
      <dl className="pay-rows ap-ask-copy" data-app-preview>
        {confirmation.preview.map((row, index) => <div key={index}><dt>{row.label}</dt><dd>{row.value}</dd></div>)}
      </dl>
      <details className="app-confirm-technical" data-app-technical-details>
        <summary>Technical details</summary>
        {frameRows}
        {rawInput}
      </details>
    </>
  }

  return <>
    <p className="ap-ask-text"><strong>{asker} asks you to confirm {confirmation.actionName}</strong></p>
    {frameRows}
    {rawInput}
  </>
})
