// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Settings > Wi-Fi (lazy-loaded chunk, row 1040):
// Debian / GNOME Mobile Wi-Fi structure in Chariox's shared components on top of o#2103 (`Device` Wi-Fi)
// and o#2110 (`device_areas` / `device_area` kernel resource feed, zero polling).
import { TextField } from "../design-system/TextField.js"
import { SelectField } from "../design-system/SelectField.js"
import { ActionButton } from "../design-system/ActionButton.js"
import { Fragment, memo, useEffect, useMemo, useRef, useState, type FormEvent } from "react"
import type { WifiJoinChoice, WifiNetwork } from "@chariox/kernel-client/device"
import { exceedsVaultSecretLimit } from "@chariox/terminal-domain"
import type { WifiPageSlotContext } from "./device-settings/device-settings-page.js"
import { wifiPanelRows, wifiRecovery } from "@chariox/kernel-client/wifi-panel"

import { ChoiceRow } from "./choice-row.js"
import { useDeviceWifi, useDeviceWifiVaultEntries } from "./data/use-device-wifi.js"
import { Overlay } from "./overlay.js"
import "./press-styles.js"
import { DelayedLoadingMark } from "./programs/files/delayed-loading-mark.js"

const onOffOptions = [
  { value: "on", label: "On" },
  { value: "off", label: "Off" },
] as const

function securityLabel(security: WifiNetwork["security"]): string {
  if (security === "enterprise") return "Enterprise"
  if (security === "password") return "Password"
  return "Open"
}

interface ActionError {
  readonly message: string
  readonly ssid?: string
  readonly allowWhileConnected?: boolean
  readonly connectedAtError?: string | null
  readonly retry?: () => void
  readonly checkStatus?: boolean
  readonly unlock?: boolean
  readonly correct?: () => void
}

interface PasswordTarget {
  readonly ssid: string
  readonly replaceId: string | null
  readonly update?: boolean
}

export const WifiSettingsPage = memo(function WifiSettingsPage({
  navigator,
  kernelId,
  kernelName,
  availability,
  refreshAreas,
  active,
  openVault,
}: WifiPageSlotContext & {
  readonly active: boolean
  readonly openVault: () => void
}) {
  const unavailableReason = availability?.state === "absent" ? availability.reason : null
  const wifi = useDeviceWifi(navigator, kernelId, active && unavailableReason === null)
  const previousOrderRef = useRef<readonly string[]>([])
  const orderedNetworks = useMemo(() => {
    if (!wifi.state) return []
    const merged = wifiPanelRows(previousOrderRef.current, wifi.state.networks, wifi.joiningSsid)
    previousOrderRef.current = merged.map(entry => entry.ssid)
    return merged
  }, [wifi.state, wifi.joiningSsid])

  const connectedSsid = useMemo(
    () => wifi.state?.networks.find(entry => entry.connected)?.ssid ?? null,
    [wifi.state],
  )
  const connectedSsidRef = useRef<string | null>(connectedSsid)
  connectedSsidRef.current = connectedSsid

  const [actionError, setActionError] = useState<ActionError | null>(null)
  const [detailSsid, setDetailSsid] = useState<string | null>(null)
  const [chooseSsid, setChooseSsid] = useState<string | null>(null)
  const [passwordTarget, setPasswordTarget] = useState<PasswordTarget | null>(null)
  const [passwordError, setPasswordError] = useState<string | null>(null)
  const [selectedId, setSelectedId] = useState("")
  const [forgetTarget, setForgetTarget] = useState<WifiNetwork | null>(null)
  const passwordInputRef = useRef<HTMLInputElement>(null)
  const vaultEntries = useDeviceWifiVaultEntries(navigator, kernelId, chooseSsid ?? passwordTarget?.ssid ?? null)
  const selectedEntry = vaultEntries.find(entry => entry.id === selectedId)

  const clearPasswordInput = () => {
    if (passwordInputRef.current) passwordInputRef.current.value = ""
  }

  const closePasswordForm = () => {
    clearPasswordInput()
    setPasswordTarget(null)
    setPasswordError(null)
    setSelectedId("")
  }

  const openPasswordForm = (ssid: string, replaceId: string | null = null, update = false) => {
    clearPasswordInput()
    setActionError(null)
    setPasswordError(null)
    setDetailSsid(null)
    setChooseSsid(null)
    setSelectedId("")
    setPasswordTarget({ ssid, replaceId, update })
  }

  useEffect(() => {
    clearPasswordInput()
    setActionError(null)
    setPasswordTarget(null)
    setPasswordError(null)
    setSelectedId("")
    return () => clearPasswordInput()
  }, [kernelId])

  useEffect(() => {
    if (!actionError) return
    if (actionError.ssid && (!wifi.state?.enabled || !wifi.state.radio_available)) {
      setActionError(null)
      return
    }
    if (actionError.ssid && !actionError.allowWhileConnected && connectedSsid === actionError.ssid) {
      setActionError(null)
      return
    }
    if (
      connectedSsid !== null
      && actionError.connectedAtError !== undefined
      && connectedSsid !== actionError.connectedAtError
    ) {
      setActionError(null)
    }
  }, [actionError, connectedSsid, wifi.state?.enabled, wifi.state?.radio_available])

  useEffect(() => {
    if (passwordTarget) passwordInputRef.current?.focus({ preventScroll: true })
  }, [passwordTarget])

  useEffect(() => {
    if (!passwordTarget) return
    const matching = wifi.state?.networks.find(entry => entry.ssid === passwordTarget.ssid)
    if (!wifi.state?.enabled || !wifi.state.radio_available || (!passwordTarget.update && matching?.connected)) {
      closePasswordForm()
    }
  }, [wifi.state, passwordTarget])

  const detailNetwork = useMemo(
    () => (detailSsid ? orderedNetworks.find(entry => entry.ssid === detailSsid) ?? null : null),
    [detailSsid, orderedNetworks],
  )

  const handleToggle = async (enabled: boolean) => {
    const connectedAtError = connectedSsidRef.current
    setActionError(null)
    const outcome = await wifi.setEnabled(enabled)
    if (!outcome.ok) {
      setActionError({
        message: outcome.message,
        connectedAtError,
        retry: () => { void handleToggle(enabled) },
      })
    }
  }

  const handleScan = async () => {
    const connectedAtError = connectedSsidRef.current
    setActionError(null)
    const outcome = await wifi.scan()
    if (!outcome.ok) {
      setActionError({
        message: outcome.message,
        connectedAtError,
        retry: () => { void handleScan() },
      })
    }
  }

  const checkStatus = async () => {
    const connectedAtError = connectedSsidRef.current
    setActionError(null)
    const result = await wifi.refresh()
    if (!result.ok) {
      setActionError({ message: result.message, connectedAtError, checkStatus: true })
    }
  }

  const join = async (ssid: string, choice?: WifiJoinChoice) => {
    const connectedAtError = connectedSsidRef.current
    setActionError(null)
    setChooseSsid(null)
    setDetailSsid(null)
    closePasswordForm()
    const outcome = await wifi.connect(ssid, choice)
    if (outcome.ok) return
    const recovery = wifiRecovery(outcome.code)
    if (recovery === "choose") {
      setSelectedId("")
      setChooseSsid(ssid)
    } else if (recovery === "unlock") {
      setActionError({ message: outcome.message, ssid, connectedAtError, unlock: true, retry: () => { void join(ssid, choice) } })
    } else if (recovery === "correct" || outcome.code === "wifi_password_required") {
      setActionError({
        message: outcome.message,
        ssid,
        connectedAtError,
        correct: () => { openPasswordForm(ssid, choice?.password_ref ?? null, outcome.code === "wifi_password_wrong") },
      })
    } else if (recovery === "check") {
      // A link change can lose the join reply. Only check status until the owner acts again.
      setActionError({ message: `Could not confirm the connection to ${ssid}.`, ssid, connectedAtError, checkStatus: true })
    } else {
      setActionError({ message: outcome.message, ssid, connectedAtError })
    }
  }

  const submitPassword = async (event: FormEvent) => {
    event.preventDefault()
    if (!passwordTarget) return
    const target = passwordTarget
    const raw = passwordInputRef.current?.value ?? ""
    clearPasswordInput()
    if (selectedEntry && !raw && !target.update) {
      await join(target.ssid, { password_ref: selectedEntry.id })
      return
    }
    if (!raw) {
      setPasswordError("Enter the Wi-Fi password.")
      return
    }
    if (exceedsVaultSecretLimit(raw)) {
      setPasswordError("That password is too long for the Vault.")
      return
    }
    const replaceId = target.replaceId ?? (target.update && vaultEntries.length === 1 ? vaultEntries[0]!.id : null)
    const connectedAtError = connectedSsidRef.current
    closePasswordForm()
    setActionError(null)
    const outcome = await wifi.connectWithPassword(target.ssid, raw, replaceId)
    if (outcome.ok) return
    const meta = { ssid: target.ssid, allowWhileConnected: target.update === true, connectedAtError }
    const recovery = wifiRecovery(outcome.code)
    if (recovery === "unlock") {
      setActionError({
        message: outcome.message,
        ...meta,
        unlock: true,
        retry: () => {
          if (outcome.passwordRef) void join(target.ssid, { password_ref: outcome.passwordRef })
          else openPasswordForm(target.ssid, replaceId, target.update)
        },
      })
    } else if (recovery === "correct") {
      setActionError({
        message: outcome.message,
        ...meta,
        correct: () => { openPasswordForm(target.ssid, outcome.passwordRef ?? replaceId, true) },
      })
    } else if (recovery === "check") {
      setActionError({ message: `Could not confirm the connection to ${target.ssid}.`, ...meta, checkStatus: true })
    } else {
      setActionError({
        message: outcome.message,
        ...meta,
        retry: () => { openPasswordForm(target.ssid, outcome.passwordRef ?? replaceId, target.update) },
      })
    }
  }

  const confirmForget = async () => {
    if (!forgetTarget) return
    const target = forgetTarget
    const connectedAtError = connectedSsidRef.current
    setActionError(null)
    const outcome = await wifi.forget(target.ssid)
    if (outcome.ok) {
      setForgetTarget(null)
      if (detailSsid === target.ssid) setDetailSsid(null)
      return
    }
    setForgetTarget(null)
    setActionError({ message: outcome.message, connectedAtError, retry: () => setForgetTarget(target) })
  }

  const state = wifi.state
  const changesDisabled = wifi.busy || actionError?.checkStatus === true

  return (
    <div className="settings-window" data-wifi-settings data-device-kernel={kernelId}>
      <h2 className="settings-window-title" data-owner-view-row>Wi-Fi</h2>

      {unavailableReason !== null ? (
        <div className="status-row settings-kernel settings-kernel-management-row" data-wifi-unavailable>
          <span>Wi-Fi isn't available on this machine.</span>
          <ActionButton
            kind="secondary"
            data-action="wifi-area-retry"
            onClick={() => { void refreshAreas() }}
          >
            Try again
          </ActionButton>
        </div>
      ) : !state && wifi.absent ? (
        <div className="status-row settings-kernel settings-kernel-management-row" role="status" data-wifi-absent="true">
          <span>{wifi.absentReason || "This machine has no Wi-Fi adapter."}</span>
        </div>
      ) : !state && wifi.readError ? (
        <div className="status-row settings-kernel settings-kernel-management-row" role="alert" data-wifi-read-error>
          <span className="settings-kernel-name">Couldn’t load Wi-Fi settings.</span>
          <ActionButton kind="secondary" data-action="wifi-refresh" disabled={wifi.busy} onClick={() => { void wifi.refresh() }}>
            Try again
          </ActionButton>
        </div>
      ) : !state ? (
        <DelayedLoadingMark />
      ) : (
        <>
          <ChoiceRow
            label="Wi-Fi"
            value={state.enabled ? "on" : "off"}
            options={onOffOptions}
            disabled={changesDisabled || !state.radio_available}
            change={choice => { void handleToggle(choice === "on") }}
          />

          {!state.radio_available ? (
            <small className="nav-row-count" data-wifi-radio-unavailable>
              Wi-Fi is turned off by a hardware switch or airplane mode.
            </small>
          ) : null}

          {actionError ? (
            <p className="workflow-settings-notice error" role="alert" data-wifi-action-error>
              <span>{actionError.message}</span>
              {actionError.unlock ? (
                <ActionButton kind="secondary" data-action="wifi-unlock-vault" onClick={openVault}>
                  Unlock Vault
                </ActionButton>
              ) : null}
              {actionError.correct ? (
                <ActionButton kind="secondary" data-action="wifi-update-password" onClick={actionError.correct}>
                  Update password
                </ActionButton>
              ) : null}
              {actionError.retry || actionError.checkStatus ? (
                <>
                  {" "}
                  <ActionButton
                    kind="secondary"
                    data-action="wifi-retry"
                    disabled={wifi.busy}
                    onClick={actionError.checkStatus ? () => { void checkStatus() } : actionError.retry}
                  >
                    {actionError.checkStatus ? "Check status" : "Try again"}
                  </ActionButton>
                </>
              ) : null}
            </p>
          ) : null}

          {state.enabled && state.radio_available ? (
            <>
              <div className="wifi-section-bar">
                <h4 className="settings-window-section">Visible networks</h4>
                <ActionButton
                  kind="secondary"
                  data-action="wifi-scan"
                  disabled={changesDisabled}
                  onClick={() => { void handleScan() }}
                >
                  {wifi.scanning ? "Scanning…" : "Scan"}
                </ActionButton>
              </div>

              <div className="settings-kernels" aria-label="Visible networks">
                {orderedNetworks.length === 0 ? (
                  <small className="nav-row-count" data-empty-wifi>No networks in range.</small>
                ) : orderedNetworks.map(network => {
                  const joiningThis = wifi.joiningSsid === network.ssid
                  const askingPassword = passwordTarget?.ssid === network.ssid
                  return (
                    <Fragment key={network.ssid}>
                      <div
                        className="status-row settings-kernel settings-kernel-management-row"
                        data-wifi-network={network.ssid}
                        data-connected={network.connected ? "true" : "false"}
                        data-saved={network.saved ? "true" : "false"}
                        data-security={network.security}
                      >
                        <span className="wifi-network-meta">
                          <span className="settings-kernel-name">{network.ssid}</span>
                          <small className="nav-row-count">{network.caption}</small>
                        </span>
                        {network.canJoin ? (
                          <ActionButton
                            kind="secondary"
                            data-action="wifi-join"
                            aria-label={`Join ${network.ssid}`}
                            disabled={changesDisabled}
                            onClick={() => {
                              if (network.security === "password" && !network.saved) openPasswordForm(network.ssid)
                              else void join(network.ssid)
                            }}
                          >
                            {joiningThis ? "Joining…" : "Join"}
                          </ActionButton>
                        ) : null}
                        {network.connected || network.saved ? (
                          <ActionButton
                            kind="secondary"
                            data-action="wifi-details"
                            aria-label={`Details for ${network.ssid}`}
                            disabled={changesDisabled}
                            onClick={() => setDetailSsid(network.ssid)}
                          >
                            Details
                          </ActionButton>
                        ) : null}
                      </div>
                      {askingPassword ? (
                        <form
                          className="vault-unlock-form"
                          data-wifi-password-form={network.ssid}
                          data-has-alert={passwordError ? "true" : undefined}
                          onSubmit={event => { void submitPassword(event) }}
                        >
                          <label className="work-editor-field">
                            <span>{passwordTarget.update ? `New password for ${network.ssid}` : `Password for ${network.ssid}`}</span>
                            <TextField
                              ref={passwordInputRef}
                              type="password"
                              autoComplete="off"
                              disabled={changesDisabled}
                              data-wifi-password-input
                              data-autofocus
                              onChange={() => { if (passwordError) setPasswordError(null) }}
                            />
                          </label>
                          {vaultEntries.length > 0 && !passwordTarget.update ? (
                            <label className="work-editor-field">
                              <span>Or use a saved Vault password</span>
                              <SelectField
                                data-wifi-vault-entry
                                disabled={changesDisabled}
                                value={selectedEntry?.id ?? ""}
                                onChange={event => setSelectedId(event.currentTarget.value)}
                              >
                                <option value="">Type a password above</option>
                                {vaultEntries.map(entry => <option key={entry.id} value={entry.id}>{entry.name}</option>)}
                              </SelectField>
                            </label>
                          ) : null}
                          {passwordError ? <p className="workflow-settings-notice error" role="alert" data-wifi-password-error>{passwordError}</p> : null}
                          <footer className="dialog-actions">
                            <ActionButton
                              kind="secondary"
                              data-action="wifi-cancel-password"
                              disabled={changesDisabled}
                              onClick={closePasswordForm}
                            >
                              Cancel
                            </ActionButton>
                            <ActionButton kind="inverted"
                              type="submit"
                              data-action="wifi-submit-password"
                              disabled={changesDisabled}
                            >
                              Join
                            </ActionButton>
                          </footer>
                        </form>
                      ) : null}
                    </Fragment>
                  )
                })}
              </div>
            </>
          ) : null}
        </>
      )}

      {detailNetwork ? (
        <Overlay
          label={`${detailNetwork.ssid} details`}
          className="app-popup phone-machine-detail"
          layer="app-popup-layer"
          onClose={() => setDetailSsid(null)}
        >
          <div className="app-popup-body" data-wifi-detail-sheet={detailNetwork.ssid}>
            <dl className="wifi-detail-facts">
              <div><dt>Network</dt><dd>{detailNetwork.ssid}</dd></div>
              <div><dt>Status</dt><dd>{detailNetwork.connected ? "Connected" : "Saved"}</dd></div>
              <div><dt>Security</dt><dd>{securityLabel(detailNetwork.security)}</dd></div>
              <div><dt>Signal</dt><dd>{detailNetwork.strength > 0 ? `${detailNetwork.strength}%` : "Not known"}</dd></div>
            </dl>
            <footer className="dialog-actions">
              {detailNetwork.saved && detailNetwork.security === "password" ? (
                <ActionButton
                  kind="secondary"
                  data-action="wifi-update-password"
                  disabled={changesDisabled}
                  onClick={() => { openPasswordForm(detailNetwork.ssid, null, true) }}
                >
                  Update password
                </ActionButton>
              ) : null}
              {detailNetwork.saved ? (
                <ActionButton
                  kind="danger"
                  data-action="wifi-forget"
                  disabled={changesDisabled}
                  onClick={() => { setDetailSsid(null); setForgetTarget(detailNetwork) }}
                >
                  Forget network
                </ActionButton>
              ) : null}
            </footer>
          </div>
        </Overlay>
      ) : null}

      {chooseSsid !== null ? (
        <Overlay
          label={`Choose a Vault password for ${chooseSsid}`}
          className="app-popup work-editor-popup"
          layer="app-popup-layer"
          dismissible={false}
          onClose={() => setChooseSsid(null)}
        >
          <div className="app-popup-body" data-wifi-password-sheet={chooseSsid}>
            <form className="vault-unlock-form" onSubmit={event => {
              event.preventDefault()
              if (selectedEntry) void join(chooseSsid, { password_ref: selectedEntry.id })
            }}>
              <label className="work-editor-field">
                <span>Choose a Vault password for {chooseSsid} on {kernelName}</span>
                <SelectField
                  data-wifi-vault-entry
                  data-autofocus
                  value={selectedEntry?.id ?? ""}
                  onChange={event => setSelectedId(event.currentTarget.value)}
                >
                  <option value="">Choose an entry</option>
                  {vaultEntries.map(entry => <option key={entry.id} value={entry.id}>{entry.name}</option>)}
                </SelectField>
              </label>
              <footer className="dialog-actions">
                <ActionButton kind="secondary" data-action="wifi-cancel-password" onClick={() => setChooseSsid(null)}>
                  Cancel
                </ActionButton>
                <ActionButton kind="inverted" type="submit" data-action="wifi-submit-password" disabled={!selectedEntry || wifi.busy}>
                  Join
                </ActionButton>
              </footer>
            </form>
          </div>
        </Overlay>
      ) : null}

      {forgetTarget ? (
        <Overlay
          label={`Forget ${forgetTarget.ssid}`}
          className="app-popup"
          layer="app-popup-layer"
          dismissible={false}
          onClose={() => setForgetTarget(null)}
        >
          <div className="app-popup-body" data-wifi-forget-sheet={forgetTarget.ssid}>
            <p>Forget &ldquo;{forgetTarget.ssid}&rdquo;? {kernelName} will no longer join it automatically. The Vault entry stays saved.</p>
            <footer className="dialog-actions">
              <ActionButton
                kind="secondary"
                data-action="wifi-cancel-forget"
                disabled={changesDisabled}
                onClick={() => setForgetTarget(null)}
              >
                Cancel
              </ActionButton>
              <ActionButton
                kind="danger"
                data-solid="true"
                data-action="wifi-confirm-forget"
                disabled={changesDisabled}
                onClick={() => { void confirmForget() }}
              >
                Forget
              </ActionButton>
            </footer>
          </div>
        </Overlay>
      ) : null}
    </div>
  )
})
