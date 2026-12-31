// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { memo, useState } from "react"
import type { VaultEntriesModel, VaultEntry } from "@chariox/terminal-domain"
import { reportUiError } from "../ui-error.js"
import { VaultNewSecret } from "./vault-new-secret.js"
import type { VaultEntryAction } from "./vault-secret-table.js"

/** An entry the machine cannot read: its name, and the two things its owner can do with it. */
export const VaultUnreadableDetail = memo(function VaultUnreadableDetail({ entry, model, initialAction, busy, connected = true, close }: { readonly entry: VaultEntry; readonly model: VaultEntriesModel; /** What its row was opened for; the window carries that out once and then only keeps the row open. */ readonly initialAction: VaultEntryAction; readonly busy: boolean; readonly connected?: boolean; readonly close: () => void }) {
  const [notice, setNotice] = useState<string | null>(null)
  const [action, setAction] = useState(initialAction)
  const remove = async () => {
    setNotice(null)
    const outcome = await model.delete(entry.id)
    if (outcome.ok) close()
    else setNotice(outcome.message)
  }
  return <div className="vault-entry-detail" data-vault-detail>
    <h2>{entry.name}</h2>
    <p>{entry.unreadable}</p>
    {action === "replace"
      ? <VaultNewSecret name={entry.name} busy={busy} connected={connected} cancel={close} save={async secret => {
          const outcome = await model.replaceUnreadable(entry.id, secret)
          if (outcome.ok) { close(); void model.refresh().catch(error => reportUiError("vault.entries", error)) }
          return outcome
        }} />
      : action !== "delete" ? <div className="vault-entry-actions"><button type="button" className="button-inverted" data-vault-replace disabled={busy || !connected} onClick={() => setAction("replace")}>Replace</button><button type="button" className="button-danger" data-vault-delete disabled={busy || !connected} onClick={() => setAction("delete")}>Delete</button></div>
      : <div className="vault-delete-confirm" data-vault-delete-form role="group" aria-label={`Delete ${entry.name}`} onKeyDown={event => { if (event.key === "Escape" && !busy) { event.preventDefault(); event.stopPropagation(); close() } }}>
          <p>Delete {entry.name} from the Vault?</p>
          <dl><div><dt>Entry</dt><dd>Its file is set aside in the Vault's folder</dd></div><div><dt>Saved value</dt><dd>Stays in the Vault</dd></div><div><dt>Service access</dt><dd>Stays active</dd></div></dl>
          <footer className="dialog-actions"><button type="button" className="button-secondary" data-autofocus autoFocus disabled={busy} onClick={close}>Cancel</button><button type="button" className="button-danger" data-solid="true" data-vault-delete-confirm disabled={busy || !connected} onClick={() => void remove()}>{busy ? "Deleting…" : "Delete"}</button></footer>
        </div>}
    {notice ? <p className="vault-action-notice" role="alert">{notice}</p> : null}
  </div>
})
