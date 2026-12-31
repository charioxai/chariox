// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Lazy-loaded Phone Settings detail dispatcher (row 1041).
// Implements Debian / GNOME Mobile's 9 settings sections in Chariox patterns without adding bytes to the initial bundle.
// Wi-Fi pages (including join/password/details/forget) are owned by row 1040 (c#1051) and plugged in via `renderWifi`.
import { ActionButton } from "../../design-system/ActionButton.js"
import { memo, useRef, type ReactNode } from "react"
import type { DeviceArea, DeviceAvailability } from "@chariox/kernel-client/device"
import type { KernelId, Navigator } from "@chariox/terminal-domain"
import type { DeviceSettingsSection } from "@chariox/terminal-os-model"

import { areaStatusOf, type DeviceSettingsHost } from "../data/use-device-settings.js"
import { useCompact } from "../use-compact.js"
import { useFastTouchTap } from "../use-fast-touch-tap.js"
import { AboutPanel } from "./about-panel.js"
import { BluetoothPanel } from "./bluetooth-panel.js"
import { LocationPanel } from "./location-panel.js"
import { DisplayPanel } from "./display-panel.js"
import { MobilePanel } from "./mobile-panel.js"
import { PowerPanel } from "./power-panel.js"
import { SoundPanel } from "./sound-panel.js"
import "../press-styles.js"

const panelTitles: Readonly<Record<DeviceSettingsSection, string>> = {
  wifi: "Wi-Fi",
  mobile: "Mobile",
  bluetooth: "Bluetooth",
  sound: "Sound",
  display: "Display",
  power: "Battery",
  location: "Location",
  about: "About",
}

const sectionHardwareArea: Readonly<Partial<Record<DeviceSettingsSection, DeviceArea>>> = {
  wifi: "network",
  mobile: "modem",
  bluetooth: "bluetooth",
  sound: "sound",
  display: "display",
  power: "power",
  location: "location",
}

export type WifiPageSlotContext = {
  readonly navigator: Navigator
  readonly kernelId: KernelId
  readonly kernelName: string
  readonly availability: DeviceAvailability | null
  readonly refreshAreas: () => Promise<void>
}

const AreaUnavailable = memo(function AreaUnavailable({ title, reason, onRetry }: { readonly title: string; readonly reason: string; readonly onRetry: () => void }) {
  return (
    <div className="settings-window" data-device-area-unavailable>
      <h2 className="settings-window-title" data-owner-view-row>{title}</h2>
      <div className="status-row settings-kernel">
        <span className="settings-kernel-name">{reason}</span>
        <ActionButton kind="secondary" data-action="device-area-retry" onClick={onRetry}>Try again</ActionButton>
      </div>
    </div>
  )
})

const WifiServiceFallback = memo(function WifiServiceFallback({ availability, onRetry }: { readonly availability: DeviceAvailability | null; readonly onRetry: () => void }) {
  return (
    <div className="settings-window" data-device-panel="wifi" data-wifi-slot="row-1040">
      <h2 className="settings-window-title" data-owner-view-row>Wi-Fi</h2>
      <div className="status-row settings-kernel">
        <span className="kernel-choice-name">
          <span>{availability?.state === "available" ? `Wi-Fi (${availability.service})` : "Wi-Fi"}</span>
          <small>Wi-Fi pages are provided by the Wi-Fi settings module (row 1040).</small>
        </span>
        <ActionButton kind="secondary" data-action="device-area-retry" onClick={onRetry}>Refresh</ActionButton>
      </div>
    </div>
  )
})

export const DeviceSettingsPage = memo(function DeviceSettingsPage({
  section,
  navigator,
  host,
  renderWifi,
}: {
  readonly section: DeviceSettingsSection
  readonly navigator: Navigator
  readonly host: DeviceSettingsHost
  readonly renderWifi?: ((context: WifiPageSlotContext) => ReactNode) | undefined
}) {
  const root = useRef<HTMLDivElement>(null)
  const compact = useCompact()
  const selected = host.selected
  useFastTouchTap(root, compact && Boolean(selected), 'button:not(:disabled), [role="switch"]:not(:disabled), .device-switch-row > label', ".settings-view, .settings-window")
  if (!selected) return null

  const hardwareArea = sectionHardwareArea[section]
  const availability = hardwareArea ? areaStatusOf(host.areas, hardwareArea) : null
  const unavailableReason = hardwareArea && availability?.state === "absent" ? availability.reason : null

  return (
    <div ref={root} data-device-settings-root data-device-kernel={selected.id}>
      {section === "wifi" ? (
        renderWifi
          ? renderWifi({ navigator, kernelId: selected.id, kernelName: selected.name, availability, refreshAreas: host.refreshAreas })
          : unavailableReason !== null
            ? <AreaUnavailable title={panelTitles.wifi} reason={unavailableReason} onRetry={() => { void host.refreshAreas() }} />
            : <WifiServiceFallback availability={availability} onRetry={() => { void host.refreshAreas() }} />
      ) : section === "location" ? (
        <LocationPanel key={selected.id} navigator={navigator} kernelId={selected.id} unavailableReason={unavailableReason} />
      ) : unavailableReason !== null ? (
        <AreaUnavailable title={panelTitles[section]} reason={unavailableReason} onRetry={() => { void host.refreshAreas() }} />
      ) : section === "mobile" ? (
        <MobilePanel key={selected.id} navigator={navigator} kernelId={selected.id} host={host} />
      ) : section === "bluetooth" ? (
        <BluetoothPanel key={selected.id} navigator={navigator} kernelId={selected.id} host={host} />
      ) : section === "sound" ? (
        <SoundPanel key={selected.id} navigator={navigator} kernelId={selected.id} host={host} />
      ) : section === "display" ? (
        <DisplayPanel key={selected.id} navigator={navigator} kernelId={selected.id} host={host} />
      ) : section === "power" ? (
        <PowerPanel key={selected.id} navigator={navigator} kernelId={selected.id} />
      ) : (
        <AboutPanel kernel={selected} />
      )}
    </div>
  )
})
