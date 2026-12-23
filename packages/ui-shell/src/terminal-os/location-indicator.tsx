// SPDX-License-Identifier: AGPL-3.0-only
import { IconMapPin } from "@tabler/icons-react"
import { deviceAreasResource, deviceLocationResource, type KernelId, type Navigator } from "@chariox/terminal-domain"
import type { LocationState } from "@chariox/kernel-client/device"
import { useDeviceFeed } from "./data/use-device-feed.js"

export function LocationIndicator({ state, compact }: { state: LocationState | null; compact?: boolean }) {
  if (!state?.in_use) return null
  const label = state.actor ? `Location in use · ${state.actor}` : "Location in use"
  return <span className={compact ? "camera-in-use-pill compact" : "camera-in-use-pill"} role="status"
    data-location-indicator="active" aria-label={label} title={label}>
    <IconMapPin size={compact ? 14 : 16} aria-hidden />
    {!compact && <span className="camera-in-use-text">{label}</span>}
  </span>
}

export function LocationInUsePill({ navigator, kernelId, compact = false }: {
  navigator: Navigator; kernelId: KernelId | null; compact?: boolean
}) {
  const areas = useDeviceFeed(navigator, kernelId, deviceAreasResource)
  const source = areas?.some(row => row.area === "location") ? kernelId : null
  const state = useDeviceFeed(navigator, source, deviceLocationResource, "location")
  return <LocationIndicator state={state} compact={compact} />
}
