// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { memo, useState } from "react"
import type { VaultEntriesModel, VaultEntry } from "@chariox/terminal-domain"
import { reportUiError } from "../ui-error.js"
import { VaultNewSecret } from "./vault-new-secret.js"
import type { VaultEntryAction } from "./vault-secret-table.js"

/** An entry the machine cannot read: its name, and the two things its owner can do with it. */
export const VaultUnreadableDetail = memo(function VaultUnreadableDetail({ entry, model, initialAction, busy, connected = true, remove, close }: { readonly entry: VaultEntry; readonly model: VaultEntriesModel; /** What its row was opened for; the window carries that out once and then only keeps the row open. */ readonly initialAction: VaultEntryAction; readonly busy: boolean; readonly connected?: boolean; readonly remove: () => void; readonly close: () => void }) {
  const [replacing, setReplacing] = useState(initialAction === "replace")
  return <div className="vault-entry-detail" data-vault-detail>
    <h2>{entry.name}</h2>
    <p>{entry.unreadable}</p>
    {replacing
      ? <VaultNewSecret name={entry.name} busy={busy} connected={connected} cancel={close} save={async secret => {
          const outcome = await model.replaceUnreadable(entry.id, secret)
          if (outcome.ok) { close(); void model.refresh().catch(error => reportUiError("vault.entries", error)) }
          return outcome
        }} />
      : <div className="vault-entry-actions"><button type="button" className="button-inverted" data-vault-replace disabled={busy || !connected} onClick={() => setReplacing(true)}>Replace</button><button type="button" className="button-danger" data-vault-delete disabled={busy || !connected} onClick={remove}>Delete</button></div>}
  </div>
})
