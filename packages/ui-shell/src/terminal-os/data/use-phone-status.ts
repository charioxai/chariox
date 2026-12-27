// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { useEffect, useMemo, useState, useSyncExternalStore } from "react"
import {
  deviceAirplaneResource, deviceCameraResource, deviceLocationResource, deviceDisplayResource, deviceNotificationsResource, kernelConnectivity, phoneStatusResource, deviceAreasResource, deviceBluetoothResource, deviceMobileResource, devicePowerResource, deviceSoundResource, deviceWifiResource, type KernelId, type Navigator, type Resource,
} from "@chariox/terminal-domain"
import { startKernelDevice } from "@chariox/terminal-domain/device"
import type { DeviceArea, MobileState } from "@chariox/kernel-client/device"
import { useDataStore, useOptionalDataStore } from "./data-context.js"
import { optimisticResourceControllerFor } from "./use-action.js"
import { useDeviceFeed } from "./use-device-feed.js"
import { useOptionalResource } from "./use-resource.js"

/**
 * The kernel could not save or read the Location switches. `issue` also carries receiver problems (no GPS receiver, no fix), where
 * sending Off again changes nothing, so only a storage issue gets the retry.
 */
export const locationSaveFailed = (issue: string | null) => issue !== null && /\bCheck storage\b/.test(issue)

export function registeredMobile(mobile: MobileState) {
  return mobile.sim.state === "ready" && (mobile.registration === "home" || mobile.registration === "roaming")
}

// The kernel's words for a modem that crashed twice and stays off (device/modem_guard.rs).
// Every other missing modem may still come back by itself.
const MODEM_STOPPED = "Calls and Wi-Fi stopped. Restart your phone."

// Forget only on explicit modem loss. A new watch must request a fresh
// registration even if the modem comes back with an identical revision.
function useModemAvailability(kernel: KernelId | null) {
  const store = useOptionalDataStore()
  const areas = useOptionalResource(deviceAreasResource, kernel, undefined)
  const voice = useOptionalResource(phoneStatusResource, kernel, undefined)
  const voiceAvailable = voice.state === "data" ? voice.data.voice_capable : undefined
  const availability = areas.state === "data" ? areas.data.find(row => row.area === "modem")?.availability : undefined
  const modem = availability?.state
  // Remembered from before a restart, it says nothing: the restart may have helped.
  const stopped = areas.state === "data" && areas.fresh && availability?.state === "absent" && availability.reason === MODEM_STOPPED ? MODEM_STOPPED : null
  useEffect(() => {
    if (!kernel || !store) return
    const saved = store.view(deviceMobileResource, kernel, undefined)
    // The hardware can leave while the service stays up. PIN and empty-tray
    // readings remain meaningful even if the modem cannot yet make calls.
    if (modem === "absent" || (voiceAvailable === false && saved.state === "data" && registeredMobile(saved.data))) {
      store.forget(deviceMobileResource, kernel, undefined)
    }
  }, [store, kernel, modem, voiceAvailable])
  return { modem, voiceAvailable, stopped }
}

export function usePhoneStatus(navigator: Navigator, kernel: KernelId | null) {
  const linkDown = useSyncExternalStore(
    navigator.kernels.subscribe,
    () => {
      const kernelItem = kernel ? navigator.kernels.get().byId[kernel] : undefined
      return kernelItem ? ["reconnecting", "offline", "unreachable"].includes(kernelConnectivity(kernelItem).state) : false
    },
  )
  const areas = useDeviceFeed(navigator, kernel, deviceAreasResource)
  const source = (area: DeviceArea) => areas?.some(row => row.area === area && row.availability.state === "available") ? kernel : null
  const power = useDeviceFeed(navigator, source("power"), devicePowerResource, "power")
  const { modem, voiceAvailable, stopped } = useModemAvailability(kernel)
  const mobile = useDeviceFeed(navigator, modem === "available" ? kernel : null, deviceMobileResource, "modem", voiceAvailable)
  const wifi = useDeviceFeed(navigator, source("network"), deviceWifiResource, "network")
  const bluetooth = useDeviceFeed(navigator, source("bluetooth"), deviceBluetoothResource, "bluetooth")
  const sound = useDeviceFeed(navigator, source("sound"), deviceSoundResource, "sound")
  const display = useDeviceFeed(navigator, source("display"), deviceDisplayResource, "display")
  const airplane = useDeviceFeed(navigator, source("airplane"), deviceAirplaneResource, "airplane")
  const notifications = useDeviceFeed(navigator, source("notifications"), deviceNotificationsResource, "notifications")
  // Permission and a sleeping run outlive the receiver.
  const hasLocation = areas?.some(row => row.area === "location")
  const locationState = useDeviceFeed(navigator, hasLocation ? kernel : null, deviceLocationResource, "location")
  const camera = useDeviceFeed(navigator, source("camera"), deviceCameraResource, "camera")
  const output = sound?.outputs.find(item => item.default)
  return { areas, power, mobile, wifi, bluetooth, output, display, airplane, notifications, camera, location: locationState, linkDown, modemStopped: stopped }
}

// A returning modem can report voice support before it has looked in the SIM tray.
// The status bar owns both feeds. Do not reuse registration from before a modem loss.
export function useHandsetService(kernel: KernelId | null) {
  const { modem, voiceAvailable, stopped } = useModemAvailability(kernel)
  const mobile = useOptionalResource(deviceMobileResource, kernel, undefined)
  const [changing, setChanging] = useState<KernelId | null>(null)
  const current = modem === "available" && mobile.state === "data" ? mobile.data : null
  const sim = current?.sim.state
  useEffect(() => {
    if (modem === "absent" || (voiceAvailable === false && !sim)) setChanging(kernel)
    else if (!kernel || (sim && sim !== "missing")) setChanging(null)
    // An empty tray can be a temporary reading between modem restarts. Only
    // settle on No SIM after an uninterrupted detection interval (row 1104).
    if (kernel && changing === kernel && sim === "missing") {
      const timer = setTimeout(() => setChanging(null), 60_000)
      return () => clearTimeout(timer)
    }
  }, [kernel, changing, modem, sim, voiceAvailable])
  if (!kernel) return null
  if (stopped) return stopped
  if (!current || (voiceAvailable === false && registeredMobile(current))) return "SIM changing"
  if (sim === "missing") return changing === kernel ? "SIM changing" : "No SIM card"
  if (sim === "pin_required") return "SIM PIN required"
  if (sim === "puk_required") return "SIM PUK required"
  if (sim === "carrier_locked") return "SIM locked to another carrier"
  if (!voiceAvailable || !registeredMobile(current)) return "No mobile service right now"
  return null
}

// The status bar owns these watches. Settings only reads its phone's shared snapshots.
export function usePhoneModes(kernel: KernelId | null) {
  const areas = useOptionalResource(deviceAreasResource, kernel, undefined)
  const available = (area: DeviceArea) => kernel && areas.state === "data" &&
    areas.data.some(row => row.area === area && row.availability.state === "available")
  const airplane = useOptionalResource(deviceAirplaneResource, kernel, undefined)
  const notifications = useOptionalResource(deviceNotificationsResource, kernel, undefined)
  return {
    airplane: available("airplane") && airplane.state === "data" ? airplane.data.enabled : null,
    notifications: available("notifications") && notifications.state === "data" ? notifications.data.do_not_disturb : null,
  }
}

// Predicts the change synchronously in DataStore (instant visual reaction even on a slow/silent machine) and rolls back on refusal.
// An action reply can arrive behind a newer feed revision; in that case keep the newer feed.
export function usePhoneControls(navigator: Navigator, kernel: KernelId) {
  const store = useDataStore()
  const device = useMemo(() => startKernelDevice((id, request) => navigator.requestKernel(id, request)), [navigator])
  async function write<T>(
    resource: Resource<T, undefined>,
    itemKey: string,
    predict: (previous: T | undefined) => T | undefined,
    send: () => Promise<T>,
  ) {
    const controller = optimisticResourceControllerFor(store, kernel, resource, undefined)
    const beforeRevision = store.revision(resource, kernel, undefined)
    await controller.run({
      store,
      resource,
      kernel,
      params: undefined,
      itemKey,
      predict,
      send: async () => {
        const result = await send()
        if (store.revision(resource, kernel, undefined) !== beforeRevision) return undefined
        return result
      },
    })
  }
  return {
    wifi: (on: boolean) => write(deviceWifiResource, "enabled", prev => prev ? { ...prev, enabled: on } : undefined, () => device.wifi.setEnabled(kernel, on)),
    bluetooth: (on: boolean) => write(deviceBluetoothResource, "enabled", prev => prev ? { ...prev, enabled: on, discovering: on ? prev.discovering : false } : undefined, () => device.bluetooth.setEnabled(kernel, on)),
    mobile: (on: boolean) => write(deviceMobileResource, "data_enabled", prev => prev ? { ...prev, data_enabled: on, data_connected: on ? prev.data_connected : false } : undefined, () => device.mobile.setDataEnabled(kernel, on)),
    airplane: (on: boolean) => write(deviceAirplaneResource, "enabled", prev => prev ? { ...prev, enabled: on } : undefined, () => device.airplane.setEnabled(kernel, on)),
    notifications: (on: boolean) => write(deviceNotificationsResource, "do_not_disturb", prev => prev ? { ...prev, do_not_disturb: on } : undefined, () => device.notifications.setDoNotDisturb(kernel, on)),
    location: (on: boolean) => write(deviceLocationResource, "enabled", prev => prev ? { ...prev, enabled: on, in_use: on ? prev.in_use : false, tracking: on ? prev.tracking : false } : undefined, () => device.location.setEnabled(kernel, on)),
    locationAgents: (on: boolean) => write(deviceLocationResource, "allow_agents", prev => prev ? { ...prev, allow_agents: on } : undefined, () => device.location.setAgents(kernel, on)),
    stopLocation: () => write(deviceLocationResource, "stop", prev => prev ? { ...prev, in_use: false, tracking: false } : undefined, () => device.location.stop(kernel)),
    volume: (percent: number) => write(deviceSoundResource, "volume:output", prev => {
      if (!prev) return undefined
      const targetId = (prev.outputs.find(item => item.default) ?? prev.outputs[0])?.id
      if (targetId === undefined) return prev
      return { ...prev, outputs: prev.outputs.map(item => item.id === targetId ? { ...item, volume_percent: percent } : item) }
    }, () => device.sound.setVolume(kernel, "output", percent)),
    brightness: (percent: number) => write(deviceDisplayResource, "brightness", prev => prev ? { ...prev, brightness_percent: percent } : undefined, () => device.display.setBrightness(kernel, percent)),
  }
}
