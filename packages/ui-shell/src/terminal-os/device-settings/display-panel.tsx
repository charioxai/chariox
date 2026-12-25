// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Phone Settings > Display (GNOME Mobile structure in Chariox patterns, row 1041).
// Brightness is an inline slider; per-row "Apply to all machines" appears right after changing it.
import { Slider } from "../../design-system/Slider.js"
import { ActionButton } from "../../design-system/ActionButton.js"
import { memo, useEffect, useRef, useState } from "react"
import type { KernelId, Navigator } from "@chariox/terminal-domain"

import { useDisplayArea, type DeviceSettingsHost } from "../data/use-device-settings.js"
import { useApplyDeviceSettingToAll } from "./use-apply-device-setting.js"

export const DisplayPanel = memo(function DisplayPanel({
  navigator,
  kernelId,
  host,
}: {
  readonly navigator: Navigator
  readonly kernelId: KernelId
  readonly host?: DeviceSettingsHost | undefined
}) {
  const display = useDisplayArea(navigator, kernelId, true)
  const state = display.data
  const [draft, setDraft] = useState<number | null>(null)
  const [changedBrightness, setChangedBrightness] = useState<number | undefined>(undefined)
  const applyAll = useApplyDeviceSettingToAll({ host, area: "display", setting: "brightness", write: (kernelId, device) => device.display.setBrightness(kernelId, changedBrightness ?? 0) })
  const dragging = useRef(false)

  useEffect(() => {
    if (!dragging.current) setDraft(null)
  }, [state?.brightness_percent])

  const shown = draft ?? state?.brightness_percent ?? 0
  const applyBrightness = async (next: number) => {
    setChangedBrightness(next)
    applyAll.offer()
    const result = await display.setBrightness(next)
    if (!result.ok) setDraft(null)
  }
  const commit = (next: number) => {
    dragging.current = false
    setDraft(null)
    if (state && next !== state.brightness_percent) void applyBrightness(next)
  }

  return (
    <div className="settings-window" data-device-panel="display">
      <h2 className="settings-window-title" data-owner-view-row>Display</h2>
      {!state ? (
        <div className="status-row settings-kernel">
          <span className="settings-kernel-name">Loading display state…</span>
          <ActionButton kind="secondary" data-action="display-refresh" disabled={display.busy} onClick={() => { void display.refresh() }}>Try again</ActionButton>
        </div>
      ) : (
        <div className="device-slider-row">
          <div className="device-slider-head">
            <label htmlFor="device-display-brightness" className="settings-kernel-name">Screen brightness</label>
            <span className="device-slider-value" data-slider-value>{shown}%</span>
          </div>
          <Slider
            id="device-display-brightness"
            className="device-slider"
            min={1}
            max={100}
            step={1}
            value={shown}
            disabled={display.busy}
            aria-label="Screen brightness"
            aria-valuetext={`${shown}%`}
            onPointerDown={() => { dragging.current = true }}
            onPointerUp={event => commit(Number(event.currentTarget.value))}
            onPointerCancel={() => { dragging.current = false; setDraft(null) }}
            onChange={event => {
              const next = Number(event.currentTarget.value)
              setDraft(next)
              if (!dragging.current) void applyBrightness(next)
            }}
          />
          {applyAll.control}
        </div>
      )}
    </div>
  )
})
