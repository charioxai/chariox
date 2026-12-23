// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Row 1375: an App installs with no account setup. When it is opened and calls a service with a credential it has no account for,
// this card says so in plain words and connects one (a Vault entry picked by name, or a pasted token saved as a new entry).
import { AppButton } from "../../design-system/AppButton.js"
import { TextField } from "../../design-system/TextField.js"
import { SelectField } from "../../design-system/SelectField.js"
import { memo, useEffect, useState } from "react"
import type { KernelId, Navigator } from "@chariox/terminal-domain"
import { connectAllowText, type AppConnectNeed } from "@chariox/terminal-domain/passkeys/app-connect"
import { useAppConnectForm, useAppConnectNeed } from "../data/use-app-connect.js"

interface Props { readonly navigator: Navigator; readonly kernelId: KernelId; readonly installationId: string; readonly name: string; readonly onConnected?: () => void }

export const AppConnectCard = memo(function AppConnectCard({ navigator, kernelId, installationId, name, onConnected }: Props) {
  const { need, connected } = useAppConnectNeed(navigator, kernelId, installationId)
  const [open, setOpen] = useState(false)
  const [hidden, setHidden] = useState(false)
  useEffect(() => { setOpen(false); setHidden(false) }, [kernelId, installationId])
  if (!need || hidden) return null
  const later = <AppButton data-action="connect-app-account-later" onClick={() => setHidden(true)}><span>Not now</span></AppButton>
  return (
    <div className="app-view-recovery app-connect" role="status" data-app-connect={need.credential}>
      <span className="app-view-recovery-text">{`${name} is not connected to ${need.host} yet.`}</span>
      {open
        ? <AppConnectForm key={`${kernelId}:${installationId}:${need.credential}`} {...{ navigator, kernelId, installationId, name }} need={need} onConnected={() => { setOpen(false); connected(); onConnected?.() }} onLater={() => setHidden(true)} />
        : <div className="app-view-recovery-actions"><AppButton className="variant-primary" data-action="open-app-connect" onClick={() => setOpen(true)}><span>Connect</span></AppButton>{later}</div>}
    </div>
  )
})

const AppConnectForm = memo(function AppConnectForm({ navigator, kernelId, installationId, name, need, onConnected, onLater }: Props & { readonly need: AppConnectNeed; readonly onConnected: () => void; readonly onLater: () => void }) {
  const [entryId, setEntryId] = useState("")
  const [token, setToken] = useState("")
  const [pending, setPending] = useState(false)
  const [error, setError] = useState<string | null>(null)
  const { offers, connect } = useAppConnectForm(navigator, kernelId, installationId, name, need)
  const submit = async () => {
    setPending(true); setError(null)
    const failure = await connect(entryId, token)
    setPending(false)
    if (!failure) { setToken(""); onConnected() } else setError(failure)
  }
  return (
    <form className="app-connect-form" onSubmit={event => { event.preventDefault(); void submit() }}>
      <p className="passkey-popup-meta">{`${name} works with ${need.host} using a personal access token that stays in your Vault. ${name} never sees it. ${connectAllowText(need)}`}</p>
      {offers.length > 0 ? (
        <label className="work-editor-field"><span>Use a token from your Vault</span>
          <SelectField value={entryId} disabled={pending} data-app-connect-entry onChange={event => setEntryId(event.currentTarget.value)}>
            <option value="">Paste a new one</option>{offers.map(entry => <option key={entry.id} value={entry.id}>{entry.name}</option>)}
          </SelectField>
        </label>
      ) : null}
      {entryId ? null : (
        <label className="work-editor-field"><span>Personal access token</span>
          <TextField type="password" autoComplete="off" disabled={pending} value={token} data-app-connect-token onChange={event => setToken(event.currentTarget.value)} />
          <small className="passkey-popup-meta">{`Create one in your ${need.host.replace(/^api\./, "")} account settings.`}</small>
        </label>
      )}
      {error ? <p role="alert">{error}</p> : null}
      <div className="app-view-recovery-actions">
        <AppButton className="variant-primary" type="submit" data-action="connect-app-account" disabled={pending || (!entryId && !token.trim())}><span>Connect</span></AppButton>
        <AppButton data-action="connect-app-account-later" disabled={pending} onClick={onLater}><span>Not now</span></AppButton>
      </div>
    </form>
  )
})
