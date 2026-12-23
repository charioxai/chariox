// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { memo } from "react"
import type { CameraState } from "@chariox/kernel-client/device"
import type { KernelId, Navigator } from "@chariox/terminal-domain"
import { useDeviceCamera } from "./data/use-device-feed.js"

/** Human-readable label for the visible camera in-use indicator (never exposes raw IDs). */
export function cameraIndicatorLabel(camera: CameraState | null | undefined): string | null {
  if (!camera?.active.in_use) return null
  const actor = camera.active.actor
  if (actor && actor.startsWith("agent:")) {
    const name = actor.slice("agent:".length).trim()
    return name ? `${name} using Camera` : "Agent using Camera"
  }
  if (actor === "agent") return "Agent using Camera"
  if (camera.active.recording) return "Camera recording"
  return "Camera in use"
}

export const CameraInUsePill = memo(function CameraInUsePill({
  navigator,
  kernelId,
  compact = false,
}: {
  readonly navigator: Navigator
  readonly kernelId: KernelId | null
  readonly compact?: boolean
}) {
  const camera = useDeviceCamera(navigator, kernelId)
  const label = cameraIndicatorLabel(camera)
  if (!label) return null
  if (compact) {
    return (
      <span
        className="camera-in-use-pill compact"
        data-camera-indicator="active"
        role="status"
        aria-live="polite"
        aria-label={label}
        title={label}
      >
        <span className="camera-in-use-dot" aria-hidden="true" />
        <svg className="camera-in-use-icon" viewBox="0 0 16 16" width="12" height="12" aria-hidden="true">
          <path d="M2.5 5.25A1.75 1.75 0 0 1 4.25 3.5h1.1l.7-1.1c.2-.3.53-.48.9-.48h2.1c.37 0 .7.18.9.48l.7 1.1h1.1a1.75 1.75 0 0 1 1.75 1.75v6A1.75 1.75 0 0 1 11.75 13h-7.5a1.75 1.75 0 0 1-1.75-1.75v-6Z" fill="none" stroke="currentColor" strokeWidth="1.35" strokeLinejoin="round" />
          <circle cx="8" cy="8.2" r="2.2" fill="none" stroke="currentColor" strokeWidth="1.35" />
        </svg>
      </span>
    )
  }
  return (
    <span
      className="camera-in-use-pill"
      data-camera-indicator="active"
      role="status"
      aria-live="polite"
      aria-label={label}
    >
      <span className="camera-in-use-dot" aria-hidden="true" />
      <span className="camera-in-use-text">{label}</span>
    </span>
  )
})
