// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { ActionButton } from "../../design-system/ActionButton.js"
import { TextField } from "../../design-system/TextField.js"
import { ToolbarButton } from "../../design-system/ToolbarButton.js"
import { memo, useContext, useEffect, useId, useRef, useState, type FormEvent } from "react"
import { dateAndClockTime, type OutlineKernel, type VaultEntriesModel, type VaultEntry, type VaultActivity } from "@chariox/terminal-domain"
import { DataTable, type DataTableColumn } from "../data-table.js"
import { DetailOpen, type VaultEntryAction } from "./vault-secret-table.js"
import { reportUiError } from "../ui-error.js"
import { useVaultReveal } from "./vault-reveal.js"
import { Overlay } from "../overlay.js"
import { Icon } from "../icon.js"
import { SecretKeyInput } from "../secret-key-input.js"
import { VaultUseEdit } from "./vault-use-edit.js"
import { vaultUseDisplay } from "./vault-use-display.js"

const activityColumns: readonly DataTableColumn<VaultActivity>[] = [
  { key: "at", label: "Time", width: "38%", numeric: true, sort: { value: event => event.at, defaultDirection: "descending" } },
  { key: "event", label: "Event", width: "62%", sort: { value: event => event.event } },
]

export const VaultEntryDetail = memo(function VaultEntryDetail({ entry, model, kernel, busy, connected = true, onLocked, initialAction = "details" }: { readonly onLocked: () => void; readonly entry: VaultEntry; readonly model: VaultEntriesModel; readonly kernel: OutlineKernel; readonly busy: boolean; readonly connected?: boolean; readonly initialAction?: VaultEntryAction }) {
  const [editing, setEditing] = useState(initialAction === "replace"), [deleting, setDeleting] = useState(initialAction === "delete")
  const [changingUse, setChangingUse] = useState(false)
  const [notice, setNotice] = useState<string | null>(null)
  const [showingActivity, setShowingActivity] = useState(initialAction === "activity")
  const [events, setEvents] = useState<readonly VaultActivity[]>([])
  const refreshActivity = () => { if (showingActivity) void model.activity(entry.id).then(setEvents).catch(error => reportUiError("vault.activity", error)) }
  // The activity is read while its popup is open, and again when the entry changes.
  useEffect(() => {
    if (!showingActivity) return
    let stopped = false, timer: ReturnType<typeof setTimeout> | undefined
    const read = () => { void model.activity(entry.id).then(events => { if (!stopped) setEvents(events) }).catch(error => reportUiError("vault.activity", error)).finally(() => { if (!stopped) timer = setTimeout(read, 5000) }) }
    read()
    return () => { stopped = true; clearTimeout(timer) }
  }, [model, entry.id, entry.updatedAt, showingActivity])
  const reveal = useVaultReveal(model, entry.id, connected && !busy && !editing, refreshActivity, onLocked)
  // The row shrinks for a moment after another entry opens; the value is gone from that moment.
  const open = useContext(DetailOpen)
  useEffect(() => { if (!open) reveal.release() }, [open])
  const fieldId = useId()
  const usernameFieldId = useId()
  const field = useRef<HTMLInputElement>(null)
  const context = kernel.projects?.flatMap(project => project.rooms.map(room => ({ project, ...room }))).find(room => room.room.id === entry.roomId)
  const creator = context?.agents.find(agent => agent.id === entry.creator)?.name ?? entry.creator
  const cancelReplace = () => {
    if (field.current) field.current.value = ""
    setEditing(false)
    setNotice(null)
  }
  const replace = async (event: FormEvent) => {
    event.preventDefault()
    const input = field.current
    if (!input?.value || busy || !connected) return
    const value = input.value
    setNotice(null)
    const outcome = await model.replace(entry.id, value)
    if (outcome.ok) { if (field.current === input && input.value === value) { input.value = ""; setEditing(false) }; refreshActivity(); void model.refresh().catch(error => reportUiError("vault.entries", error)) }
    else { setNotice(outcome.message); field.current?.focus() }
  }
  const changeUse = async (kind: string, use: { readonly usage: string; readonly variable: string }) => {
    setNotice(null)
    const outcome = await model.update(entry.id, { kind, ...use })
    if (outcome.ok) { setChangingUse(false); refreshActivity(); void model.refresh().catch(error => reportUiError("vault.entries", error)) }
    return outcome
  }
  const remove = async () => {
    setNotice(null)
    const outcome = await model.delete(entry.id)
    setDeleting(false)
    if (!outcome.ok) setNotice(outcome.message)
  }
  const use = vaultUseDisplay(entry)
  return <div className="vault-entry-detail" data-vault-detail>
    <h2>{entry.name}</h2>
    <dl><div><dt>Kind</dt><dd>{entry.kind === "Generated password" ? "Password" : entry.kind}{entry.editableUse && !changingUse ? <> <ActionButton kind="inverted" className="vault-change-use" data-vault-change-use disabled={busy || !connected} onClick={() => { reveal.release(); setChangingUse(true); setEditing(false); setNotice(null) }}>Change</ActionButton></> : null}</dd></div><div><dt>Use</dt><dd><span className="vault-use-value" data-vault-use-value title={use.title}>{use.text}</span></dd></div>{entry.paymentCard ? <><div><dt>Card</dt><dd>{[`${entry.paymentCard.brand ? `${entry.paymentCard.brand} ` : ""}ending ${entry.paymentCard.last4}`, `${String(entry.paymentCard.expiryMonth).padStart(2, "0")}/${String(entry.paymentCard.expiryYear % 100).padStart(2, "0")}`, ...(entry.paymentCard.name ? [entry.paymentCard.name] : [])].join(" · ")}</dd></div></> : null}{!entry.ownerCreated ? <div><dt>Used by agents as</dt><dd>{entry.uses.join(", ") || "—"}</dd></div> : null}<div><dt>Created by</dt><dd>{[creator ?? "Owner", entry.provider].filter(Boolean).join(" · ")}</dd></div>{entry.roomId ? <div><dt>Project / Room</dt><dd>{context ? `${context.project.name} / ${context.room.title}` : entry.roomId}</dd></div> : null}{entry.createdAt !== null ? <div><dt>Created</dt><dd>{dateAndClockTime(entry.createdAt)}</dd></div> : null}{entry.updatedAt !== null && entry.updatedAt !== entry.createdAt ? <div><dt>Updated</dt><dd>{dateAndClockTime(entry.updatedAt)}</dd></div> : null}</dl>
    {changingUse ? <VaultUseEdit entry={entry} busy={busy} connected={connected} save={changeUse} cancel={() => setChangingUse(false)} /> : null}
    {(entry.vaultKey || entry.ownerCreated) && !entry.paymentCard && !entry.wifiSsid ? <>
      {reveal.visible && reveal.hasUsername && !editing ? <div className="vault-secret-line" data-vault-username-row>
        <label htmlFor={usernameFieldId}>Username</label>
        <div className="vault-value-field"><TextField ref={reveal.usernameField} id={usernameFieldId} data-vault-saved-username type="text" aria-label="Saved username" readOnly autoComplete="off" /></div>
        <ActionButton kind="inverted" data-vault-copy-username aria-label="Copy saved username" disabled={busy || !connected} onClick={reveal.copyUsername}>{reveal.copiedUsername ? "Copied" : "Copy"}</ActionButton>
      </div> : null}
      <form className="vault-secret-line" data-vault-replace-form data-vault-editing={editing ? "true" : undefined} onSubmit={event => void replace(event)}>
      <label htmlFor={fieldId}>{reveal.visible && reveal.hasUsername && !editing ? "Password" : "Saved value"}</label>
      <div className="vault-value-field">{editing ? <SecretKeyInput inputRef={field} id={fieldId} ariaLabel="Replacement value" autoComplete="new-password" required autoFocus disabled={busy || !connected} stripLineBreaks={entry.kind === "API key"} dataAttributes={{ "data-vault-replacement": "" }} onKeyDown={event => { if (event.key === "Escape") { event.preventDefault(); event.stopPropagation(); cancelReplace() } }} /> : <input ref={reveal.field} id={fieldId} className="ui-input" data-vault-saved-value type={reveal.visible ? "text" : "password"} aria-label="Saved value" readOnly autoComplete="off" placeholder="••••••••••••••••" />}</div>
      <ToolbarButton className="window-action vault-reveal" data-vault-reveal label={reveal.visible ? "Hide saved value" : "Show saved value"} aria-pressed={reveal.visible} data-tooltip={reveal.visible ? "Hide" : "Show"} disabled={busy || !connected || editing} onClick={reveal.toggle}><Icon name={reveal.visible ? "eye" : "eye-closed"} /></ToolbarButton>
      <ActionButton kind="inverted" data-vault-copy aria-label="Copy saved value" disabled={busy || !connected || editing} onClick={reveal.copy}>{reveal.copied ? "Copied" : "Copy"}</ActionButton>
      <ActionButton kind="inverted" data-vault-activity disabled={busy || !connected || editing} onClick={() => setShowingActivity(true)}>Activity</ActionButton>
      {editing ? <><ActionButton kind="inverted" type="submit" disabled={busy || !connected}>Save</ActionButton><ActionButton kind="secondary" data-vault-replace-cancel disabled={busy} onClick={cancelReplace}>Cancel</ActionButton></> : <ActionButton kind="inverted" data-vault-replace disabled={busy || !connected} onClick={() => { reveal.release(); setEditing(true); setNotice(null) }}>Replace</ActionButton>}
    <ActionButton kind="danger" data-vault-delete disabled={busy || !connected} onClick={() => { reveal.release(); setDeleting(true); setNotice(null) }}>Delete</ActionButton>
    </form></> : <div className="vault-entry-actions"><ActionButton kind="inverted" data-vault-activity disabled={busy || !connected} onClick={() => setShowingActivity(true)}>Activity</ActionButton><ActionButton kind="danger" data-vault-delete disabled={busy || !connected} onClick={() => setDeleting(true)}>Delete</ActionButton></div>}
    {notice || reveal.notice ? <p className="vault-action-notice" role="alert">{notice ?? reveal.notice}</p> : null}
    {reveal.retry ? <div className="vault-entry-actions"><ActionButton kind="inverted" data-vault-reveal-retry disabled={busy || !connected || editing} onClick={reveal.retry.again}>Try again</ActionButton></div> : null}
    {showingActivity ? <Overlay label={`${entry.name} Activity`} className="app-popup work-editor-popup vault-activity-popup" layer="app-popup-layer" onClose={() => setShowingActivity(false)}><div className="app-popup-body" data-vault-value-activity><DataTable columns={activityColumns} rows={events} inventory={false} compact renderRow={(event, index) => <tr key={`${event.at}:${index}`}><td data-numeric="true">{dateAndClockTime(event.at)}</td><td>{event.event}</td></tr>} /></div></Overlay> : null}
    {deleting ? <div className="vault-delete-confirm" data-vault-delete-form role="group" aria-label={`Delete ${entry.name}`} onKeyDown={event => { if (event.key === "Escape" && !busy) { event.preventDefault(); event.stopPropagation(); setDeleting(false) } }}>
      <p>Delete {entry.name} from the Vault?</p>
      <dl><div><dt>Saved value</dt><dd>{entry.vaultKey || entry.ownerCreated ? "Removed with its entry" : "Source stays on the machine"}</dd></div><div><dt>Service access</dt><dd>Stays active</dd></div></dl>
      <footer className="dialog-actions"><ActionButton kind="secondary" data-autofocus autoFocus disabled={busy} onClick={() => setDeleting(false)}>Cancel</ActionButton><ActionButton kind="danger" data-solid="true" data-vault-delete-confirm disabled={busy || !connected} onClick={() => void remove()}>{busy ? "Deleting…" : "Delete"}</ActionButton></footer>
    </div> : null}
  </div>
})
