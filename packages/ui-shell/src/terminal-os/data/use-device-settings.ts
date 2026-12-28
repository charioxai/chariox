// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Data-layer hooks for Phone Settings (row 1041): subscribe to o#2110 kernel device feeds
// (zero polling) and send hardware changes through the typed kernel-device adapter.
// Wi-Fi pages and mutations are owned by row 1040 (c#1051).
import { useCallback, useEffect, useMemo, useRef, useState } from "react"
import type {
  BluetoothState,
  DeviceArea,
  DeviceAreaStatus,
  DisplayState,
  MobileState,
  PowerState,
  SoundState,
  SoundTarget,
} from "@chariox/kernel-client/device"
import {
  deviceAreasResource, deviceBluetoothResource, deviceDisplayResource, deviceMobileResource, devicePowerResource, deviceSoundResource, type KernelDevice, type KernelId, type Navigator, type OutlineKernel, type Resource, type ResourceView,
} from "@chariox/terminal-domain"
import { deviceRefusal, kernelSupportsDevice, startKernelDevice } from "@chariox/terminal-domain/device"
import { deviceSectionsForAreas, type DeviceSettingsSection } from "@chariox/terminal-os-model"

import { reportBackgroundReadError, reportUiError } from "../ui-error.js"
import { useActionFailureNotice, useOptionalDataStore } from "./data-context.js"
import { formatRollbackReason, optimisticResourceControllerFor } from "./use-action.js"
import { useOptionalResource } from "./use-resource.js"

/** Strip trailing country-code suffixes (e.g. "o2 - de" -> "o2") and suppress raw numeric MCC/MNC codes. */
export function carrierDisplayName(operator: string | null | undefined): string | null {
  const trimmed = operator?.trim() ?? ""
  if (!trimmed || /^\d+$/.test(trimmed)) return null
  const stripped = trimmed.replace(/\s+[-–—]\s+[A-Za-z]{2,3}$/, "").trim()
  if (!stripped || /^\d+$/.test(stripped)) return null
  return stripped
}

export type DeviceKernelInfo = {
  readonly id: KernelId
  readonly name: string
  readonly hardwareModel: string | null
}

export type DeviceMutationResult =
  | { readonly ok: true }
  | { readonly ok: false; readonly code: string | null; readonly message: string }

export type DeviceSettingsHost = {
  readonly selected: DeviceKernelInfo | null
  readonly areas: readonly DeviceAreaStatus[] | null
  readonly sections: readonly DeviceSettingsSection[]
  readonly refreshAreas: () => Promise<void>
  /** The machines the shared "Apply <setting> to all machines" action may reach (the action itself leaves the selected one out). */
  readonly kernels: readonly OutlineKernel[]
  /** Whether that machine can have device settings at all (its protocol); whether it has the one `area` is settled by `applyToMachine`. */
  readonly appliesOn: (kernelId: KernelId) => boolean
  /** Sends one machine-scoped change to another machine; one without `area` available is skipped without a word. */
  readonly applyToMachine: (
    area: Exclude<DeviceArea, "network">,
    kernelId: KernelId,
    apply: (device: KernelDevice) => Promise<unknown>,
  ) => Promise<void>
}

export function areaStatusOf(areas: readonly DeviceAreaStatus[] | null, area: DeviceArea): DeviceAreaStatus["availability"] | null {
  return areas?.find(entry => entry.area === area)?.availability ?? null
}

function useWatchedDeviceArea<T>(
  navigator: Navigator,
  resource: Resource<T, undefined>,
  area: Exclude<DeviceArea, "network">,
  kernelId: KernelId | null,
  enabled: boolean,
): { readonly view: ResourceView<T>; readonly data: T | null; readonly confirmedData: T | null; readonly set: (value: T) => void } {
  const store = useOptionalDataStore()
  const storeView = useOptionalResource(resource, kernelId, undefined)
  const [fallback, setFallback] = useState<{ readonly kernel: KernelId | null; readonly data: T | null }>({ kernel: null, data: null })

  const put = useCallback((value: T) => {
    if (!kernelId) return
    if (store) store.put(resource, kernelId, undefined, value)
    else setFallback({ kernel: kernelId, data: value })
  }, [store, resource, kernelId])

  useEffect(() => {
    if (!kernelId || !enabled || typeof navigator.watchKernelResource !== "function") return
    return navigator.watchKernelResource(kernelId, resource, undefined, { area }, value => {
      if (store) store.put(resource, kernelId, undefined, value)
      else setFallback({ kernel: kernelId, data: value })
    })
  }, [navigator, resource, area, kernelId, enabled, store])

  if (store) {
    return {
      view: storeView,
      data: storeView.state === "data" ? storeView.data : null,
      confirmedData: kernelId ? (store.confirmed(resource, kernelId, undefined) ?? null) : null,
      set: put,
    }
  }
  const activeData = fallback.kernel === kernelId ? fallback.data : null
  return {
    view: activeData !== null ? { state: "data", data: activeData, fresh: true } : { state: "never-loaded" },
    data: activeData,
    confirmedData: activeData,
    set: put,
  }
}

/**
 * Watches `device_areas` on the selected machine (when connected and protocol >= 1040, zero polling)
 * and derives its Settings sections strictly from its reported hardware. Same code for every machine:
 * phone, laptop, desktop or server.
 */
export function useDeviceSettingsHost(
  navigator: Navigator,
  selectedKernel: OutlineKernel | null,
  allKernels: readonly OutlineKernel[] = [],
): DeviceSettingsHost {
  const store = useOptionalDataStore()
  const device = useMemo(() => startKernelDevice((id, req) => navigator.requestKernel(id, req)), [navigator])
  const selectedId = selectedKernel?.id ?? null
  const supportsDevice = selectedKernel !== null && kernelSupportsDevice(selectedKernel)
  // Remembered areas stay valid while a machine disconnects/reconnects; only a connected
  // kernel below protocol 1040 is known to lack the device service.
  const confirmedUnsupported = selectedKernel !== null
    && selectedKernel.connectivity.state === "connected"
    && !supportsDevice

  const selected = useMemo<DeviceKernelInfo | null>(() => selectedKernel ? {
    id: selectedKernel.id,
    name: selectedKernel.name,
    hardwareModel: selectedKernel.hardwareModel?.trim() || null,
  } : null, [selectedKernel])

  const [areasByKernel, setAreasByKernel] = useState<ReadonlyMap<KernelId, readonly DeviceAreaStatus[]>>(() => new Map())

  useEffect(() => {
    if (!selectedId || !supportsDevice || typeof navigator.watchKernelResource !== "function") return
    return navigator.watchKernelResource(selectedId, deviceAreasResource, undefined, {}, next => {
      if (store) store.put(deviceAreasResource, selectedId, undefined, next)
      setAreasByKernel(previous => {
        const map = new Map(previous)
        map.set(selectedId, next)
        return map
      })
    })
  }, [navigator, selectedId, supportsDevice, store])

  const rememberedId = selectedId && !confirmedUnsupported ? selectedId : null
  const storeView = useOptionalResource(deviceAreasResource, rememberedId, undefined)
  // A sibling page can refresh device services before the next feed update.
  const areas = rememberedId
    ? (storeView.state === "data" ? storeView.data : areasByKernel.get(rememberedId) ?? null)
    : null

  const sections = useMemo<readonly DeviceSettingsSection[]>(() => (
    selected ? deviceSectionsForAreas(areas) : []
  ), [selected, areas])

  const refreshAreas = useCallback(async () => {
    if (!selectedId || !supportsDevice) return
    try {
      const next = await device.areas(selectedId)
      if (store) store.put(deviceAreasResource, selectedId, undefined, next)
      setAreasByKernel(previous => {
        const map = new Map(previous)
        map.set(selectedId, next)
        return map
      })
    } catch (error) {
      reportUiError("device-settings.areas", deviceRefusal(error, "Could not check device services.").text)
    }
  }, [device, selectedId, supportsDevice, store])

  const appliesOn = useCallback((kernelId: KernelId) => {
    const kernel = allKernels.find(entry => entry.id === kernelId)
    return kernel !== undefined && kernelSupportsDevice(kernel)
  }, [allKernels])

  const applyToMachine = useCallback(async (
    area: Exclude<DeviceArea, "network">,
    targetId: KernelId,
    apply: (device: KernelDevice) => Promise<unknown>,
  ) => {
    const cached = areasByKernel.get(targetId)
      ?? (() => {
        const view = store?.view(deviceAreasResource, targetId, undefined)
        return view?.state === "data" ? view.data : null
      })()
    const targetAreas = cached ?? await device.areas(targetId)
    // A machine without this device area is skipped without a word.
    if (!targetAreas.some(entry => entry.area === area && entry.availability.state === "available")) return
    await apply(device)
  }, [areasByKernel, store, device])

  return {
    selected,
    areas,
    sections,
    refreshAreas,
    kernels: allKernels,
    appliesOn,
    applyToMachine,
  }
}

/**
 * One change of a device setting. The person reads a refusal in a notice; a change with `inlineCodes` has a form that shows
 * every refusal itself, and those codes (a wrong PIN) are answers to the person, not errors to report.
 */
function useDeviceMutation<A extends readonly unknown[], T>(
  origin: string,
  failureMessage: string | ((...args: A) => string),
  apply: (value: T) => void,
  action: (...args: A) => Promise<T>,
  options?: { readonly inlineCodes?: readonly string[] },
) {
  const notify = useActionFailureNotice()
  const [busy, setBusy] = useState(false)
  const pending = useRef(false)
  const run = useCallback(async (...args: A): Promise<DeviceMutationResult> => {
    if (pending.current) return { ok: false, code: "busy", message: "Busy." }
    pending.current = true
    setBusy(true)
    try {
      const value = await action(...args)
      apply(value)
      return { ok: true }
    } catch (error) {
      const summary = typeof failureMessage === "function" ? failureMessage(...args) : failureMessage
      const refusal = deviceRefusal(error, summary)
      if (!refusal.code || !options?.inlineCodes?.includes(refusal.code)) {
        reportUiError(origin, refusal.text)
      }
      if (!options?.inlineCodes) notify?.(formatRollbackReason(summary, error))
      return { ok: false, code: refusal.code, message: refusal.text }
    } finally {
      pending.current = false
      setBusy(false)
    }
  }, [origin, failureMessage, apply, action, notify, options?.inlineCodes])
  return { busy, run }
}

/**
 * Optimistic change of a device switch/slider/choice: applies the predicted state synchronously in DataStore
 * (zero wait on a slow/silent machine, rapid toggles compose cleanly without disabling the control) and rolls back
 * with the same plain-language refusal notice if the machine refuses.
 */
function useOptimisticDeviceMutation<A extends readonly unknown[], T>(
  origin: string,
  failureMessage: string | ((...args: A) => string),
  resource: Resource<T, undefined>,
  kernelId: KernelId,
  fallbackSet: (value: T) => void,
  fallbackData: T | null,
  itemKey: string | ((...args: A) => string),
  predict: (previous: T | undefined, ...args: A) => T | undefined,
  action: (...args: A) => Promise<T>,
) {
  const store = useOptionalDataStore()
  const notify = useActionFailureNotice()
  const fallbackRef = useRef(fallbackData)
  fallbackRef.current = fallbackData
  const fallbackSeq = useRef(0)
  const run = useCallback(async (...args: A): Promise<DeviceMutationResult> => {
    const key = typeof itemKey === "function" ? itemKey(...args) : itemKey
    try {
      if (store) {
        const controller = optimisticResourceControllerFor(store, kernelId, resource, undefined)
        await controller.run({ store, resource, kernel: kernelId, params: undefined, itemKey: key, predict, send: action }, ...args)
      } else {
        const seq = ++fallbackSeq.current
        const previous = fallbackRef.current
        const predicted = predict(previous ?? undefined, ...args)
        if (predicted !== undefined) fallbackSet(predicted)
        try {
          const value = await action(...args)
          if (fallbackSeq.current === seq) fallbackSet(value)
        } catch (error) {
          if (fallbackSeq.current === seq && previous !== null) fallbackSet(previous)
          throw error
        }
      }
      return { ok: true }
    } catch (error) {
      const summary = typeof failureMessage === "function" ? failureMessage(...args) : failureMessage
      const refusal = deviceRefusal(error, summary)
      reportUiError(origin, refusal.text)
      notify?.(formatRollbackReason(summary, error))
      return { ok: false, code: refusal.code, message: refusal.text }
    }
  }, [store, origin, failureMessage, resource, kernelId, fallbackSet, itemKey, predict, action, notify])
  return { run }
}

const simInlineCodes = [
  "sim_pin_wrong",
  "sim_pin_invalid",
  "sim_puk_required",
  "sim_puk_wrong",
  "sim_puk_invalid",
  "sim_puk_blocked",
] as const

export function useMobileArea(navigator: Navigator, kernelId: KernelId, enabled: boolean) {
  const device = useMemo(() => startKernelDevice((id, req) => navigator.requestKernel(id, req)), [navigator])
  const { view, data, set } = useWatchedDeviceArea(navigator, deviceMobileResource, "modem", kernelId, enabled)
  // The feed delivers values only. A modem may exist even when its network service
  // is unavailable, so resolve a cold panel once without replacing a newer feed value.
  const store = useOptionalDataStore()
  const [unavailable, setUnavailable] = useState<KernelId | null>(null)
  useEffect(() => {
    setUnavailable(null)
    if (!enabled || data || store?.view(deviceMobileResource, kernelId, undefined).state === "data") return
    let current = true
    void device.mobile.status(kernelId).then(value => {
      if (current && store?.view(deviceMobileResource, kernelId, undefined).state !== "data") set(value)
    }, error => {
      if (!current) return
      reportBackgroundReadError("device-settings.mobile.status", error)
      setUnavailable(kernelId)
    })
    return () => { current = false }
  }, [enabled, kernelId, device, data, set, store])

  const setDataEnabledAction = useOptimisticDeviceMutation(
    "device-settings.mobile.data",
    on => on ? "Couldn’t turn on mobile data" : "Couldn’t turn off mobile data",
    deviceMobileResource,
    kernelId,
    set,
    data,
    "data_enabled",
    (prev, on: boolean) => prev ? { ...prev, data_enabled: on, data_connected: on ? prev.data_connected : false } : undefined,
    (on: boolean) => device.mobile.setDataEnabled(kernelId, on),
  )
  const setDataRoamingAction = useOptimisticDeviceMutation(
    "device-settings.mobile.roaming",
    on => on ? "Couldn’t turn on data roaming" : "Couldn’t turn off data roaming",
    deviceMobileResource,
    kernelId,
    set,
    data,
    "data_roaming_allowed",
    (prev, on: boolean) => prev ? { ...prev, data_roaming_allowed: on } : undefined,
    (on: boolean) => device.mobile.setDataRoaming(kernelId, on),
  )
  const unlockSimAction = useDeviceMutation("device-settings.mobile.unlock-sim", "Couldn’t unlock the SIM", set, (pin: string) => device.mobile.unlockSim(kernelId, pin), { inlineCodes: simInlineCodes })
  const unlockSimPukAction = useDeviceMutation("device-settings.mobile.unlock-sim-puk", "Couldn’t unlock the SIM with the PUK", set, (puk: string, newPin: string) => device.mobile.unlockSimPuk(kernelId, puk, newPin), { inlineCodes: simInlineCodes })
  const refreshAction = useDeviceMutation("device-settings.mobile.status", "Couldn’t read the mobile settings", set, () => device.mobile.status(kernelId))
  return {
    view,
    data,
    unavailable: unavailable === kernelId && !data,
    busy: unlockSimAction.busy || unlockSimPukAction.busy || refreshAction.busy,
    setDataEnabled: setDataEnabledAction.run,
    setDataRoaming: setDataRoamingAction.run,
    unlockSim: unlockSimAction.run,
    unlockSimPuk: unlockSimPukAction.run,
    refresh: refreshAction.run,
  }
}

export function useBluetoothArea(navigator: Navigator, kernelId: KernelId, enabled: boolean) {
  const device = useMemo(() => startKernelDevice((id, req) => navigator.requestKernel(id, req)), [navigator])
  const { view, data, confirmedData, set } = useWatchedDeviceArea(navigator, deviceBluetoothResource, "bluetooth", kernelId, enabled)
  const setEnabledAction = useOptimisticDeviceMutation(
    "device-settings.bluetooth.enabled",
    on => on ? "Couldn’t turn on Bluetooth" : "Couldn’t turn off Bluetooth",
    deviceBluetoothResource,
    kernelId,
    set,
    data,
    "enabled",
    (prev, on: boolean) => prev ? { ...prev, enabled: on, discovering: on ? prev.discovering : false } : undefined,
    (on: boolean) => device.bluetooth.setEnabled(kernelId, on),
  )
  const pairAction = useDeviceMutation("device-settings.bluetooth.pair", "Couldn’t pair the Bluetooth device", set, (address: string) => device.bluetooth.pair(kernelId, address))
  const connectAction = useDeviceMutation("device-settings.bluetooth.connect", "Couldn’t connect the Bluetooth device", set, (address: string) => device.bluetooth.connect(kernelId, address))
  const disconnectAction = useDeviceMutation("device-settings.bluetooth.disconnect", "Couldn’t disconnect the Bluetooth device", set, (address: string) => device.bluetooth.disconnect(kernelId, address))
  const forgetAction = useDeviceMutation("device-settings.bluetooth.forget", "Couldn’t forget the Bluetooth device", set, (address: string) => device.bluetooth.forget(kernelId, address))
  const refreshAction = useDeviceMutation("device-settings.bluetooth.status", "Couldn’t read the Bluetooth settings", set, () => device.bluetooth.status(kernelId))

  // GNOME Mobile behaviour: discover nearby devices while Bluetooth settings is open and confirmed powered on,
  // and stop discovery when leaving the panel or switching Bluetooth off. Using confirmedData avoids racing
  // setDiscovering against an in-flight power toggle on a slow machine.
  const btPowered = Boolean(confirmedData?.enabled)
  useEffect(() => {
    if (!enabled || !btPowered) return
    let active = true
    void device.bluetooth.setDiscovering(kernelId, true).then(next => { if (active) set(next) }).catch(() => {})
    return () => {
      active = false
      void device.bluetooth.setDiscovering(kernelId, false).catch(() => {})
    }
  }, [device, kernelId, enabled, btPowered, set])

  return {
    view,
    data,
    busy: pairAction.busy || connectAction.busy || disconnectAction.busy || forgetAction.busy || refreshAction.busy,
    setEnabled: setEnabledAction.run,
    pair: pairAction.run,
    connect: connectAction.run,
    disconnect: disconnectAction.run,
    forget: forgetAction.run,
    refresh: refreshAction.run,
  }
}

const soundNames: Record<SoundTarget, string> = { output: "speaker", input: "microphone", ringer: "ringer" }

function predictSoundVolume(prev: SoundState | undefined, target: SoundTarget, percent: number): SoundState | undefined {
  if (!prev) return undefined
  if (target === "ringer") return prev.ringer ? { ...prev, ringer: { ...prev.ringer, volume_percent: percent } } : prev
  const listKey = target === "output" ? "outputs" : "inputs"
  const list = prev[listKey]
  const activeId = (list.find(item => item.default) ?? list[0])?.id
  if (activeId === undefined) return prev
  return { ...prev, [listKey]: list.map(item => item.id === activeId ? { ...item, volume_percent: percent } : item) }
}

function predictSoundMuted(prev: SoundState | undefined, target: SoundTarget, muted: boolean): SoundState | undefined {
  if (!prev) return undefined
  if (target === "ringer") return prev.ringer ? { ...prev, ringer: { ...prev.ringer, muted } } : prev
  const listKey = target === "output" ? "outputs" : "inputs"
  const list = prev[listKey]
  const activeId = (list.find(item => item.default) ?? list[0])?.id
  if (activeId === undefined) return prev
  return { ...prev, [listKey]: list.map(item => item.id === activeId ? { ...item, muted } : item) }
}

function predictSoundDefault(prev: SoundState | undefined, target: SoundTarget, id: number): SoundState | undefined {
  if (!prev || target === "ringer") return prev
  const listKey = target === "output" ? "outputs" : "inputs"
  return { ...prev, [listKey]: prev[listKey].map(item => ({ ...item, default: item.id === id })) }
}

export function useSoundArea(navigator: Navigator, kernelId: KernelId, enabled: boolean) {
  const device = useMemo(() => startKernelDevice((id, req) => navigator.requestKernel(id, req)), [navigator])
  const { view, data, set } = useWatchedDeviceArea(navigator, deviceSoundResource, "sound", kernelId, enabled)
  const setVolumeAction = useOptimisticDeviceMutation(
    "device-settings.sound.volume",
    target => `Couldn’t change the volume of the ${soundNames[target]}`,
    deviceSoundResource,
    kernelId,
    set,
    data,
    target => `volume:${target}`,
    predictSoundVolume,
    (target: SoundTarget, percent: number) => device.sound.setVolume(kernelId, target, percent),
  )
  const setMutedAction = useOptimisticDeviceMutation(
    "device-settings.sound.mute",
    (target, muted) => `Couldn’t ${muted ? "mute" : "unmute"} the ${soundNames[target]}`,
    deviceSoundResource,
    kernelId,
    set,
    data,
    target => `mute:${target}`,
    predictSoundMuted,
    (target: SoundTarget, muted: boolean) => device.sound.setMuted(kernelId, target, muted),
  )
  const setDefaultAction = useOptimisticDeviceMutation(
    "device-settings.sound.device",
    target => `Couldn’t switch the ${soundNames[target]}`,
    deviceSoundResource,
    kernelId,
    set,
    data,
    target => `default:${target}`,
    predictSoundDefault,
    (target: SoundTarget, id: number) => device.sound.setDefault(kernelId, target, id),
  )
  const refreshAction = useDeviceMutation("device-settings.sound.status", "Couldn’t read the sound settings", set, () => device.sound.status(kernelId))
  return {
    view,
    data,
    busy: refreshAction.busy,
    setVolume: setVolumeAction.run,
    setMuted: setMutedAction.run,
    setDefault: setDefaultAction.run,
    refresh: refreshAction.run,
  }
}

export function useDisplayArea(navigator: Navigator, kernelId: KernelId, enabled: boolean) {
  const device = useMemo(() => startKernelDevice((id, req) => navigator.requestKernel(id, req)), [navigator])
  const { view, data, set } = useWatchedDeviceArea(navigator, deviceDisplayResource, "display", kernelId, enabled)
  const setBrightnessAction = useOptimisticDeviceMutation(
    "device-settings.display.brightness",
    "Couldn’t change the screen brightness",
    deviceDisplayResource,
    kernelId,
    set,
    data,
    "brightness",
    (prev, percent: number) => prev ? { ...prev, brightness_percent: percent } : undefined,
    (percent: number) => device.display.setBrightness(kernelId, percent),
  )
  const refreshAction = useDeviceMutation("device-settings.display.status", "Couldn’t read the display settings", set, () => device.display.status(kernelId))
  return {
    view,
    data,
    busy: refreshAction.busy,
    setBrightness: setBrightnessAction.run,
    refresh: refreshAction.run,
  }
}

export function usePowerArea(navigator: Navigator, kernelId: KernelId, enabled: boolean) {
  const device = useMemo(() => startKernelDevice((id, req) => navigator.requestKernel(id, req)), [navigator])
  const { view, data, set } = useWatchedDeviceArea(navigator, devicePowerResource, "power", kernelId, enabled)
  // Optimistic toggle with plain-language rollback notice on refusal.
  const setBatterySavingAction = useOptimisticDeviceMutation(
    "device-settings.power.battery-saving",
    on => on ? "Couldn’t turn on battery saving" : "Couldn’t turn off battery saving",
    devicePowerResource,
    kernelId,
    set,
    data,
    "battery_saving",
    (prev, on: boolean) => prev ? { ...prev, battery_saving: on } : undefined,
    (on: boolean) => device.power.setBatterySaving(kernelId, on),
  )
  const refreshAction = useDeviceMutation("device-settings.power.status", "Couldn’t read the battery", set, () => device.power.status(kernelId))
  return {
    view,
    data,
    busy: refreshAction.busy,
    setBatterySaving: setBatterySavingAction.run,
    refresh: refreshAction.run,
  }
}
