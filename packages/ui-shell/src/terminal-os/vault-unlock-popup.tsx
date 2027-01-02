// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The Vault passphrase popup: the shared unlock form in an overlay, naming the machine whose Vault it opens. A machine with no Vault gets the creation form instead, with a button for each other open Vault to reuse its passphrase.
// A refusal shows inside the popup and leaves the field empty and focused.
import { ActionButton } from "../design-system/ActionButton.js"
import { memo, useEffect, useRef, useState } from "react"

import { copyWording, type UnlockOutcome, type VaultUnlockDuration, type VaultUnlockOptions } from "@chariox/terminal-domain"

import { useHeadStyle } from "./head-style.js"
import { Overlay } from "./overlay.js"
import { useCompact } from "./use-compact.js"
import { VaultUnlockForm } from "./vault-unlock-form.js"

// A machine name can be 64 characters. The offer to reuse its passphrase shortens with dots; the fields and buttons stay inside the window.
const vaultUnlockPopupStyles = `
.terminal-os .vault-unlock-form, .terminal-os .vault-unlock-form > footer { min-width: 0; }
.terminal-os .vault-unlock-form .work-editor-field > span { overflow-wrap: anywhere; }
.terminal-os [data-vault-same-passphrase] { min-width: 0; max-width: 100%; }
.terminal-os [data-vault-same-passphrase] > span { min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
`

/** A machine with no Vault: `create` gives it one with a typed passphrase, and each source offers the passphrase of an open Vault on another machine. */
export interface VaultCreation {
  readonly create: (passphrase: string) => Promise<UnlockOutcome>
  readonly sources: readonly { readonly machine: string; readonly use: () => Promise<UnlockOutcome> }[]
}

export const VaultUnlockPopup = memo(function VaultUnlockPopup({ machine, options, submit: unlock, onClose, creation }: { readonly machine: string; readonly options: VaultUnlockOptions; readonly submit: (passphrase: string, duration: VaultUnlockDuration) => Promise<UnlockOutcome>; readonly onClose: () => void; readonly creation?: VaultCreation }) {
  const compact = useCompact()
  useHeadStyle("vault-unlock-popup", vaultUnlockPopupStyles)
  const dialog = creation ? copyWording.create.dialog : copyWording.unlock.dialog
  const label = copyWording.unlock.machineLabel(machine)
  const [busy, setBusy] = useState(false)
  const [notice, setNotice] = useState<string | null>(null)
  const dismissed = useRef(false)
  useEffect(() => { dismissed.current = false; return () => { dismissed.current = true } }, [])
  const settle = async (work: Promise<UnlockOutcome>) => {
    setBusy(true); setNotice(null)
    const outcome = await work
    if (dismissed.current) return
    if (outcome.ok) { onClose(); return }
    setNotice(outcome.message); setBusy(false)
  }
  const close = () => { dismissed.current = true; onClose() }
  const cancel = <ActionButton kind="secondary" data-vault-cancel onClick={close}>Cancel</ActionButton>
  const form = creation
    ? <VaultUnlockForm label={copyWording.create.label(machine)} action={copyWording.create.action} busy={busy} notice={notice} focus={!compact || notice !== null} create={{ confirm: copyWording.create.confirm, mismatch: copyWording.create.mismatch, onCreate: passphrase => void settle(creation.create(passphrase)) }}>
      {creation.sources.map(source => <ActionButton key={source.machine} kind="secondary" data-vault-same-passphrase title={copyWording.create.samePassphrase(source.machine)} disabled={busy} onClick={() => void settle(source.use())}><span>{copyWording.create.samePassphrase(source.machine)}</span></ActionButton>)}
      {cancel}
    </VaultUnlockForm>
    : <VaultUnlockForm options={options} label={label} action={copyWording.panelUnlock.action} busy={busy} notice={notice} focus={!compact || notice !== null} onUnlock={(passphrase, duration) => void settle(unlock(passphrase, duration))}>
      {cancel}
    </VaultUnlockForm>
  return (
    <Overlay label={dialog} className="app-popup work-editor-popup" layer="app-popup-layer" deferFocus={compact ? "after-transition" : false} onClose={close}>
      <div className="app-popup-body">{form}</div>
    </Overlay>
  )
})
