// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The pieces of the Environment window's sections: a row of the grid, the in-place rows that add a Secret or a file, and a text field that saves when it loses the focus.
import { ToolbarButton } from "../design-system/ToolbarButton.js"
import { TextField } from "../design-system/TextField.js"
import { SelectField } from "../design-system/SelectField.js"
import { ActionButton } from "../design-system/ActionButton.js"
import { memo, useEffect, useRef, useState, type ReactNode } from "react"

import type { EnvironmentProposal, VaultEntry } from "@chariox/terminal-domain"
import { isEnvironmentFilePath, isEnvironmentSecretName } from "@chariox/terminal-domain/environment"

import { ActionControl } from "./action-control.js"
import { Icon } from "./icon.js"

export const EnvironmentSection = memo(function EnvironmentSection({ label, action, children }: { readonly label: string; readonly action?: ReactNode; readonly children: ReactNode }) {
  return <section className="env-section" aria-label={label}>
    <div className="env-section-head"><span className="env-section-label">{label}</span>{action}</div>
    {children}
  </section>
})

export const RemoveButton = memo(function RemoveButton({ name, remove, disabled }: { readonly name: string; readonly remove: () => void; readonly disabled?: boolean }) {
  return <span className="env-cell-remove"><ActionControl action="environment.entry"><ToolbarButton className="window-action" label={`Remove ${name}`} data-tooltip="Remove" data-tooltip-placement="bottom" disabled={disabled} onClick={remove}><Icon name="close" /></ToolbarButton></ActionControl></span>
})

/** Only a problem takes the warning colour. `importHere` puts the icon that brings the entry from another machine right after the status. */
export const EnvironmentRow = memo(function EnvironmentRow({ name, size, status, missing = false, importHere, remove, disabled }: {
  readonly name: string; readonly size?: string; readonly status: string; readonly missing?: boolean; readonly importHere?: () => void; readonly remove?: () => void; readonly disabled?: boolean
}) {
  return <div className="env-row" role="listitem">
    <span className="env-cell-name">{name}{size ? <span className="env-size">{size}</span> : null}</span>
    <span className={`env-cell-status${missing ? " env-missing" : ""}`}>{status}
      {importHere ? <ActionControl action="environment.entry"><ToolbarButton className="window-action env-import" label={`Import ${name} here`} data-tooltip="Import here" data-tooltip-placement="bottom" onClick={importHere}><Icon name="logout" /></ToolbarButton></ActionControl> : null}
    </span>
    {remove ? <RemoveButton name={name} remove={remove} disabled={disabled} /> : null}
  </div>
})

/** A change an agent proposed: the line or name, where it shows, an icon that accepts it and one that dismisses it. */
export const ProposalRow = memo(function ProposalRow({ proposal, accept, dismiss, disabled }: { readonly proposal: EnvironmentProposal; readonly accept: () => void; readonly dismiss: () => void; readonly disabled?: boolean }) {
  const sign = proposal.change === "add" ? "+" : "−", line = proposal.field === "setup" || proposal.field === "variables"
  return <div className="env-row env-proposal" role="listitem" title={proposal.evidence.excerpt}>
    <span className={`env-cell-name${line ? " env-proposal-line" : ""}`}>{sign} {proposal.text}</span>
    <span className="env-cell-status">Proposed · {proposal.evidence.path}
      <ActionControl action="environment.proposal"><ToolbarButton className="window-action env-import" label={`Accept ${proposal.text}`} data-tooltip="Accept" data-tooltip-placement="bottom" disabled={disabled} onClick={accept}><Icon name="check" /></ToolbarButton></ActionControl>
    </span>
    <span className="env-cell-remove"><ActionControl action="environment.proposal"><ToolbarButton className="window-action" label={`Dismiss ${proposal.text}`} data-tooltip="Dismiss" data-tooltip-placement="bottom" disabled={disabled} onClick={dismiss}><Icon name="close" /></ToolbarButton></ActionControl></span>
  </div>
})

/** A Project that has no Environment on any machine: one line and one action. */
export const EnvironmentEmpty = memo(function EnvironmentEmpty({ project, drafting, note, draft, stop, disabled }: {
  readonly project: string; readonly drafting: boolean; readonly note: string | null; readonly draft: () => void; readonly stop: () => void; readonly disabled?: boolean
}) {
  return <div className="env-empty" aria-label="No Environment">
    <span className="env-empty-line">{drafting ? "Drafting with agent" : `No Environment for ${project} yet.`}</span>
    <ActionControl action="environment.operation"><ActionButton kind="secondary" disabled={disabled} onClick={drafting ? stop : draft}>{drafting ? "Stop" : "Draft with agent"}</ActionButton></ActionControl>
    {note && !drafting ? <span className="env-empty-note">{note}</span> : null}
  </div>
})

const cancelOnEscape = (cancel: () => void) => (event: React.KeyboardEvent) => {
  if (event.key !== "Escape") return
  event.preventDefault(); event.stopPropagation()
  cancel()
}

const NO_ENTRIES: readonly VaultEntry[] = []

/** A row that takes a Secret's name and, if wanted, its value; the value is read once from its masked field and never held in state. */
export const AddSecretRow = memo(function AddSecretRow({ add, addFromVault, entriesFor, cancel, disabled }: {
  readonly add: (name: string, value: string) => Promise<boolean>
  readonly addFromVault: (name: string, vaultEntryId: string) => Promise<boolean>
  /** Entries of this kernel's Vault made for the environment variable of that name. */
  readonly entriesFor: (name: string) => Promise<readonly VaultEntry[]>
  readonly cancel: () => void
  readonly disabled?: boolean
}) {
  const [name, setName] = useState(""), [busy, setBusy] = useState(false)
  // The lookup's answer is kept with the name it was made for: choices of another name are never offered.
  const [found, setFound] = useState<{ readonly name: string; readonly entries: readonly VaultEntry[] }>({ name: "", entries: [] })
  const [pickedId, setEntryId] = useState("")
  const value = useRef<HTMLInputElement>(null)
  const trimmed = name.trim()
  const valid = isEnvironmentSecretName(trimmed)
  const entries = valid && found.name === trimmed ? found.entries : NO_ENTRIES
  // A pick only counts while it is one of this name's entries.
  const entryId = entries.some(entry => entry.id === pickedId) ? pickedId : ""
  useEffect(() => {
    setEntryId("")
    if (!valid) { setFound({ name: "", entries: [] }); return }
    let current = true
    void entriesFor(trimmed).then(list => { if (current) setFound({ name: trimmed, entries: list }) })
    return () => { current = false }
  }, [valid, trimmed, entriesFor])
  const submit = async () => {
    if (!valid || busy || disabled) return
    setBusy(true)
    const added = entryId ? await addFromVault(trimmed, entryId) : await add(trimmed, value.current?.value ?? "")
    setBusy(false)
    if (added) cancel()
  }
  return <form className="env-row env-add-row" aria-label="Add secret" onSubmit={event => { event.preventDefault(); void submit() }} onKeyDown={cancelOnEscape(cancel)}>
    <span className="env-cell-name"><TextField compact aria-label="Secret name" placeholder="Name" autoFocus spellCheck={false} autoComplete="off" value={name} readOnly={busy} onChange={event => setName(event.target.value)} /></span>
    <span className="env-cell-status">
      {entries.length > 0 ? <SelectField compact aria-label="Vault entry" value={entryId} disabled={busy} onChange={event => setEntryId(event.target.value)}><option value="">Type a value</option>{entries.map(entry => <option key={entry.id} value={entry.id}>{entry.name}</option>)}</SelectField> : null}
      {entryId ? null : <TextField compact ref={value} type="password" aria-label="Secret value" placeholder="Value" autoComplete="new-password" data-1p-ignore readOnly={busy} />}
      <ActionControl action="environment.entry"><ActionButton kind="secondary" compact type="submit" disabled={!valid || busy || disabled}>Add</ActionButton></ActionControl>
    </span>
    <span className="env-cell-remove"><ActionControl action="environment.entry"><ToolbarButton className="window-action" label="Cancel" data-tooltip="Cancel" data-tooltip-placement="bottom" onClick={cancel}><Icon name="close" /></ToolbarButton></ActionControl></span>
  </form>
})

export const AddFileRow = memo(function AddFileRow({ add, cancel, disabled }: { readonly add: (path: string) => Promise<boolean>; readonly cancel: () => void; readonly disabled?: boolean }) {
  const [path, setPath] = useState(""), [busy, setBusy] = useState(false)
  const valid = isEnvironmentFilePath(path.trim())
  const submit = async () => {
    if (!valid || busy || disabled) return
    setBusy(true)
    const added = await add(path.trim())
    setBusy(false)
    if (added) cancel()
  }
  return <form className="env-row env-add-row" aria-label="Add file" onSubmit={event => { event.preventDefault(); void submit() }} onKeyDown={cancelOnEscape(cancel)}>
    <span className="env-cell-name"><TextField compact aria-label="File path" placeholder="Path" autoFocus spellCheck={false} autoComplete="off" value={path} readOnly={busy} onChange={event => setPath(event.target.value)} /></span>
    <span className="env-cell-status"><ActionControl action="environment.entry"><ActionButton kind="secondary" compact type="submit" disabled={!valid || busy || disabled}>Add</ActionButton></ActionControl></span>
    <span className="env-cell-remove"><ActionControl action="environment.entry"><ToolbarButton className="window-action" label="Cancel" data-tooltip="Cancel" data-tooltip-placement="bottom" onClick={cancel}><Icon name="close" /></ToolbarButton></ActionControl></span>
  </form>
})

/** Each edit has an identity shared across documents, so an opener Save cannot acknowledge text returned by a pop-out. */
export type EditedText = { readonly text: string; readonly edit: string }

/**
 * A field that saves when it loses the focus. What was typed stays in the field until a save of exactly that edit lands, so a
 * save that does not land (a conflict, a kernel that does not answer) never takes the person's text away, and the answer of an
 * earlier save never clears an edit made after it, even one that restored the saved value or the text of that earlier save. The
 * text is held by the caller, so it also survives the page that shows it being replaced.
 */
export function useSavedText(saved: string, save: (text: string) => Promise<{ readonly ok: boolean }>, typed: EditedText | null, setTyped: (update: (current: EditedText | null) => EditedText | null) => void) {
  return {
    value: typed?.text ?? saved,
    onChange: (event: React.ChangeEvent<HTMLTextAreaElement>) => { const edited = { text: event.target.value, edit: crypto.randomUUID() }; setTyped(() => edited) },
    onBlur: () => {
      if (typed === null) return
      void save(typed.text).then(outcome => { if (outcome.ok) setTyped(current => current?.edit === typed.edit ? null : current) })
    },
  }
}
