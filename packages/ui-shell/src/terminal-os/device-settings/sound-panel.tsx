// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Phone Settings > Sound (GNOME Mobile structure in Chariox patterns, row 1041).
// Volume is an inline slider; Mute is a switch named "Mute"; single/missing devices state why plainly.
// Per-setting "Apply to all machines" appears ONLY on a Volume or Mute row right after changing it
// (never on Output/Input device pickers, which are hardware-specific).
import { Switch } from "../../design-system/Switch.js"
import { Slider } from "../../design-system/Slider.js"
import { ActionButton } from "../../design-system/ActionButton.js"
import { memo, useEffect, useRef, useState, type ReactNode } from "react"
import type { RingerState, SoundDevice, SoundTarget } from "@chariox/kernel-client/device"
import type { KernelId, Navigator } from "@chariox/terminal-domain"

import { ChoiceRow } from "../choice-row.js"
import { useSoundArea, type DeviceMutationResult, type DeviceSettingsHost } from "../data/use-device-settings.js"
import { SettingsRow } from "../settings-row.js"
import { DelayedDeviceWait } from "./delayed-device-wait.js"
import { useApplyDeviceSettingToAll } from "./use-apply-device-setting.js"
import "../press-styles.js"

const VolumeSlider = memo(function VolumeSlider({
  id,
  label,
  value,
  disabled,
  onCommit,
  after,
}: {
  readonly id: string
  readonly label: string
  readonly value: number
  readonly disabled: boolean
  readonly onCommit: (percent: number) => Promise<DeviceMutationResult>
  readonly after?: ReactNode
}) {
  const [draft, setDraft] = useState<number | null>(null)
  const dragging = useRef(false)

  useEffect(() => {
    if (!dragging.current) setDraft(null)
  }, [value])

  const shown = draft ?? value
  const commitVolume = async (next: number) => {
    const result = await onCommit(next)
    if (!result.ok) setDraft(null)
  }
  const commit = (next: number) => {
    dragging.current = false
    setDraft(null)
    if (next !== value) void commitVolume(next)
  }

  return (
    <div className="device-slider-row">
      <div className="device-slider-head">
        <label htmlFor={id} className="settings-kernel-name">{label}</label>
        <span className="device-slider-value" data-slider-value>{shown}%</span>
      </div>
      <Slider
        id={id}
        className="device-slider"
        min={0}
        max={100}
        step={1}
        value={shown}
        disabled={disabled}
        aria-label={label}
        aria-valuetext={`${shown}%`}
        onPointerDown={() => { dragging.current = true }}
        onPointerUp={event => commit(Number(event.currentTarget.value))}
        onPointerCancel={() => { dragging.current = false; setDraft(null) }}
        onChange={event => {
          const next = Number(event.currentTarget.value)
          setDraft(next)
          if (!dragging.current) void commitVolume(next)
        }}
      />
      {after}
    </div>
  )
})

const SoundGroup = memo(function SoundGroup({
  title,
  target,
  devices,
  busy,
  onDevice,
  onVolume,
  onMute,
  volumeApplyAll,
  muteApplyAll,
}: {
  readonly title: string
  readonly target: SoundTarget
  readonly devices: readonly SoundDevice[]
  readonly busy: boolean
  readonly onDevice: (id: number) => void
  readonly onVolume: (percent: number) => Promise<DeviceMutationResult>
  readonly onMute: (muted: boolean) => void
  readonly volumeApplyAll: ReactNode
  readonly muteApplyAll: ReactNode
}) {
  const active = devices.find(device => device.default) ?? devices[0] ?? null
  const sliderId = `device-sound-${target}-volume`
  const muteId = `device-sound-${target}-mute`

  return (
    <>
      <h3 className="choice-section-label device-settings-section">{title}</h3>
      <div className="settings-kernels" data-sound-group={target}>
        {!active ? (
          <small className="nav-row-count" data-sound-empty={target}>
            No {target} device connected.
          </small>
        ) : (
          <>
            {devices.length > 1 ? (
              <ChoiceRow
                label={`${title} device`}
                value={String(active.id)}
                options={devices.map(device => ({ value: String(device.id), label: device.name }))}
                disabled={busy}
                change={choice => onDevice(Number(choice))}
              />
            ) : (
              <SettingsRow
                label={active.name}
                detail={`Only one ${target} device is available.`}
                data-sound-single-device={target}
              />
            )}

            <VolumeSlider
              id={sliderId}
              label="Volume"
              value={active.volume_percent}
              disabled={busy}
              onCommit={onVolume}
              after={volumeApplyAll}
            />

            <div className="device-setting-row" data-sound-mute-row={target}>
              <div className="notification-exit-switch device-switch-row">
                <label htmlFor={muteId}>
                  <span className="settings-kernel-name">Mute</span>
                  <Switch
                    id={muteId}
                    className="device-switch"
                    checked={active.muted}
                    disabled={busy}
                    aria-label={`Mute ${title.toLowerCase()}`}
                    onChange={event => onMute(event.currentTarget.checked)}
                  />
                </label>
              </div>
              {muteApplyAll}
            </div>
          </>
        )}
      </div>
    </>
  )
})

const RingerGroup = memo(function RingerGroup({
  ringer,
  vibration,
  vibrationError,
  busy,
  onVolume,
  onMute,
  onVibration,
  volumeApplyAll,
  muteApplyAll,
}: {
  readonly ringer?: RingerState | undefined
  readonly vibration?: boolean | undefined
  readonly vibrationError?: string | undefined
  readonly busy: boolean
  readonly onVolume: (percent: number) => Promise<DeviceMutationResult>
  readonly onMute: (muted: boolean) => void
  readonly onVibration: (enabled: boolean) => void
  readonly volumeApplyAll: ReactNode
  readonly muteApplyAll: ReactNode
}) {
  const sliderId = "device-sound-ringer-volume"
  const muteId = "device-sound-ringer-mute"
  const vibrationId = "device-sound-vibration"

  return (
    <>
      <h3 className="choice-section-label device-settings-section">Ringer and alerts</h3>
      <div className="settings-kernels" data-sound-group="ringer">
        {ringer ? (
          <>
            <VolumeSlider
              id={sliderId}
              label="Volume"
              value={ringer.volume_percent}
              disabled={busy}
              onCommit={onVolume}
              after={volumeApplyAll}
            />

            <div className="device-setting-row" data-sound-mute-row="ringer">
              <div className="notification-exit-switch device-switch-row">
                <label htmlFor={muteId}>
                  <span className="settings-kernel-name">Mute</span>
                  <Switch
                    id={muteId}
                    className="device-switch"
                    checked={ringer.muted}
                    disabled={busy}
                    aria-label="Mute ringer and alerts"
                    onChange={event => onMute(event.currentTarget.checked)}
                  />
                </label>
              </div>
              {muteApplyAll}
            </div>
          </>
        ) : null}

        {typeof vibration === "boolean" ? (
          <div className="device-setting-row" data-sound-vibration-row>
            <div className="notification-exit-switch device-switch-row">
              <label htmlFor={vibrationId}>
                <span className="settings-kernel-name">Vibration</span>
                <Switch
                  id={vibrationId}
                  className="device-switch"
                  checked={vibration}
                  disabled={busy}
                  aria-label="Vibration"
                  onChange={event => onVibration(event.currentTarget.checked)}
                />
              </label>
            </div>
          </div>
        ) : vibrationError ? (
          <div className="device-setting-row" data-sound-vibration-row data-sound-vibration-error>
            <div className="notification-exit-switch device-switch-row">
              <span className="settings-kernel-name">Vibration</span>
              <small className="nav-row-count">{vibrationError}</small>
            </div>
          </div>
        ) : null}
      </div>
    </>
  )
})

export const SoundPanel = memo(function SoundPanel({
  navigator,
  kernelId,
  host,
}: {
  readonly navigator: Navigator
  readonly kernelId: KernelId
  readonly host?: DeviceSettingsHost | undefined
}) {
  const sound = useSoundArea(navigator, kernelId, true)
  const state = sound.data
  // What each row was last set to; the shared action sends that value to the other machines.
  const levels = useRef({ output: 0, input: 0, ringer: 0 })
  const mutes = useRef({ output: false, input: false, ringer: false })
  const applyOutputVolume = useApplyDeviceSettingToAll({ host, area: "sound", setting: "volume", write: (kernelId, device) => device.sound.setVolume(kernelId, "output", levels.current.output) })
  const applyInputVolume = useApplyDeviceSettingToAll({ host, area: "sound", setting: "input volume", write: (kernelId, device) => device.sound.setVolume(kernelId, "input", levels.current.input) })
  const applyRingerVolume = useApplyDeviceSettingToAll({ host, area: "sound", setting: "ringer volume", write: (kernelId, device) => device.sound.setVolume(kernelId, "ringer", levels.current.ringer) })
  const applyOutputMute = useApplyDeviceSettingToAll({ host, area: "sound", setting: "mute", write: (kernelId, device) => device.sound.setMuted(kernelId, "output", mutes.current.output) })
  const applyInputMute = useApplyDeviceSettingToAll({ host, area: "sound", setting: "input mute", write: (kernelId, device) => device.sound.setMuted(kernelId, "input", mutes.current.input) })
  const applyRingerMute = useApplyDeviceSettingToAll({ host, area: "sound", setting: "ringer mute", write: (kernelId, device) => device.sound.setMuted(kernelId, "ringer", mutes.current.ringer) })

  return (
    <div className="settings-window" data-device-panel="sound">
      <h2 className="settings-window-title" data-owner-view-row>Sound</h2>
      {!state ? (
        <DelayedDeviceWait label="Loading sound state…" action="sound-refresh" busy={sound.busy} onRetry={() => { void sound.refresh() }} />
      ) : (
        <>
          <SoundGroup
            title="Output"
            target="output"
            devices={state.outputs}
            busy={sound.busy}
            onDevice={id => {
              void sound.setDefault("output", id)
            }}
            onVolume={percent => {
              levels.current.output = percent
              applyOutputVolume.offer()
              return sound.setVolume("output", percent)
            }}
            onMute={muted => {
              mutes.current.output = muted
              applyOutputMute.offer()
              void sound.setMuted("output", muted)
            }}
            volumeApplyAll={applyOutputVolume.control}
            muteApplyAll={applyOutputMute.control}
          />
          {state.ringer || typeof state.vibration === "boolean" || Boolean(state.vibration_error) ? (
            <RingerGroup
              ringer={state.ringer}
              vibration={state.vibration}
              vibrationError={state.vibration_error}
              busy={sound.busy}
              onVolume={percent => {
                levels.current.ringer = percent
                applyRingerVolume.offer()
                return sound.setVolume("ringer", percent)
              }}
              onMute={muted => {
                mutes.current.ringer = muted
                applyRingerMute.offer()
                void sound.setMuted("ringer", muted)
              }}
              onVibration={enabled => {
                void sound.setVibration(enabled)
              }}
              volumeApplyAll={applyRingerVolume.control}
              muteApplyAll={applyRingerMute.control}
            />
          ) : null}
          <SoundGroup
            title="Input"
            target="input"
            devices={state.inputs}
            busy={sound.busy}
            onDevice={id => {
              void sound.setDefault("input", id)
            }}
            onVolume={percent => {
              levels.current.input = percent
              applyInputVolume.offer()
              return sound.setVolume("input", percent)
            }}
            onMute={muted => {
              mutes.current.input = muted
              applyInputMute.offer()
              void sound.setMuted("input", muted)
            }}
            volumeApplyAll={applyInputVolume.control}
            muteApplyAll={applyInputMute.control}
          />
        </>
      )}
    </div>
  )
})
