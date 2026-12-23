// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Phone Settings > Bluetooth (GNOME Mobile structure in Chariox patterns, row 1041).
import { memo, useState } from "react"
import type { BluetoothDevice } from "@chariox/kernel-client/device"
import type { KernelId, Navigator } from "@chariox/terminal-domain"

import { useBluetoothArea, type DeviceSettingsHost } from "../data/use-device-settings.js"
import { Overlay } from "../overlay.js"
import { useApplyDeviceSettingToAll } from "./use-apply-device-setting.js"

function deviceKindLabel(kind: BluetoothDevice["kind"]): string {
  switch (kind) {
    case "audio": return "Audio"
    case "keyboard": return "Keyboard"
    case "pointer": return "Pointer"
    case "phone": return "Phone"
    case "computer": return "Computer"
    case "other": return "Device"
  }
}

function deviceCaption(device: BluetoothDevice): string {
  const parts = [deviceKindLabel(device.kind)]
  if (device.connected) parts.push("Connected")
  else if (device.paired) parts.push("Paired")
  else parts.push("Not paired")
  if (device.battery_percent !== undefined) parts.push(`${device.battery_percent}%`)
  return parts.join(" · ")
}

export const BluetoothPanel = memo(function BluetoothPanel({
  navigator,
  kernelId,
  host,
}: {
  readonly navigator: Navigator
  readonly kernelId: KernelId
  readonly host?: DeviceSettingsHost | undefined
}) {
  const bt = useBluetoothArea(navigator, kernelId, true)
  const [forgetting, setForgetting] = useState<BluetoothDevice | null>(null)
  const [changedEnabled, setChangedEnabled] = useState<boolean | undefined>(undefined)
  const applyAll = useApplyDeviceSettingToAll({ host, area: "bluetooth", setting: "Bluetooth", write: (kernelId, device) => device.bluetooth.setEnabled(kernelId, changedEnabled ?? false) })
  const state = bt.data

  const confirmForget = async () => {
    if (!forgetting) return
    const result = await bt.forget(forgetting.address)
    if (result.ok) setForgetting(null)
  }

  return (
    <div className="settings-window" data-device-panel="bluetooth">
      <h2 className="settings-window-title" data-owner-view-row>Bluetooth</h2>
      {!state ? (
        <div className="status-row settings-kernel">
          <span className="settings-kernel-name">Loading Bluetooth state…</span>
          <button type="button" className="button-secondary" data-action="bluetooth-refresh" disabled={bt.busy} onClick={() => { void bt.refresh() }}>Try again</button>
        </div>
      ) : (
        <>
          <div className="device-setting-row">
            <div className="notification-exit-switch device-switch-row">
              <label htmlFor="device-bluetooth-enabled">
                <span className="settings-kernel-name">Bluetooth</span>
                <input
                  id="device-bluetooth-enabled"
                  type="checkbox"
                  role="switch"
                  className="device-switch"
                  checked={state.enabled}
                  disabled={bt.busy}
                  onChange={event => {
                    const next = event.currentTarget.checked
                    setChangedEnabled(next)
                    applyAll.offer()
                    void bt.setEnabled(next)
                  }}
                />
              </label>
            </div>
            {applyAll.control}
          </div>
          {state.enabled ? (
            <>
              <small className="nav-row-count" data-bluetooth-discovery={state.discovering ? "on" : "off"}>
                {state.discovering ? "Searching for nearby devices…" : "Bluetooth is on."}
              </small>
              <div className="settings-kernels" aria-label="Bluetooth devices">
                {state.devices.length === 0 ? (
                  <small className="nav-row-count" data-empty-bluetooth>No Bluetooth devices found.</small>
                ) : state.devices.map(device => (
                  <div key={device.address} className="status-row settings-kernel settings-kernel-management-row" data-bluetooth-device={device.address}>
                    <span className="kernel-choice-name">
                      <span>{device.name}</span>
                      <small>{deviceCaption(device)}</small>
                    </span>
                    <div className="device-settings-row-actions">
                      {!device.paired ? (
                        <button type="button" className="button-secondary" data-action="bluetooth-pair" disabled={bt.busy} onClick={() => { void bt.pair(device.address) }}>Pair</button>
                      ) : device.connected ? (
                        <button type="button" className="button-secondary" data-action="bluetooth-disconnect" disabled={bt.busy} onClick={() => { void bt.disconnect(device.address) }}>Disconnect</button>
                      ) : (
                        <button type="button" className="button-secondary" data-action="bluetooth-connect" disabled={bt.busy} onClick={() => { void bt.connect(device.address) }}>Connect</button>
                      )}
                      {device.paired ? (
                        <button type="button" className="button-secondary" data-action="bluetooth-forget" disabled={bt.busy} onClick={() => setForgetting(device)}>Forget</button>
                      ) : null}
                    </div>
                  </div>
                ))}
              </div>
            </>
          ) : (
            <small className="nav-row-count" data-bluetooth-off>Turn on Bluetooth to connect to nearby devices.</small>
          )}
        </>
      )}

      {forgetting ? (
        <Overlay label={`Forget ${forgetting.name}`} className="app-popup" layer="app-popup-layer" dismissible={false} onClose={() => setForgetting(null)}>
          <div className="app-popup-body" data-bluetooth-forget-sheet>
            <p>Forget &ldquo;{forgetting.name}&rdquo;? You will need to pair it again to reconnect.</p>
            <footer className="dialog-actions">
              <button type="button" className="button-secondary" data-action="bluetooth-cancel-forget" disabled={bt.busy} onClick={() => setForgetting(null)}>Cancel</button>
              <button type="button" className="button-danger" data-solid="true" data-action="bluetooth-confirm-forget" disabled={bt.busy} onClick={() => { void confirmForget() }}>Forget</button>
            </footer>
          </div>
        </Overlay>
      ) : null}
    </div>
  )
})
