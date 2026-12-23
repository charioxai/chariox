// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The Vault form every unlock and creation uses, including the agent card popup: the passphrase, how long the Vault stays open, and Unlock.
// A machine with no Vault gets the same form with a second passphrase field and no duration. The passphrase is read once on submit and the field is cleared at once.
import { memo, useEffect, useRef, useState, type FormEvent, type ReactNode } from "react"

import { vaultUnlockDurationKey, vaultUnlockDurationLabel, type VaultUnlockDuration, type VaultUnlockOptions } from "@chariox/terminal-domain"

type Step =
  | { readonly options: VaultUnlockOptions; readonly onUnlock: (passphrase: string, duration: VaultUnlockDuration) => void; readonly create?: undefined }
  | { readonly create: { readonly confirm: string; readonly mismatch: string; readonly onCreate: (passphrase: string) => void }; readonly options?: undefined; readonly onUnlock?: undefined }

export const VaultUnlockForm = memo(function VaultUnlockForm({ label, action, busy, notice, focus = true, children, ...step }: Step & {
  readonly label: string
  readonly action: string
  readonly busy: boolean
  /** The line under the form; it has its place from the start, so a refusal never moves what is around it. */
  readonly notice: string | null
  readonly focus?: boolean
  /** Buttons that sit beside the action, such as Cancel. */
  readonly children?: ReactNode
}) {
  const field = useRef<HTMLInputElement>(null), again = useRef<HTMLInputElement>(null)
  const [chosen, setChosen] = useState(() => step.options ? vaultUnlockDurationKey(step.options.default) : "")
  const [mismatch, setMismatch] = useState(false)
  useEffect(() => { if (focus && !busy) field.current?.focus() }, [busy, focus])
  const submit = (event: FormEvent) => {
    event.preventDefault()
    const input = field.current
    if (!input || busy || !input.value) return
    const passphrase = input.value
    if (step.create) {
      if (again.current?.value !== passphrase) { setMismatch(true); again.current?.focus(); return }
      input.value = ""; again.current.value = ""
      step.create.onCreate(passphrase)
      return
    }
    input.value = ""
    step.onUnlock(passphrase, step.options.durations.find(duration => vaultUnlockDurationKey(duration) === chosen) ?? step.options.default)
  }
  return (
    <form className="vault-unlock-form" data-vault-unlock={step.create ? "create" : ""} data-has-alert={notice || mismatch ? "true" : undefined} onSubmit={submit}>
      <label className="work-editor-field"><span>{label}</span>
        <input ref={field} className="ui-input" type="password" autoComplete="off" maxLength={512} data-autofocus={focus ? true : undefined} disabled={busy} onChange={() => setMismatch(false)} /></label>
      {step.create ? <label className="work-editor-field"><span>{step.create.confirm}</span>
        <input ref={again} className="ui-input" type="password" autoComplete="off" maxLength={512} data-vault-confirm disabled={busy} onChange={() => setMismatch(false)} /></label> : <label className="work-editor-field"><span>Keep it unlocked</span>
        <select className="ui-select" value={chosen} disabled={busy} data-vault-unlock-duration onChange={event => setChosen(event.currentTarget.value)}>
          {step.options.durations.map(duration => <option key={vaultUnlockDurationKey(duration)} value={vaultUnlockDurationKey(duration)}>{vaultUnlockDurationLabel(duration)}</option>)}
        </select></label>}
      <p className="workflow-settings-notice error" role={notice || mismatch ? "alert" : undefined}>{mismatch && step.create ? step.create.mismatch : notice ?? "\u00a0"}</p>
      <footer className="dialog-actions">
        {children}
        <button type="submit" className="button-inverted" disabled={busy}>{action}</button>
      </footer>
    </form>
  )
})
