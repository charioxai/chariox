// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The readers of the Settings areas a window shows (Wi-Fi, Bluetooth, Mobile, Sound, Display, Power, Airplane mode, Do Not Disturb) and
// their decoders as window resources (data/window-resources.ts): the device client and the decoders' chunk share them, and neither is in
// the first-paint bundle.
import type {
  AirplaneState, BluetoothDevice, BluetoothState, DeviceNotificationsState, DisplayState, MobileState, NotChargingReason, PowerState, RingerState, SimState, SoundDevice,
  SoundState, WifiNetwork, WifiState,
} from "@chariox/kernel-client/device"
import { mergeValue } from "../data/merge.js"
import type { ResourceDecoder } from "../data/resource.js"
import { flag, fromFeedOrStored, given, isRecord, listOf, oneOf, optional, percent, whole, words, type Read } from "../data/sanitize.js"

const wifiSecurity = oneOf<WifiNetwork["security"]>("open", "password", "enterprise")
const wifiNetworkOf: Read<WifiNetwork> = value =>
  isRecord(value) && words(value.ssid) && percent(value.strength) && wifiSecurity(value.security) && flag(value.connected) && flag(value.saved)
    ? { ssid: value.ssid, strength: value.strength, security: value.security, connected: value.connected, saved: value.saved }
    : undefined
export const wifiStateOf: Read<WifiState> = value => {
  if (!isRecord(value) || !flag(value.enabled) || !flag(value.radio_available)) return undefined
  const networks = listOf(value.networks, wifiNetworkOf)
  return networks && { enabled: value.enabled, radio_available: value.radio_available, networks }
}

const bluetoothKind = oneOf<BluetoothDevice["kind"]>("audio", "keyboard", "pointer", "phone", "computer", "other")
const bluetoothDeviceOf: Read<BluetoothDevice> = value =>
  isRecord(value) && words(value.address) && words(value.name) && bluetoothKind(value.kind) && flag(value.paired) && flag(value.connected) && optional(value.battery_percent, percent)
    ? { address: value.address, name: value.name, kind: value.kind, paired: value.paired, connected: value.connected, ...given("battery_percent", value.battery_percent) }
    : undefined
export const bluetoothStateOf: Read<BluetoothState> = value => {
  if (!isRecord(value) || !flag(value.enabled) || !flag(value.discovering)) return undefined
  const devices = listOf(value.devices, bluetoothDeviceOf)
  return devices && { enabled: value.enabled, discovering: value.discovering, devices }
}

const simFree = oneOf<"missing" | "carrier_locked" | "ready">("missing", "carrier_locked", "ready")
const simLocked = oneOf<"pin_required" | "puk_required">("pin_required", "puk_required")
const simStateOf: Read<SimState> = value => {
  if (!isRecord(value)) return undefined
  if (simFree(value.state)) return { state: value.state }
  if (simLocked(value.state) && optional(value.retries_left, whole)) return { state: value.state, ...given("retries_left", value.retries_left) }
  return undefined
}
const registration = oneOf<MobileState["registration"]>("home", "roaming", "searching", "denied", "none")
const technology = oneOf<NonNullable<MobileState["access_technology"]>>("2g", "3g", "4g", "5g")
export const mobileStateOf: Read<MobileState> = value => {
  if (!isRecord(value)) return undefined
  const sim = simStateOf(value.sim)
  if (!sim || !optional(value.operator, words) || !registration(value.registration) || !optional(value.access_technology, technology)) return undefined
  if (!percent(value.signal_percent) || !flag(value.data_enabled) || !flag(value.data_connected) || !flag(value.data_roaming_allowed)) return undefined
  return {
    sim,
    ...given("own_number", sim.state === "ready" && words(value.own_number) ? value.own_number.trim() || undefined : undefined),
    ...given("operator", value.operator),
    registration: value.registration,
    ...given("access_technology", value.access_technology),
    signal_percent: value.signal_percent,
    data_enabled: value.data_enabled,
    data_connected: value.data_connected,
    data_roaming_allowed: value.data_roaming_allowed,
  }
}

const soundDeviceOf: Read<SoundDevice> = value =>
  isRecord(value) && whole(value.id) && words(value.name) && flag(value.default) && percent(value.volume_percent) && flag(value.muted)
    ? { id: value.id, name: value.name, default: value.default, volume_percent: value.volume_percent, muted: value.muted }
    : undefined
const ringerStateOf: Read<RingerState> = value =>
  isRecord(value) && percent(value.volume_percent) && flag(value.muted)
    ? { volume_percent: value.volume_percent, muted: value.muted }
    : undefined
export const soundStateOf: Read<SoundState> = value => {
  if (!isRecord(value)) return undefined
  const outputs = listOf(value.outputs, soundDeviceOf), inputs = listOf(value.inputs, soundDeviceOf)
  if (!outputs || !inputs) return undefined
  const ringer = value.ringer === undefined ? undefined : ringerStateOf(value.ringer)
  if (value.ringer !== undefined && !ringer) return undefined
  if (!optional(value.vibration, flag)) return undefined
  if (!optional(value.vibration_error, words)) return undefined
  return { outputs, inputs, ...given("ringer", ringer), ...given("vibration", value.vibration), ...given("vibration_error", value.vibration_error) }
}

export const airplaneStateOf: Read<AirplaneState> = value =>
  isRecord(value) && flag(value.enabled) && flag(value.wifi) && flag(value.mobile) && flag(value.bluetooth)
    ? { enabled: value.enabled, wifi: value.wifi, mobile: value.mobile, bluetooth: value.bluetooth } : undefined

export const notificationsStateOf: Read<DeviceNotificationsState> = value =>
  isRecord(value) && flag(value.do_not_disturb) ? { do_not_disturb: value.do_not_disturb } : undefined

export const displayStateOf: Read<DisplayState> = value =>
  isRecord(value) && percent(value.brightness_percent) ? { brightness_percent: value.brightness_percent } : undefined

const chargingReason = oneOf<NotChargingReason>("thermal", "charge_limit", "paused", "weak_charger", "full")
const batteryState = oneOf<PowerState["state"]>("charging", "discharging", "full", "not_charging", "unknown")
const batteryWarning = oneOf<PowerState["warning"]>("none", "low", "critical", "shutdown_imminent")
export const powerStateOf: Read<PowerState> = value => {
  if (!isRecord(value) || !percent(value.battery_percent) || !batteryState(value.state)) return undefined
  if (!optional(value.battery_saving, flag)) return undefined
  if (!optional(value.seconds_to_empty, whole) || !optional(value.seconds_to_full, whole) || !flag(value.on_external_power) || !batteryWarning(value.warning)) return undefined
  const reason = chargingReason(value.not_charging_reason) ? value.not_charging_reason : undefined
  return {
    battery_percent: value.battery_percent,
    state: value.state,
    ...given("seconds_to_empty", value.seconds_to_empty),
    ...given("seconds_to_full", value.seconds_to_full),
    ...given("not_charging_reason", reason),
    ...given("battery_saving", value.battery_saving),
    on_external_power: value.on_external_power,
    warning: value.warning,
  }
}

const areaDecoder = <T>(op: string, read: Read<T>): ResourceDecoder<T> => ({ sanitize: fromFeedOrStored(op, op, read), merge: mergeValue })

/** The decoders of the Settings areas a window shows (data/window-resources.ts). */
export const deviceAreaDecoders = {
  wifi: areaDecoder("wifi", wifiStateOf),
  bluetooth: areaDecoder("bluetooth", bluetoothStateOf),
  mobile: areaDecoder("mobile", mobileStateOf),
  sound: areaDecoder("sound", soundStateOf),
  display: areaDecoder("display", displayStateOf),
  power: areaDecoder("power", powerStateOf),
  airplane: areaDecoder("airplane", airplaneStateOf),
  notifications: areaDecoder("notifications", notificationsStateOf),
}
