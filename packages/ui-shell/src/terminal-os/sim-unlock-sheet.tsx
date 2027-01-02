// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Shared SIM PIN / PUK unlock dialog (row 1105): used both as the proactive prompt on the phone's
// own screen (via PhoneStatusBar) and inside Settings > Mobile.
// Security invariant: PIN and PUK digits live strictly in uncontrolled <input> DOM values (refs)
// and are cleared immediately on submit, mode transition, dismiss, or unmount — never placed in
// React state, DataStore, localStorage, sessionStorage, or logs.
import { PhoneKey } from "../design-system/PhoneKey.js"
import { TextField } from "../design-system/TextField.js"
import { ActionButton } from "../design-system/ActionButton.js"
import { memo, useCallback, useEffect, useRef, useState, type FormEvent, type RefObject } from "react"
import { useHeadStyle, warmHeadStyle } from "./head-style.js"
import type { SimState } from "@chariox/kernel-client/device"
import type { KernelId, Navigator } from "@chariox/terminal-domain"
import { useMobileArea, type DeviceMutationResult } from "./data/use-device-settings.js"
import { Icon } from "./icon.js"
import { PhoneKeypad } from "./programs/phone/phone-keypad.js"
import { useCompact } from "./use-compact.js"
import { Overlay } from "./overlay.js"

const pinPattern = /^\d{4,8}$/
const pukPattern = /^\d{8}$/

export type LockedSimState = Extract<SimState, { readonly state: "pin_required" | "puk_required" }>

export function simTriesLabel(retriesLeft: number | undefined): string | null {
  if (retriesLeft === undefined) return null
  if (retriesLeft === 0) return "0 tries left"
  return retriesLeft === 1 ? "1 try left" : `${retriesLeft} tries left`
}

export const simUnlockStyles = `
.terminal-os .shell .shell-overlay > .sim-unlock-popup,
.terminal-os .shell .shell-overlay > .sim-unlock-popup[data-phone-sheet] {
  background: var(--tint, var(--panel));
  backdrop-filter: none;
  -webkit-backdrop-filter: none;
  opacity: 1;
}
.terminal-os .shell .shell-overlay > .sim-unlock-popup:not([data-phone-sheet]) { animation: none; }
.sim-unlock-sheet { display: grid; gap: calc(var(--density-gap) * 1.5); }
.sim-unlock-sheet .ui-input { background: var(--paper); }
.terminal-os .shell .sim-unlock-popup .dialog-actions > button,
.terminal-os .shell .sim-unlock-popup .dialog-actions > button.button-secondary.button-secondary,
.terminal-os .shell .sim-unlock-popup .dialog-actions > button.button-inverted.button-inverted { flex: 1; height: auto; min-height: var(--touch-target); justify-content: center; }
.terminal-os .shell .sim-unlock-popup .dialog-actions > .button-inverted:disabled {
  background: color-mix(in srgb, var(--action-fill) 74%, var(--paper)); color: var(--action-label);
}
.sim-unlock-header { display: grid; gap: calc(var(--density-gap) / 2); }
.sim-unlock-title { margin: 0; font-weight: 600; color: var(--ink); }
.sim-unlock-subtitle { margin: 0; color: var(--muted); }
@media (max-width: 700px) {
  .terminal-os .sim-unlock-sheet .ui-input.ui-input.ui-input { height: auto; min-height: var(--touch-target); }
  .terminal-os .sim-unlock-sheet .device-secret-field-row > button,
  .terminal-os .sim-unlock-sheet .device-secret-field-row > button.button-secondary.button-secondary { height: auto; min-height: var(--touch-target); min-width: var(--touch-target); }
}
`
warmHeadStyle("sim-unlock-sheet", simUnlockStyles)

export interface SimUnlockSheetProps {
  readonly sim: LockedSimState
  readonly busy: boolean
  readonly dismissLabel?: string
  readonly onUnlockPin: (pin: string) => Promise<DeviceMutationResult>
  readonly onUnlockPuk: (puk: string, newPin: string) => Promise<DeviceMutationResult>
  readonly onClose: () => void
}

export const SimUnlockSheet = memo(function SimUnlockSheet({
  sim,
  busy,
  dismissLabel = "Cancel",
  onUnlockPin,
  onUnlockPuk,
  onClose,
}: SimUnlockSheetProps) {
  useHeadStyle("sim-unlock-sheet", simUnlockStyles)
  const showKeypad = useCompact()
  const isPuk = sim.state === "puk_required"
  const pukBlocked = isPuk && sim.retries_left === 0
  const [error, setError] = useState<string | null>(null)
  const [mismatch, setMismatch] = useState(false)
  const [showSecrets, setShowSecrets] = useState(false)
  const [canSubmit, setCanSubmit] = useState(false)

  // Uncontrolled secret refs: digits never enter React state, store, storage, or logs.
  const pinRef = useRef<HTMLInputElement>(null)
  const pukRef = useRef<HTMLInputElement>(null)
  const newPinRef = useRef<HTMLInputElement>(null)
  const confirmPinRef = useRef<HTMLInputElement>(null)
  const activeFieldRef = useRef<"pin" | "puk" | "newPin" | "confirmPin">(isPuk ? "puk" : "pin")

  const clearInputs = useCallback(() => {
    for (const ref of [pinRef, pukRef, newPinRef, confirmPinRef]) {
      if (ref.current) ref.current.value = ""
    }
    setCanSubmit(false)
    setMismatch(false)
  }, [])

  // Clear secret inputs and prior-mode errors whenever the lock mode switches (e.g. pin_required -> puk_required) or unmounts.
  useEffect(() => {
    clearInputs()
    setError(null)
    setShowSecrets(false)
    activeFieldRef.current = isPuk ? "puk" : "pin"
    const focusTarget = isPuk ? pukRef.current : pinRef.current
    focusTarget?.focus()
    return () => {
      for (const ref of [pinRef, pukRef, newPinRef, confirmPinRef]) {
        if (ref.current) ref.current.value = ""
      }
    }
  }, [isPuk, clearInputs])

  const revalidate = useCallback(() => {
    if (!isPuk) {
      const value = pinRef.current?.value ?? ""
      setCanSubmit(pinPattern.test(value))
      setMismatch(false)
      return
    }
    if (pukBlocked) {
      setCanSubmit(false)
      setMismatch(false)
      return
    }
    const puk = pukRef.current?.value ?? ""
    const nextPin = newPinRef.current?.value ?? ""
    const confirm = confirmPinRef.current?.value ?? ""
    const pinsDiffer = confirm.length > 0 && nextPin !== confirm
    setMismatch(pinsDiffer)
    setCanSubmit(pukPattern.test(puk) && pinPattern.test(nextPin) && nextPin === confirm)
  }, [isPuk, pukBlocked])

  const currentInputRef = (): RefObject<HTMLInputElement | null> => {
    if (!isPuk) return pinRef
    switch (activeFieldRef.current) {
      case "newPin": return newPinRef
      case "confirmPin": return confirmPinRef
      default: return pukRef
    }
  }

  const pressDigit = (digit: string) => {
    if (busy || pukBlocked) return
    const input = currentInputRef().current
    if (!input) return
    const max = input.maxLength > 0 ? input.maxLength : 8
    if (input.value.length >= max) return
    input.value = `${input.value}${digit}`
    setError(null)
    revalidate()
  }

  const pressBackspace = () => {
    if (busy || pukBlocked) return
    const input = currentInputRef().current
    if (!input || input.value.length === 0) return
    input.value = input.value.slice(0, -1)
    setError(null)
    revalidate()
  }

  const pressClear = () => {
    if (busy || pukBlocked) return
    const input = currentInputRef().current
    if (!input) return
    input.value = ""
    setError(null)
    revalidate()
  }

  const handleClose = () => {
    clearInputs()
    setError(null)
    onClose()
  }

  const handleSubmit = async (event: FormEvent) => {
    event.preventDefault()
    if (busy || pukBlocked) return
    if (!isPuk) {
      const pin = pinRef.current?.value ?? ""
      if (!pinPattern.test(pin)) return
      if (pinRef.current) pinRef.current.value = ""
      setCanSubmit(false)
      setShowSecrets(false)
      setError(null)
      const result = await onUnlockPin(pin)
      if (result.ok) {
        onClose()
        return
      }
      if (result.code === "sim_puk_required") {
        // Keep the sheet open at rest without PIN error styling; the feed transition switches to PUK mode cleanly.
        return
      }
      setError(result.message)
      if (result.code === "sim_pin_wrong" || result.code === "sim_pin_invalid") {
        pinRef.current?.focus()
      }
      return
    }

    const puk = pukRef.current?.value ?? ""
    const nextPin = newPinRef.current?.value ?? ""
    const confirm = confirmPinRef.current?.value ?? ""
    if (!pukPattern.test(puk) || !pinPattern.test(nextPin)) return
    if (nextPin !== confirm) {
      setMismatch(true)
      setError("New PINs do not match.")
      confirmPinRef.current?.focus()
      return
    }
    clearInputs()
    setShowSecrets(false)
    setError(null)
    const result = await onUnlockPuk(puk, nextPin)
    if (result.ok) {
      onClose()
      return
    }
    setError(result.message)
    pukRef.current?.focus()
  }

  const tries = simTriesLabel(sim.retries_left)
  const heading = isPuk ? "SIM PUK required" : "SIM PIN required"
  const subtitle = isPuk
    ? pukBlocked
      ? "No tries left. The SIM is permanently blocked; ask your carrier for a replacement SIM."
      : "Too many wrong PINs. Enter the PUK from your carrier and choose a new PIN."
    : "Enter your SIM PIN to connect to the mobile network."

  return (
    <Overlay label={isPuk ? "Unlock SIM with PUK" : "Unlock SIM"} className="app-popup sim-unlock-popup" layer="app-popup-layer" dismissible={false} onClose={handleClose}>
      <div className="app-popup-body">
        <form className="vault-unlock-form sim-unlock-sheet" data-sim-pin-sheet data-sim-unlock-mode={isPuk ? "puk" : "pin"} data-has-alert={error || mismatch ? "true" : undefined} onSubmit={event => { void handleSubmit(event) }}>
          <header className="sim-unlock-header">
            <h2 className="sim-unlock-title">{heading}</h2>
            <p className="sim-unlock-subtitle">{subtitle}</p>
          </header>

          {!isPuk ? (
            <label className="work-editor-field">
              <span data-sim-tries-left={sim.retries_left !== undefined ? String(sim.retries_left) : undefined}>{tries ? `SIM PIN (${tries})` : "SIM PIN"}</span>
              <span className="device-secret-field-row">
                <TextField
                  ref={pinRef}
                  type={showSecrets ? "text" : "password"}
                  inputMode={showKeypad ? "none" : "numeric"}
                  pattern="[0-9]*"
                  autoComplete="off"
                  maxLength={8}
                  data-autofocus
                  data-sim-pin-input
                  aria-label="SIM PIN"
                  disabled={busy}
                  onFocus={() => { activeFieldRef.current = "pin" }}
                  onInput={() => { setError(null); revalidate() }}
                />
                <ActionButton
                  kind="secondary"
                  data-action="sim-toggle-pin-visibility"
                  aria-label={showSecrets ? "Hide PIN" : "Show PIN"}
                  aria-pressed={showSecrets}
                  disabled={busy}
                  onClick={() => setShowSecrets(current => !current)}
                >
                  <Icon name={showSecrets ? "eye-closed" : "eye"} />
                </ActionButton>
              </span>
            </label>
          ) : (
            <>
              <label className="work-editor-field">
                <span data-sim-tries-left={sim.retries_left !== undefined ? String(sim.retries_left) : undefined}>{tries ? `SIM PUK (${tries})` : "SIM PUK"}</span>
                <span className="device-secret-field-row">
                  <TextField
                    ref={pukRef}
                    type={showSecrets ? "text" : "password"}
                    inputMode={showKeypad ? "none" : "numeric"}
                    pattern="[0-9]*"
                    autoComplete="off"
                    maxLength={8}
                    data-autofocus
                    data-sim-puk-input
                    aria-label="SIM PUK"
                    disabled={busy || pukBlocked}
                    onFocus={() => { activeFieldRef.current = "puk" }}
                    onInput={() => { setError(null); revalidate() }}
                  />
                  <ActionButton
                    kind="secondary"
                    data-action="sim-toggle-pin-visibility"
                    aria-label={showSecrets ? "Hide codes" : "Show codes"}
                    aria-pressed={showSecrets}
                    disabled={busy || pukBlocked}
                    onClick={() => setShowSecrets(current => !current)}
                  >
                    <Icon name={showSecrets ? "eye-closed" : "eye"} />
                  </ActionButton>
                </span>
              </label>

              <label className="work-editor-field">
                <span>New SIM PIN (4–8 digits)</span>
                <TextField
                  ref={newPinRef}
                  type={showSecrets ? "text" : "password"}
                  inputMode={showKeypad ? "none" : "numeric"}
                  pattern="[0-9]*"
                  autoComplete="off"
                  maxLength={8}
                  data-sim-new-pin-input
                  aria-label="New SIM PIN"
                  disabled={busy || pukBlocked}
                  onFocus={() => { activeFieldRef.current = "newPin" }}
                  onInput={() => { setError(null); revalidate() }}
                />
              </label>

              <label className="work-editor-field">
                <span>Confirm new PIN</span>
                <TextField
                  ref={confirmPinRef}
                  type={showSecrets ? "text" : "password"}
                  inputMode={showKeypad ? "none" : "numeric"}
                  pattern="[0-9]*"
                  autoComplete="off"
                  maxLength={8}
                  data-sim-confirm-pin-input
                  aria-label="Confirm new PIN"
                  disabled={busy || pukBlocked}
                  onFocus={() => { activeFieldRef.current = "confirmPin" }}
                  onInput={() => { setError(null); revalidate() }}
                />
              </label>
            </>
          )}

          {showKeypad && !pukBlocked ? (
            <PhoneKeypad mode="sim" disabled={busy} press={pressDigit}
              clear={<PhoneKey key="clear" data-action="sim-keypad-clear"
                disabled={busy} onClick={pressClear}>Clear</PhoneKey>}
              backspace={<PhoneKey key="backspace" aria-label="Delete digit"
                data-action="sim-keypad-backspace" disabled={busy} onClick={pressBackspace}><Icon name="backspace" /></PhoneKey>}
            />
          ) : null}

          {mismatch && !error ? (
            <p className="workflow-settings-notice error" role="alert" data-sim-pin-error>New PINs do not match.</p>
          ) : null}
          {error ? (
            <p className="workflow-settings-notice error" role="alert" data-sim-pin-error>{error}</p>
          ) : null}

          <footer className="dialog-actions">
            <ActionButton kind="secondary" data-action="sim-cancel-unlock" disabled={busy} onClick={handleClose}>{dismissLabel}</ActionButton>
            <ActionButton kind="inverted" type="submit" data-action="sim-submit-pin" disabled={busy || pukBlocked || !canSubmit}>
              {busy ? "Unlocking…" : isPuk ? "Unlock with PUK" : "Unlock"}
            </ActionButton>
          </footer>
        </form>
      </div>
    </Overlay>
  )
})

/** Lazy-loaded standalone wrapper mounted on the phone's own screen when its SIM needs PIN or PUK. */
const PhoneSimUnlockPrompt = memo(function PhoneSimUnlockPrompt({
  navigator,
  kernelId,
  sim,
  onClose,
}: {
  readonly navigator: Navigator
  readonly kernelId: KernelId
  readonly sim: LockedSimState
  readonly onClose: () => void
}) {
  // PhoneStatusBar already holds the live modem feed watch; this hook only performs SIM mutations.
  const mobile = useMobileArea(navigator, kernelId, false)

  return (
    <SimUnlockSheet
      sim={sim}
      busy={mobile.busy}
      dismissLabel="Later"
      onUnlockPin={async pin => {
        const result = await mobile.unlockSim(pin)
        if (!result.ok && (result.code === "sim_pin_wrong" || result.code === "sim_puk_required")) {
          void mobile.refresh()
        }
        return result
      }}
      onUnlockPuk={async (puk, newPin) => {
        const result = await mobile.unlockSimPuk(puk, newPin)
        if (!result.ok && (result.code === "sim_puk_wrong" || result.code === "sim_puk_blocked")) {
          void mobile.refresh()
        }
        return result
      }}
      onClose={onClose}
    />
  )
})

export default PhoneSimUnlockPrompt
