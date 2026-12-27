// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { memo, useId, useRef, useState } from "react"
import { looksLikeApiKey, paymentCardValue, suggestsApiKey, vaultUseErrors, type NewVaultSecret, type VaultChange } from "@chariox/terminal-domain/vault"
import { VaultKindUseFields, vaultKinds } from "./vault-kind-use-fields.js"
import { remoteApiKeyHint, SecretKeyInput } from "../secret-key-input.js"

export const VaultNewSecret = memo(function VaultNewSecret({ busy, connected = true, machineName, save, cancel }: { readonly busy: boolean; readonly connected?: boolean; readonly machineName?: string; readonly save: (secret: NewVaultSecret) => Promise<VaultChange>; readonly cancel: () => void }) {
  const valueId = useId()
  const value = useRef<HTMLInputElement>(null)
  // Card fields are uncontrolled, so a typed number lives only in its masked input.
  const card = { number: useRef<HTMLInputElement>(null), expiry: useRef<HTMLInputElement>(null), securityCode: useRef<HTMLInputElement>(null), nameOnCard: useRef<HTMLInputElement>(null) }
  const [kind, setKind] = useState("Password"), [notice, setNotice] = useState<string | null>(null)
  // Only the token-shape verdict is state; the typed value stays in its masked input.
  const [use, setUse] = useState({ usage: "", variable: "" }), [tokenShaped, setTokenShaped] = useState(false), [refused, setRefused] = useState(false)
  const useErrors = vaultUseErrors(kind, use.usage, use.variable)
  const submit = async (form: HTMLFormElement, generate: boolean) => {
    if (busy || !connected || !form.reportValidity()) return
    const data = new FormData(form)
    setRefused(true)
    if (useErrors.length) return
    const fields = { name: String(data.get("name") ?? ""), kind, usage: use.usage, variable: use.variable }
    if (kind === "Payment card") {
      const typed = { number: card.number.current?.value ?? "", expiry: card.expiry.current?.value ?? "", securityCode: card.securityCode.current?.value ?? "", nameOnCard: card.nameOnCard.current?.value ?? "" }
      const made = paymentCardValue(typed, Date.now())
      if (!made.ok) { setNotice(made.message); return }
      setNotice(null)
      const outcome = await save({ ...fields, generate: false, value: made.value })
      if (outcome.ok) { for (const input of [card.number.current, card.securityCode.current]) if (input && input.value === (input === card.number.current ? typed.number : typed.securityCode)) input.value = "" }
      else setNotice(outcome.message)
      return
    }
    const secret = value.current?.value ?? ""
    if (!generate && !secret) { setNotice("Paste a value or generate a password."); value.current?.focus(); return }
    setNotice(null)
    const outcome = await save(generate ? { ...fields, generate: true } : { ...fields, generate: false, value: secret })
    if (outcome.ok) { if (value.current?.value === secret) value.current.value = "" }
    else setNotice(outcome.message)
  }
  return <form className="vault-new-form" data-vault-new-form aria-label="New secret" onSubmit={event => { event.preventDefault(); void submit(event.currentTarget, false) }} onKeyDown={event => { if (event.key === "Escape") { event.preventDefault(); event.stopPropagation(); cancel() } }}>
    <label>Name<input className="ui-input" name="name" aria-label="Name" required maxLength={200} autoFocus disabled={busy} /></label>
    <VaultKindUseFields kinds={vaultKinds} kind={kind} onKind={setKind} use={use} onUse={setUse} errors={refused ? useErrors : []} disabled={busy} />
    {suggestsApiKey(kind, use.usage, tokenShaped) ? <p className="vault-kind-hint" data-vault-kind-hint>This looks like an API key. Saved as a Password it is only filled in the browser. <button type="button" className="button-inverted" data-vault-hint-apply disabled={busy} onClick={() => setKind("API key")}>Save as API key</button></p> : null}
    {kind === "Payment card" ? <>
      <label>Name on card<input className="ui-input" ref={card.nameOnCard} aria-label="Name on card" autoComplete="cc-name" maxLength={100} disabled={busy} /></label>
      <label className="vault-new-value">Card number<input className="ui-input" ref={card.number} type="password" aria-label="Card number" autoComplete="off" inputMode="numeric" maxLength={32} disabled={busy} /></label>
      <label>Expiry<input className="ui-input" ref={card.expiry} aria-label="Expiry" placeholder="MM / YY" autoComplete="off" inputMode="numeric" maxLength={9} disabled={busy} /></label>
      <label>Security code<input className="ui-input" ref={card.securityCode} type="password" aria-label="Security code" autoComplete="off" inputMode="numeric" maxLength={4} disabled={busy} /></label>
      <p className="workflow-settings-notice card-note">Saved encrypted in this Vault: the number, expiry, security code and name. Agents can ask to pay with it but never see them. You are asked before every payment.</p>
    </> : <div className="vault-new-field vault-new-value"><label htmlFor={valueId}>Value</label><SecretKeyInput id={valueId} inputRef={value} ariaLabel="Value" autoComplete="new-password" maxLength={65536} disabled={busy} stripLineBreaks={kind === "API key"} remoteHint={kind === "API key" ? remoteApiKeyHint(machineName, "Vault") : undefined} onChange={event => setTokenShaped(looksLikeApiKey(event.currentTarget.value))} /></div>}
    <div className="vault-new-actions">{kind === "Payment card" ? null : <button type="button" className="button-secondary" data-vault-generate onClick={event => { if (event.currentTarget.form) void submit(event.currentTarget.form, true) }} disabled={busy || !connected || kind !== "Password"}>Generate</button>}<button type="submit" className="button-inverted" data-vault-create-save disabled={busy || !connected}>Save</button><button type="button" className="button-secondary" disabled={busy} onClick={cancel}>Cancel</button></div>
    {notice ? <p className="vault-action-notice" role="alert">{notice}</p> : null}
  </form>
})
