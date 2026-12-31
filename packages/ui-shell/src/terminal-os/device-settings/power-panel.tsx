// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Settings > Battery (GNOME Mobile structure in Chariox patterns, row 1041).
import { memo, useEffect, useState } from "react"
import type { PowerState } from "@chariox/kernel-client/device"
import type { KernelId, Navigator } from "@chariox/terminal-domain"

import { usePowerArea } from "../data/use-device-settings.js"
import { loaderDelayMs } from "../programs/files/delayed-loading-mark.js"
import { SettingsRow } from "../settings-row.js"
import "../press-styles.js"

const DelayedPowerWait = memo(function DelayedPowerWait() {
  const [late, setLate] = useState(false)
  useEffect(() => {
    const timer = setTimeout(() => setLate(true), loaderDelayMs)
    return () => clearTimeout(timer)
  }, [])
  if (!late) return null
  return (
    <SettingsRow
      data-readout
      label="Loading battery state…"
    />
  )
})

function formatDuration(seconds: number): string {
  if (seconds < 60) return "less than a minute"
  const totalMinutes = Math.round(seconds / 60)
  const hours = Math.floor(totalMinutes / 60)
  const minutes = totalMinutes % 60
  if (hours === 0) return `${minutes} min`
  if (minutes === 0) return `${hours} hr`
  return `${hours} hr ${minutes} min`
}

function batteryStateLabel(state: PowerState): string {
  switch (state.state) {
    case "charging":
      return state.seconds_to_full !== undefined ? `Charging · ${formatDuration(state.seconds_to_full)} until full` : "Charging"
    case "discharging":
      return state.seconds_to_empty !== undefined ? `Discharging · ${formatDuration(state.seconds_to_empty)} remaining` : "Discharging"
    case "full":
      return "Full"
    case "not_charging":
      return "Not charging"
    case "unknown":
      return "Unknown"
  }
}

function warningText(warning: PowerState["warning"]): string | null {
  switch (warning) {
    case "none": return null
    case "low": return "Battery is low."
    case "critical": return "Battery is critically low. Plug in soon."
    case "shutdown_imminent": return "Battery is nearly empty. The device may shut down soon."
  }
}

function notChargingReason(state: PowerState): { readonly code: string; readonly text: string } | null {
  if (!state.on_external_power || (state.state !== "not_charging" && state.state !== "discharging")) return null
  switch (state.not_charging_reason) {
    case "thermal":
      return { code: "thermal", text: "Paused because the battery is too warm or too cold to charge safely. Charging resumes once temperature returns to normal." }
    case "charge_limit":
      return { code: "charge_limit", text: "Paused because the battery reached its charge limit." }
    case "paused":
      return { code: "paused", text: "Charging is paused." }
    case "weak_charger":
      return { code: "weak_charger", text: "Plugged in, but this USB source does not supply enough power. Use a higher-power charger." }
    case "full":
      return { code: "full", text: "Battery is full and holding charge on external power." }
    // The kernel names a cause whenever the battery drains on external power; without one there is only this to say.
    case undefined:
      return state.state === "not_charging"
        ? { code: "unknown", text: "Plugged in, not charging. Charging may be paused due to heat, a charge limit, or a weak USB source." }
        : null
  }
}

export const PowerPanel = memo(function PowerPanel({ navigator, kernelId }: { readonly navigator: Navigator; readonly kernelId: KernelId }) {
  const power = usePowerArea(navigator, kernelId, true)
  const state = power.data
  const warning = state ? warningText(state.warning) : null
  const reason = state ? notChargingReason(state) : null

  return (
    <div className="settings-window" data-device-panel="power">
      <h2 className="settings-window-title" data-owner-view-row>Battery</h2>
      {!state ? (
        power.absent ? (
          <div className="status-row settings-kernel settings-row-wraps" role="status" data-readout data-power-absent="true">
            <span>{power.absentReason || "This machine has no battery."}</span>
          </div>
        ) : power.unavailable ? (
          <div className="status-row settings-kernel settings-row-wraps" role="status" data-readout data-power-read-error>
            <span>Battery state isn’t available right now.</span>
            <button type="button" className="button-secondary" data-action="power-refresh" disabled={power.busy} onClick={() => { void power.refresh() }}>Try again</button>
          </div>
        ) : (
          <DelayedPowerWait />
        )
      ) : (
        <div className="settings-kernels" aria-label="Battery status">
          {warning ? <SettingsRow data-readout label={warning} data-power-warning={state.warning} /> : null}
          {state.battery_saving === undefined ? null : <label className="status-row settings-kernel settings-row-wraps" data-settings-row="Battery saving">
            <span className="kernel-choice-name">
              <span>Battery saving</span>
              <small>Simpler movement on the screen, so the battery lasts longer. Goes off by itself at 80% while charging.</small>
            </span>
            <input type="checkbox" className="device-switch" role="switch" aria-label="Battery saving" checked={state.battery_saving} disabled={power.busy}
              onChange={event => { void power.setBatterySaving(event.target.checked) }} />
          </label>}
          <SettingsRow data-readout label="Charge" value={`${state.battery_percent}%`} />
          <SettingsRow data-readout label="State" className="settings-row-wraps" value={batteryStateLabel(state)} />
          {reason ? <small className="nav-row-count device-settings-note" role="status" data-power-not-charging-reason={reason.code}>{reason.text}</small> : null}
          <SettingsRow data-readout label="Power source" value={state.on_external_power ? "External power" : "Battery"} />
        </div>
      )}
    </div>
  )
})
