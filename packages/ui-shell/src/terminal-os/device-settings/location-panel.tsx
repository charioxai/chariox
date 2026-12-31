// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { memo, useEffect, useState } from "react"
import { Switch } from "../../design-system/Switch.js"
import { ActionButton } from "../../design-system/ActionButton.js"
import { deviceLocationResource, type KernelId, type Navigator } from "@chariox/terminal-domain"
import { useAction } from "../data/use-action.js"
import { useDeviceFeed } from "../data/use-device-feed.js"
import { locationSaveFailed, usePhoneControls } from "../data/use-phone-status.js"
import "../press-styles.js"
import { loaderDelayMs } from "../programs/files/delayed-loading-mark.js"

const DelayedLocationWait = memo(function DelayedLocationWait() {
  const [late, setLate] = useState(false)
  useEffect(() => {
    const timer = setTimeout(() => setLate(true), loaderDelayMs)
    return () => clearTimeout(timer)
  }, [])
  return late ? <p role="status">Loading location settings…</p> : null
})

export function LocationPanel({ navigator, kernelId, unavailableReason }: {
  navigator: Navigator; kernelId: KernelId; unavailableReason: string | null
}) {
  const state = useDeviceFeed(navigator, kernelId, deviceLocationResource, "location")
  const controls = usePhoneControls(navigator, kernelId)
  const device = useAction("location.enabled", controls.location, {
    failureMessage: on => (on ? "Couldn’t turn on Location" : "Couldn’t turn off Location"),
  })
  const agents = useAction("location.allow-agents", controls.locationAgents, {
    failureMessage: allowed => (allowed ? "Couldn’t allow agents to use location" : "Couldn’t turn off agent location access"),
  })
  const stop = useAction("location.stop", controls.stopLocation, {
    failureMessage: "Couldn’t stop Location",
  })
  return <div className="settings-window" data-device-panel="location">
    <h2 className="settings-window-title" data-owner-view-row>Location</h2>
    {unavailableReason && <p role="status">Location receiver unavailable. {unavailableReason}</p>}
    {!state ? <DelayedLocationWait /> : <>
      <label className="status-row settings-kernel settings-row-wraps">
        <span className="kernel-choice-name"><span>Location</span>
          <small>Turning this off stops tracking and clears the last run.</small></span>
        <Switch className="device-switch" aria-label="Location" checked={state.enabled}
          disabled={device.busy} onChange={() => void device.run(!state.enabled)} />
      </label>
      <label className="status-row settings-kernel settings-row-wraps">
        <span className="kernel-choice-name"><span>Allow agents to use location</span>
          <small>When Location is on, all agents and Assistants can get a fix, start or stop tracking and read the last run. They may share results with their providers.</small></span>
        <Switch className="device-switch" aria-label="Allow agents to use location" checked={state.allow_agents}
          disabled={agents.busy} onChange={() => void agents.run(!state.allow_agents)} />
      </label>
      {state.in_use && <div className="status-row settings-kernel settings-row-wraps">
        <span className="kernel-choice-name" role="status">Location in use · {state.actor}
          <small>{state.tracking ? `Tracking every ${state.interval_s} s` : "Getting a fix…"}</small></span>
        <ActionButton kind="secondary" disabled={stop.busy} onClick={() => void stop.run()}>Stop</ActionButton>
      </div>}
      {state.issue && <p role="alert">{state.issue}</p>}
      {/* Either Off command saves both switches. Never replay a grant from a stale view. */}
      {locationSaveFailed(state.issue) && (!state.enabled || !state.allow_agents) && (
        <ActionButton kind="secondary" data-retry-off
          disabled={device.busy || agents.busy}
          onClick={() => void (state.enabled ? agents : device).run(false)}>
          {state.enabled ? "Keep agent access off" : "Keep Location off"}
        </ActionButton>
      )}
    </>}
  </div>
}
