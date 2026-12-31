// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// What a person answers when an agent wants to use an App: the App and the group of actions in the title, what the App says such an
// action does to the world, and the App's own rows for this call (or the call's input when it has none). The rest sits under
// Technical details.
import { memo, useState } from "react"
import { runtimeCardCopy } from "@chariox/kernel-client/runtime-card-copy"
import { appConfirmationRows, type AppConfirmation } from "@chariox/terminal-domain"
import { ActionControl } from "./action-control.js"

const isTruncatedInput = (input: string) => /\n… \d+ more bytes$/.test(input)

/** "Someone else will receive or see it. It cannot be undone." in the words the kernel's own message uses; empty when the App says neither. */
export const appConfirmationFacts = (confirmation: AppConfirmation): string =>
  confirmation.labels.map(label => runtimeCardCopy.app_view_confirmation[`fact_${label}`]).join(" ")

/** True when AppConfirmationSummary renders at least one row or fact inside the card. */
export const hasAppConfirmationSummary = (confirmation: AppConfirmation): boolean =>
  appConfirmationFacts(confirmation).length > 0 || appConfirmationRows(confirmation).length > 0

/** What the action does and what it is about, on the card itself. */
export const AppConfirmationSummary = memo(function AppConfirmationSummary({ confirmation, className = "work-preview-rows" }: { readonly confirmation: AppConfirmation; readonly className?: string }) {
  const facts = appConfirmationFacts(confirmation), rows = appConfirmationRows(confirmation)
  if (!facts && rows.length === 0) return null
  return (
    <dl className={className} data-app-inline-preview>
      {rows.map((row, index) => <div key={index}><dt>{row.label}</dt><dd>{row.value}</dd></div>)}
      {facts ? <div data-app-facts><dt>Note</dt><dd>{facts}</dd></div> : null}
    </dl>
  )
})

export const AppConfirmationDetail = memo(function AppConfirmationDetail({ confirmation, asker, title, onInspectFullInput }: { readonly confirmation: AppConfirmation; readonly asker: string; readonly title: string; readonly onInspectFullInput?: () => Promise<string> }) {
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
      <div><dt>Agent</dt><dd>{asker}</dd></div>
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

  return <>
    <p className="ap-ask-text"><strong>{title}</strong></p>
    <AppConfirmationSummary confirmation={confirmation} className="pay-rows ap-ask-copy" />
    <details className="app-confirm-technical" data-app-technical-details>
      <summary>Technical details</summary>
      {frameRows}
      {rawInput}
    </details>
  </>
})
