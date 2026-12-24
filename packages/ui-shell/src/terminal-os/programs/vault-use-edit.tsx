// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { ActionButton } from "../../design-system/ActionButton.js"
import { memo, useState } from "react"
import { suggestsApiKey, vaultUseErrors, type VaultChange, type VaultEntry } from "@chariox/terminal-domain/vault"
import { VaultKindUseFields, editableVaultKinds } from "./vault-kind-use-fields.js"

/** Changes an entry's Kind and Use in place: same entry, same saved value, effective at once. */
export const VaultUseEdit = memo(function VaultUseEdit({ entry, busy, connected = true, save, cancel }: { readonly entry: VaultEntry; readonly busy: boolean; readonly connected?: boolean; readonly save: (kind: string, use: { readonly usage: string; readonly variable: string }) => Promise<VaultChange>; readonly cancel: () => void }) {
  const [kind, setKind] = useState(entry.kind === "Generated password" ? "Password" : entry.kind)
  const [use, setUse] = useState(entry.editableUse ?? { usage: "", variable: "" }), [refused, setRefused] = useState(false), [notice, setNotice] = useState<string | null>(null)
  const errors = vaultUseErrors(kind, use.usage, use.variable)
  const submit = async () => {
    setRefused(true)
    if (busy || !connected || errors.length) return
    const outcome = await save(kind, use)
    if (!outcome.ok) setNotice(outcome.message)
  }
  return <form className="vault-new-form vault-use-edit" data-vault-use-form aria-label={`Change Kind and Use of ${entry.name}`} onSubmit={event => { event.preventDefault(); void submit() }} onKeyDown={event => { if (event.key === "Escape") { event.preventDefault(); event.stopPropagation(); cancel() } }}>
    <VaultKindUseFields kinds={editableVaultKinds} kind={kind} onKind={next => { setKind(next); setNotice(null) }} use={use} onUse={setUse} errors={refused ? errors : []} disabled={busy} autoFocus />
    {suggestsApiKey(kind, use.usage, false) ? <p className="vault-kind-hint" data-vault-kind-hint>An <code>api.</code> site usually takes an API key. As a Password it is only filled in the browser. <ActionButton kind="inverted" data-vault-hint-apply disabled={busy} onClick={() => setKind("API key")}>Use API key</ActionButton></p> : null}
    <div className="vault-new-actions"><ActionButton kind="inverted" type="submit" data-vault-use-save disabled={busy || !connected}>Save</ActionButton><ActionButton kind="secondary" disabled={busy} onClick={cancel}>Cancel</ActionButton></div>
    {notice ? <p className="vault-action-notice" role="alert">{notice}</p> : null}
  </form>
})
