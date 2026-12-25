// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Settings → Lock screen page (Row 1013 / plan 3c).
// Lazy-loaded when a connected >= 1035 kernel exists and the person opens Lock screen.
// PIN inputs are uncontrolled refs cleared immediately on submit — never stored in React state, DataStore, or browser storage.
import { TextField } from "../design-system/TextField.js"
import { ActionButton } from "../design-system/ActionButton.js"
import { memo, useEffect, useRef, useState, type FormEvent } from "react"
import { kernelSupportsHeyPhoneWhileLocked, kernelTalksWhileLocked, type ClientStorage, type Navigator, type OutlineKernel } from "@chariox/terminal-domain"
import { kioskWindow } from "./kiosk-links.js"
import { heyPhoneWhileLockedUse, talkWhileLockedReadyUse, talkWhileLockedUse } from "./talk-while-locked.js"
import { ChoiceRow } from "./choice-row.js"
import { useHeadStyle, warmHeadStyle } from "./head-style.js"
import { Overlay } from "./overlay.js"
import { useDeviceLock, useDeviceLockHost } from "./data/use-device-lock.js"

const lockSettingsStyles = `
.terminal-os .device-lock-settings-row { display: flex; flex-wrap: wrap; align-items: center; justify-content: space-between; gap: var(--density-gap); padding: var(--density-gap) 0; border-bottom: var(--rule); }
.terminal-os .device-lock-settings-copy { display: grid; gap: calc(var(--px) * 2); min-width: 0; flex: 1; }
.terminal-os .device-lock-settings-meta { color: var(--muted); font-size: var(--ui-text-sm, 0.88em); white-space: normal; overflow-wrap: anywhere; }
.terminal-os .device-lock-settings-status { color: var(--ink); font-size: var(--ui-text-sm, 0.88em); white-space: normal; overflow-wrap: anywhere; }
.terminal-os .device-lock-settings-status[data-error="true"] { color: var(--danger); }
.terminal-os .device-lock-settings-actions { display: flex; flex-wrap: wrap; gap: var(--density-gap); }
.terminal-os .vault-unlock-form > .device-lock-sheet-notice { min-height: calc(var(--ui-text) * 3); margin: 0; color: var(--danger); }
`
warmHeadStyle("lock-settings", lockSettingsStyles)

const talkOptions = [
  { value: "off", label: "Off" },
  { value: "on", label: "On" },
] as const

const autoLockOptions = [
  { value: "off", label: "Off" },
  { value: "30", label: "30 seconds" },
  { value: "60", label: "1 minute" },
  { value: "300", label: "5 minutes" },
  { value: "900", label: "15 minutes" },
] as const

function autoLockValue(seconds: number | undefined): string {
  if (!seconds || seconds <= 0) return "off"
  const exact = autoLockOptions.find(option => option.value === String(seconds))
  return exact ? exact.value : "300"
}

function autoLockLabel(seconds: number | undefined): string {
  if (!seconds || seconds <= 0) return "Off"
  const exact = autoLockOptions.find(option => option.value === String(seconds))
  return exact ? exact.label : `${seconds} seconds`
}

type PinSheetMode = "set" | "change" | "clear"

export const LockSettingsPage = memo(function LockSettingsPage({
  navigator,
  kernels,
  storage,
  principal,
}: {
  readonly navigator: Navigator
  readonly kernels: readonly OutlineKernel[]
  readonly storage: ClientStorage
  readonly principal: string | null
}) {
  useHeadStyle("lock-settings", lockSettingsStyles)
  const host = useDeviceLockHost(kernels, storage, principal)
  const lock = useDeviceLock(navigator, host.kernel?.id ?? null, host.kernel !== null)
  const [sheet, setSheet] = useState<PinSheetMode | null>(null)
  const [sheetError, setSheetError] = useState<string | null>(null)
  const [statusNote, setStatusNote] = useState<string | null>(null)
  const [hasVoicePrint, setHasVoicePrint] = useState(false)
  const currentPinRef = useRef<HTMLInputElement>(null)
  const newPinRef = useRef<HTMLInputElement>(null)
  const confirmPinRef = useRef<HTMLInputElement>(null)

  useEffect(() => {
    const kernelId = host.kernel?.id
    if (!kernelId) {
      setHasVoicePrint(false)
      return
    }
    let cancelled = false
    void navigator.requestKernel(kernelId, { Voice: { command: { op: "status" } } })
      .then(reply => {
        if (cancelled) return
        const voice = (reply as { Voice?: { result?: { status?: { owner_voice?: { recorded_at_ms?: number | null } } } } })
          ?.Voice?.result?.status?.owner_voice
        setHasVoicePrint(typeof voice?.recorded_at_ms === "number")
      })
      .catch(() => {
        if (!cancelled) setHasVoicePrint(false)
      })
    return () => { cancelled = true }
  }, [navigator, host.kernel?.id])

  useEffect(() => {
    if (!sheet) return
    setSheetError(null)
    const target = sheet === "set" ? newPinRef.current : currentPinRef.current
    target?.focus()
  }, [sheet])

  if (!host.kernel) {
    return (
      <div className="settings-window" data-lock-settings>
        <h3 className="settings-window-section" data-owner-view-row>Lock screen</h3>
        <p className="settings-note">No connected machine supports Chariox lock screen settings.</p>
      </div>
    )
  }

  const state = lock.state
  // The start address says that this is the phone's own screen; the window remembers it, so no address is needed here.
  const onPhoneScreen = kioskWindow(window, "")
  const pinConfigured = state?.pin_configured ?? false

  const closeSheet = () => {
    if (currentPinRef.current) currentPinRef.current.value = ""
    if (newPinRef.current) newPinRef.current.value = ""
    if (confirmPinRef.current) confirmPinRef.current.value = ""
    setSheetError(null)
    setSheet(null)
  }

  const submitPinSheet = async (event: FormEvent) => {
    event.preventDefault()
    if (!sheet || lock.busy) return
    const currentPin = currentPinRef.current?.value.trim() ?? ""
    const newPin = newPinRef.current?.value.trim() ?? ""
    const confirmPin = confirmPinRef.current?.value.trim() ?? ""
    if (currentPinRef.current) currentPinRef.current.value = ""
    if (newPinRef.current) newPinRef.current.value = ""
    if (confirmPinRef.current) confirmPinRef.current.value = ""

    if (sheet === "clear") {
      if (!currentPin) {
        setSheetError("Enter your current PIN to remove it.")
        currentPinRef.current?.focus()
        return
      }
      const result = await lock.clearPin(currentPin)
      if (result.ok) {
        setStatusNote("Lock PIN removed.")
        closeSheet()
      } else {
        setSheetError(result.refusal?.message ?? "Could not remove PIN.")
        currentPinRef.current?.focus()
      }
      return
    }

    if (sheet === "change" && !currentPin) {
      setSheetError("Enter your current PIN to change it.")
      currentPinRef.current?.focus()
      return
    }
    if (!/^\d{4,12}$/.test(newPin)) {
      setSheetError("Choose a numeric PIN between 4 and 12 digits.")
      newPinRef.current?.focus()
      return
    }
    if (newPin !== confirmPin) {
      setSheetError("The new PIN entries do not match.")
      confirmPinRef.current?.focus()
      return
    }

    const result = await lock.setPin(
      sheet === "change" ? { currentPin, newPin } : { newPin },
    )
    if (result.ok) {
      setStatusNote(sheet === "change" ? "Lock PIN updated." : "Lock PIN set.")
      closeSheet()
    } else {
      setSheetError(result.refusal?.message ?? "Could not save PIN.")
      ;(sheet === "change" ? currentPinRef.current : newPinRef.current)?.focus()
    }
  }

  const handleLockNow = async () => {
    setStatusNote(null)
    const result = await lock.lock()
    if (!result.ok && result.refusal) {
      setStatusNote(result.refusal.message)
    }
  }

  const handleTalkChange = async (value: string) => {
    setStatusNote(null)
    const result = await lock.setTalkWhileLocked(value === "on")
    if (!result.ok && result.refusal) setStatusNote(result.refusal.message)
  }

  const handleHeyPhoneChange = async (value: string) => {
    setStatusNote(null)
    const result = await lock.setHeyPhoneWhileLocked(value === "on")
    if (!result.ok && result.refusal) setStatusNote(result.refusal.message)
  }

  const handleAutoLockChange = async (value: string) => {
    setStatusNote(null)
    const seconds = value === "off" ? null : Number(value)
    const result = await lock.setAutoLock(seconds)
    if (!result.ok && result.refusal) {
      setStatusNote(result.refusal.message)
    }
  }

  return (
    <div className="settings-window" data-lock-settings>
      <h3 className="settings-window-section" data-owner-view-row>Lock screen</h3>
      {host.kernels.length > 1 ? (
        <ChoiceRow
          label="Machine"
          value={host.kernel.id}
          options={host.kernels.map(entry => ({ value: entry.id, label: entry.name }))}
          disabled={lock.busy}
          change={id => host.choose(id as typeof host.kernel.id)}
        />
      ) : null}

      {lock.error ? (
        <div className="device-lock-settings-row" role="alert">
          <div className="device-lock-settings-copy">
            <span className="settings-kernel-name">Lock status unavailable</span>
            <span className="device-lock-settings-meta">{lock.error}</span>
          </div>
          <ActionButton kind="secondary" disabled={lock.busy} onClick={() => { void lock.refresh() }}>
            Try again
          </ActionButton>
        </div>
      ) : null}

      <div className="device-lock-settings-row" data-lock-status-row>
        <div className="device-lock-settings-copy">
          <span className="settings-kernel-name">Screen lock PIN</span>
          <span className="device-lock-settings-meta">
            {lock.loading
              ? "Checking lock status…"
              : pinConfigured
                ? state?.locked
                  ? "PIN set · Device is locked"
                  : `PIN set · Auto-lock ${autoLockLabel(state?.auto_lock_secs)}`
                : state?.locked
                  ? "No PIN set · Device is locked"
                  : `No PIN set · Swipe to unlock · Auto-lock ${autoLockLabel(state?.auto_lock_secs)}`}
          </span>
        </div>
        <div className="device-lock-settings-actions">
          {pinConfigured ? (
            <>
              <ActionButton
                kind="secondary"
                data-action="lock-change-pin"
                disabled={lock.busy}
                onClick={() => setSheet("change")}
              >
                Change PIN
              </ActionButton>
              <ActionButton
                kind="danger"
                data-action="lock-clear-pin"
                disabled={lock.busy}
                onClick={() => setSheet("clear")}
              >
                Remove PIN
              </ActionButton>
            </>
          ) : (
            <ActionButton
              kind="inverted"
              data-action="lock-set-pin"
              disabled={lock.busy || lock.loading}
              onClick={() => setSheet("set")}
            >
              Set PIN
            </ActionButton>
          )}
        </div>
      </div>

      <ChoiceRow
        label="Auto-lock"
        value={autoLockValue(state?.auto_lock_secs)}
        options={autoLockOptions}
        disabled={lock.busy || lock.loading}
        change={value => { void handleAutoLockChange(value) }}
      />

      {kernelTalksWhileLocked(host.kernel) && (state?.talk_while_locked !== undefined || onPhoneScreen) ? (
        <div className="device-lock-settings-row" data-lock-talk-row>
          <div className="device-lock-settings-copy">
            <span className="settings-kernel-name">Talk while locked</span>
            <span className="device-lock-settings-meta" data-lock-talk-note>
              {hasVoicePrint ? talkWhileLockedReadyUse : talkWhileLockedUse}
            </span>
          </div>
          <div className="device-lock-settings-actions">
            <ActionButton
              kind={state?.talk_while_locked ? "inverted" : "secondary"}
              data-lock-talk-while-locked=""
              data-value={state?.talk_while_locked ? "on" : "off"}
              disabled={lock.busy || lock.loading}
              onClick={() => { void handleTalkChange(state?.talk_while_locked ? "off" : "on") }}
            >
              {state?.talk_while_locked ? "On" : "Off"}
            </ActionButton>
          </div>
        </div>
      ) : null}

      {kernelSupportsHeyPhoneWhileLocked(host.kernel) && (state?.hey_phone_while_locked !== undefined || onPhoneScreen) ? (() => {
        const heyPhoneStatus = state?.hey_phone_status ?? null
        const heyPhoneFailed = heyPhoneStatus !== null && (
          heyPhoneStatus.startsWith("Could not download") || heyPhoneStatus.includes("could not start")
        )
        return (
          <div className="device-lock-settings-row" data-lock-hey-phone-row>
            <div className="device-lock-settings-copy">
              <span className="settings-kernel-name">&ldquo;Hey phone&rdquo; while locked</span>
              <span className="device-lock-settings-meta" data-lock-hey-phone-note>
                {heyPhoneWhileLockedUse}
              </span>
              {heyPhoneStatus ? (
                <span
                  className="device-lock-settings-status"
                  role="status"
                  data-lock-hey-phone-status
                  data-error={heyPhoneFailed ? "true" : undefined}
                >
                  {heyPhoneStatus}
                </span>
              ) : null}
            </div>
            <div className="device-lock-settings-actions">
              {heyPhoneFailed ? (
                <ActionButton
                  kind="secondary"
                  data-action="lock-hey-phone-retry"
                  disabled={lock.busy || lock.loading}
                  onClick={() => { void handleHeyPhoneChange("on") }}
                >
                  Try again
                </ActionButton>
              ) : null}
              <ActionButton
                kind={state?.hey_phone_while_locked ? "inverted" : "secondary"}
                data-lock-hey-phone-while-locked=""
                data-value={state?.hey_phone_while_locked ? "on" : "off"}
                disabled={lock.busy || lock.loading}
                onClick={() => { void handleHeyPhoneChange(state?.hey_phone_while_locked ? "off" : "on") }}
              >
                {state?.hey_phone_while_locked ? "On" : "Off"}
              </ActionButton>
            </div>
          </div>
        )
      })() : null}

      <div className="device-lock-settings-row">
        <div className="device-lock-settings-copy">
          <span className="settings-kernel-name">Lock this device</span>
          <span className="device-lock-settings-meta">
            {pinConfigured
              ? "Refuses agent and data requests from this device's screen until unlocked."
              : "Locks this device's screen now. Swipe up to unlock, or set a PIN above."}
          </span>
        </div>
        <ActionButton
          kind="secondary"
          data-action="lock-now"
          disabled={lock.busy || lock.loading}
          onClick={() => { void handleLockNow() }}
        >
          Lock now
        </ActionButton>
      </div>

      {statusNote ? <p className="settings-note" role="status" data-lock-settings-note>{statusNote}</p> : null}

      {sheet ? (
        <Overlay
          label={sheet === "clear" ? "Remove PIN" : sheet === "change" ? "Change PIN" : "Set PIN"}
          className="app-popup work-editor-popup"
          layer="app-popup-layer"
          dismissible={false}
          onClose={closeSheet}
        >
          <form className="vault-unlock-form" onSubmit={submitPinSheet} autoComplete="off" data-lock-pin-sheet={sheet} data-has-alert={sheetError ? "true" : undefined}>
            {sheet !== "set" ? (
              <label className="work-editor-field">
                <span>Current PIN</span>
                <TextField
                  ref={currentPinRef}
                  type="password"
                  inputMode="numeric"
                  pattern="[0-9]*"
                  autoComplete="off"
                  data-lock-current-pin
                  disabled={lock.busy}
                />
              </label>
            ) : null}

            {sheet !== "clear" ? (
              <>
                <label className="work-editor-field">
                  <span>New PIN (4–12 digits)</span>
                  <TextField
                    ref={newPinRef}
                    type="password"
                    inputMode="numeric"
                    pattern="[0-9]*"
                    autoComplete="off"
                    data-lock-new-pin
                    disabled={lock.busy}
                  />
                </label>
                <label className="work-editor-field">
                  <span>Confirm new PIN</span>
                  <TextField
                    ref={confirmPinRef}
                    type="password"
                    inputMode="numeric"
                    pattern="[0-9]*"
                    autoComplete="off"
                    data-lock-confirm-pin
                    disabled={lock.busy}
                  />
                </label>
              </>
            ) : (
              <p className="settings-note">Removing your PIN turns off the Chariox lock screen on this device.</p>
            )}

            <p className="workflow-settings-notice device-lock-sheet-notice" role={sheetError ? "alert" : "status"} data-lock-sheet-error>
              {sheetError ?? ""}
            </p>

            <div className="dialog-actions">
              <ActionButton kind="secondary" disabled={lock.busy} onClick={closeSheet}>
                Cancel
              </ActionButton>
              <button
                type="submit"
                className={sheet === "clear" ? "button-danger" : "button-inverted"}
                data-action="lock-pin-submit"
                disabled={lock.busy}
              >
                {lock.busy ? "Saving…" : sheet === "clear" ? "Remove PIN" : sheet === "change" ? "Save PIN" : "Set PIN"}
              </button>
            </div>
          </form>
        </Overlay>
      ) : null}
    </div>
  )
})

export default LockSettingsPage
