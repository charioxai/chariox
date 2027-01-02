// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The Vault form every unlock and creation uses, including the agent card popup: the passphrase, how long the Vault stays open, and Unlock.
// A machine with no Vault gets the same form with a second passphrase field and no duration. The passphrase is read once on submit and the field is cleared at once.
import { ActionButton } from "../design-system/ActionButton.js"
import { SelectField } from "../design-system/SelectField.js"
import { memo, useEffect, useRef, useState, type FormEvent, type ReactNode } from "react"

import { copyWording, vaultUnlockDurationKey, vaultUnlockDurationLabel, type VaultUnlockDuration, type VaultUnlockOptions } from "@chariox/terminal-domain"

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
  const [validation, setValidation] = useState<"empty" | "mismatch" | null>(null)
  // What the form said about the input ends with the next request and gives way to what that one answers.
  useEffect(() => { if (busy || notice !== null) setValidation(null) }, [busy, notice])
  useEffect(() => { if (focus && !busy) field.current?.focus() }, [busy, focus])
  const submit = (event: FormEvent) => {
    event.preventDefault()
    const input = field.current
    if (!input || busy) return
    const passphrase = input.value
    if (!passphrase) { setValidation("empty"); input.focus(); return }
    if (step.create) {
      if (again.current?.value !== passphrase) { setValidation("mismatch"); again.current?.focus(); return }
      input.value = ""; again.current.value = ""
      setValidation(null)
      step.create.onCreate(passphrase)
      return
    }
    input.value = ""
    setValidation(null)
    step.onUnlock(passphrase, step.options.durations.find(duration => vaultUnlockDurationKey(duration) === chosen) ?? step.options.default)
  }
  const validationNotice = validation === "empty" ? copyWording.emptyPassphrase : validation === "mismatch" && step.create ? step.create.mismatch : null
  const alertNotice = validationNotice ?? notice
  return (
    <form className="vault-unlock-form" data-vault-unlock={step.create ? "create" : ""} data-has-alert={alertNotice ? "true" : undefined} onSubmit={submit}>
      <label className="work-editor-field"><span>{label}</span>
        <input ref={field} className="ui-input" type="password" autoComplete="off" maxLength={512} data-autofocus={focus ? true : undefined} disabled={busy} onChange={() => setValidation(null)} /></label>
      {step.create ? <label className="work-editor-field"><span>{step.create.confirm}</span>
        <input ref={again} className="ui-input" type="password" autoComplete="off" maxLength={512} data-vault-confirm disabled={busy} onChange={() => setValidation(null)} /></label> : <label className="work-editor-field"><span>Keep it unlocked</span>
        <SelectField value={chosen} disabled={busy} data-vault-unlock-duration onChange={event => setChosen(event.currentTarget.value)}>
          {step.options.durations.map(duration => <option key={vaultUnlockDurationKey(duration)} value={vaultUnlockDurationKey(duration)}>{vaultUnlockDurationLabel(duration)}</option>)}
        </SelectField></label>}
      <p className="workflow-settings-notice error" role={alertNotice ? "alert" : undefined}>{alertNotice ?? "\u00a0"}</p>
      <footer className="dialog-actions">
        {children}
        <ActionButton kind="inverted" type="submit" disabled={busy}>{action}</ActionButton>
      </footer>
    </form>
  )
})
