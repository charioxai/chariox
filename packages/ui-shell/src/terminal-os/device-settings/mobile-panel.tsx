// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Phone Settings > Mobile (GNOME Mobile structure in Chariox patterns, row 1041).
// SIM lock belongs strictly here (never on Lock); unavailable data controls state why in one muted line.
import { Switch } from "../../design-system/Switch.js"
import { ActionButton } from "../../design-system/ActionButton.js"
import { memo, useState } from "react"
import type { MobileState } from "@chariox/kernel-client/device"
import type { KernelId, Navigator } from "@chariox/terminal-domain"

import { carrierDisplayName, useMobileArea, type DeviceSettingsHost } from "../data/use-device-settings.js"
import { SettingsRow } from "../settings-row.js"
import { DelayedDeviceWait } from "./delayed-device-wait.js"
import { useApplyDeviceSettingToAll } from "./use-apply-device-setting.js"
import { SimUnlockSheet, simTriesLabel } from "../sim-unlock-sheet.js"
import "../press-styles.js"

function registrationLabel(state: MobileState): string {
  const parts: string[] = []
  if (state.access_technology) parts.push(state.access_technology.toUpperCase())
  switch (state.registration) {
    case "home": parts.push("Home"); break
    case "roaming": parts.push("Roaming"); break
    case "searching": parts.push("Searching"); break
    case "denied": parts.push("Denied"); break
    case "none": parts.push("Not registered"); break
  }
  return parts.join(" · ")
}

function simLabel(sim: MobileState["sim"]): string {
  switch (sim.state) {
    case "ready": return "Ready"
    case "missing": return "No SIM"
    case "carrier_locked": return "Carrier locked"
    case "pin_required": return sim.retries_left !== undefined ? `PIN required (${simTriesLabel(sim.retries_left)})` : "PIN required"
    case "puk_required": return sim.retries_left !== undefined ? `PUK required (${simTriesLabel(sim.retries_left)})` : "PUK required"
  }
}

function dataUnavailableReason(sim: MobileState["sim"]): string {
  switch (sim.state) {
    case "pin_required": return "Mobile data and roaming are available after unlocking the SIM."
    case "puk_required": return "Mobile data and roaming are available after unlocking the SIM with its PUK."
    case "carrier_locked": return "Mobile data and roaming are unavailable because the SIM is carrier locked."
    case "missing": return "Insert a SIM card to use mobile data and roaming."
    case "ready": return ""
  }
}

export const MobilePanel = memo(function MobilePanel({
  navigator,
  kernelId,
  host,
}: {
  readonly navigator: Navigator
  readonly kernelId: KernelId
  readonly host?: DeviceSettingsHost | undefined
}) {
  const mobile = useMobileArea(navigator, kernelId, true)
  const [unlocking, setUnlocking] = useState(false)
  const [changedData, setChangedData] = useState(false)
  const [changedRoaming, setChangedRoaming] = useState(false)
  const applyData = useApplyDeviceSettingToAll({ host, area: "modem", setting: "mobile data", write: (kernelId, device) => device.mobile.setDataEnabled(kernelId, changedData) })
  const applyRoaming = useApplyDeviceSettingToAll({ host, area: "modem", setting: "data roaming", write: (kernelId, device) => device.mobile.setDataRoaming(kernelId, changedRoaming) })

  const state = mobile.data
  const simReady = state?.sim.state === "ready"
  const lockedSim = state && (state.sim.state === "pin_required" || state.sim.state === "puk_required") ? state.sim : null

  return (
    <div className="settings-window" data-device-panel="mobile">
      <h2 className="settings-window-title" data-owner-view-row>Mobile</h2>
      {!state ? (
        mobile.absent ? (
          <div className="status-row settings-kernel settings-kernel-management-row" role="status" data-mobile-absent="true">
            <span>{mobile.absentReason || "This machine has no mobile modem."}</span>
          </div>
        ) : mobile.unavailable ? (
          <div className="status-row settings-kernel settings-kernel-management-row" role="status">
            <span>Mobile service isn't available on this machine.</span>
            <ActionButton kind="secondary" data-action="mobile-refresh" disabled={mobile.busy} onClick={() => { void mobile.refresh() }}>Try again</ActionButton>
          </div>
        ) : (
          <DelayedDeviceWait label="Checking mobile service…" />
        )
      ) : (
        <>
          <div className="settings-kernels" aria-label="Mobile network status">
            {state.sim.state === "pin_required" ? (
              <SettingsRow
                label="SIM PIN required"
                detail={state.sim.retries_left !== undefined ? `${simTriesLabel(state.sim.retries_left)}` : "Enter your SIM PIN to connect to the cellular network."}
                action={<ActionButton kind="inverted" data-action="mobile-unlock-sim" onClick={() => setUnlocking(true)}>Unlock SIM</ActionButton>}
                data-sim-status="pin_required"
              />
            ) : state.sim.state === "puk_required" ? (
              <SettingsRow
                label="SIM PUK required"
                detail={state.sim.retries_left === 0
                  ? "0 tries left. Contact your carrier for a replacement SIM."
                  : state.sim.retries_left !== undefined
                    ? `${simTriesLabel(state.sim.retries_left)}. Enter the PUK from your carrier and a new PIN.`
                    : "Enter the PUK from your carrier and a new PIN."}
                action={state.sim.retries_left === 0
                  ? undefined
                  : <ActionButton kind="inverted" data-action="mobile-unlock-puk" onClick={() => setUnlocking(true)}>Unlock with PUK</ActionButton>}
                data-sim-status="puk_required"
              />
            ) : state.sim.state === "carrier_locked" ? (
              <SettingsRow label="SIM is locked to another carrier." data-sim-status="carrier_locked" />
            ) : state.sim.state === "missing" ? (
              <SettingsRow label="No SIM card inserted." data-sim-status="missing" />
            ) : null}

            {simReady ? (
              <SettingsRow
                label="My number"
                value={state.own_number ? <bdi dir="ltr">{state.own_number}</bdi> : undefined}
                detail={state.own_number ? undefined : "Your carrier hasn’t provided a number for this SIM."}
              />
            ) : null}
            <SettingsRow label="Carrier" value={carrierDisplayName(state.operator) ?? "No carrier"} />
            <SettingsRow label="Network" value={registrationLabel(state)} />
            <SettingsRow label="Signal" value={`${state.signal_percent}%`} />
            {simReady ? <SettingsRow label="SIM" value={simLabel(state.sim)} /> : null}
          </div>

          {simReady ? (
            <div className="settings-kernels">
              <div className="device-setting-row">
                <div className="notification-exit-switch device-switch-row">
                  <label htmlFor="device-mobile-data">
                    <span className="settings-kernel-name">Mobile data</span>
                    <Switch
                      id="device-mobile-data"
                      className="device-switch"
                      checked={state.data_enabled}
                      disabled={mobile.busy}
                      onChange={event => {
                        const next = event.currentTarget.checked
                        setChangedData(next)
                        applyData.offer()
                        void mobile.setDataEnabled(next)
                      }}
                    />
                  </label>
                </div>
                {applyData.control}
              </div>
              <div className="device-setting-row">
                <div className="notification-exit-switch device-switch-row">
                  <label htmlFor="device-mobile-roaming">
                    <span className="settings-kernel-name">Data roaming</span>
                    <Switch
                      id="device-mobile-roaming"
                      className="device-switch"
                      checked={state.data_roaming_allowed}
                      disabled={mobile.busy}
                      onChange={event => {
                        const next = event.currentTarget.checked
                        setChangedRoaming(next)
                        applyRoaming.offer()
                        void mobile.setDataRoaming(next)
                      }}
                    />
                  </label>
                </div>
                {applyRoaming.control}
              </div>
            </div>
          ) : (
            <small className="nav-row-count device-settings-note" data-mobile-data-unavailable>{dataUnavailableReason(state.sim)}</small>
          )}
        </>
      )}

      {unlocking && lockedSim ? (
        <SimUnlockSheet
          sim={lockedSim}
          busy={mobile.busy}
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
          onClose={() => setUnlocking(false)}
        />
      ) : null}
    </div>
  )
})
