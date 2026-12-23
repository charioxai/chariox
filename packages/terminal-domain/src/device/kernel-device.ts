// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Device services (local protocol 1040, kernel resource feed o#2110): the system controls of the machine a kernel runs on —
// a phone's Wi-Fi, Mobile/SIM, Bluetooth, Sound, Display and Power. The kernel is the authority: panels watch the `device_areas`
// and `device_area` feeds (zero polling), and every action answers with the authoritative state after it.
// Only the kernel resolves Wi-Fi credentials. Contacts stays an App, never a Settings resource.
// Only windows load this module: the areas list and the camera, which a page reads from its first paint, are in device-feeds.ts, and the
// other areas' readers in device-area-readers.ts.
import type {
  AirplaneState, DeviceNotificationsState, BluetoothCommand, BluetoothState, CameraAgentPolicy, CameraState, LocationState, DeviceAreaStatus, DeviceCommand,
  DeviceRequest, DisplayState, MobileCommand, MobileState, PowerState, SoundCommand, SoundState, SoundTarget, WifiCommand, WifiJoinChoice, WifiState,
} from "@chariox/kernel-client/device"
import { isRecord, type Read } from "../data/sanitize.js"
import { airplaneStateOf, bluetoothStateOf, displayStateOf, mobileStateOf, notificationsStateOf, powerStateOf, soundStateOf, wifiStateOf } from "./device-area-readers.js"
import { locationStateOf, cameraStateOf, deviceAreasOf } from "./device-feeds.js"
import { plainFailureText } from "../failure/plain-kernel-failure.js"
import type { OutlineKernel } from "../navigator/outline.js"
import type { KernelId, KernelRequest } from "../platform/kernel-link.js"

/** The first local protocol whose kernel speaks `Device` and its `device_areas` / `device_area` resource feeds. */
export const deviceMinimumProtocolVersion = 1040
export const kernelSupportsDevice = (kernel: OutlineKernel): boolean =>
  kernel.connectivity.state === "connected" && (kernel.connectivity.protocol ?? 0) >= deviceMinimumProtocolVersion

/** System-settings areas surfaced in Phone Settings (Contacts is intentionally excluded: it stays an App). */
export const settingsDeviceAreas = ["network", "modem", "bluetooth", "sound", "display", "power", "location"] as const
export type SettingsDeviceArea = (typeof settingsDeviceAreas)[number]

/** True when at least one system-settings area (excluding Contacts) is available on this kernel. */
export const hasAvailablePhoneSettings = (areas: readonly DeviceAreaStatus[] | null | undefined): boolean =>
  !!areas?.some(entry => entry.area !== "contacts" && entry.availability.state === "available")

export interface KernelDevice {
  readonly airplane: {
    status(kernelId: KernelId): Promise<AirplaneState>
    setEnabled(kernelId: KernelId, enabled: boolean): Promise<AirplaneState>
  }
  readonly notifications: {
    status(kernelId: KernelId): Promise<DeviceNotificationsState>
    setDoNotDisturb(kernelId: KernelId, enabled: boolean): Promise<DeviceNotificationsState>
  }
  areas(kernelId: KernelId): Promise<readonly DeviceAreaStatus[]>
  readonly wifi: {
    status(kernelId: KernelId): Promise<WifiState>
    setEnabled(kernelId: KernelId, enabled: boolean): Promise<WifiState>
    scan(kernelId: KernelId): Promise<WifiState>
    connect(kernelId: KernelId, ssid: string, choice?: WifiJoinChoice, selectionId?: string): Promise<WifiState>
    forget(kernelId: KernelId, ssid: string): Promise<WifiState>
  }
  readonly bluetooth: {
    status(kernelId: KernelId): Promise<BluetoothState>
    setEnabled(kernelId: KernelId, enabled: boolean): Promise<BluetoothState>
    setDiscovering(kernelId: KernelId, on: boolean): Promise<BluetoothState>
    pair(kernelId: KernelId, address: string): Promise<BluetoothState>
    connect(kernelId: KernelId, address: string): Promise<BluetoothState>
    disconnect(kernelId: KernelId, address: string): Promise<BluetoothState>
    forget(kernelId: KernelId, address: string): Promise<BluetoothState>
  }
  readonly mobile: {
    status(kernelId: KernelId): Promise<MobileState>
    setDataEnabled(kernelId: KernelId, on: boolean): Promise<MobileState>
    setDataRoaming(kernelId: KernelId, allowed: boolean): Promise<MobileState>
    unlockSim(kernelId: KernelId, pin: string): Promise<MobileState>
    unlockSimPuk(kernelId: KernelId, puk: string, newPin: string): Promise<MobileState>
  }
  readonly sound: {
    status(kernelId: KernelId): Promise<SoundState>
    setVolume(kernelId: KernelId, target: SoundTarget, percent: number): Promise<SoundState>
    setMuted(kernelId: KernelId, target: SoundTarget, muted: boolean): Promise<SoundState>
    setDefault(kernelId: KernelId, target: SoundTarget, id: number): Promise<SoundState>
  }
  readonly display: {
    status(kernelId: KernelId): Promise<DisplayState>
    setBrightness(kernelId: KernelId, percent: number): Promise<DisplayState>
  }
  readonly power: {
    status(kernelId: KernelId): Promise<PowerState>
    setBatterySaving(kernelId: KernelId, enabled: boolean): Promise<PowerState>
  }
  readonly location: {
    status(kernelId: KernelId): Promise<LocationState>
    setEnabled(kernelId: KernelId, enabled: boolean): Promise<LocationState>
    setAgents(kernelId: KernelId, allowed: boolean): Promise<LocationState>
    stop(kernelId: KernelId): Promise<LocationState>
  }
  readonly camera: {
    status(kernelId: KernelId): Promise<CameraState>
    setPolicy(kernelId: KernelId, allowAgents: CameraAgentPolicy): Promise<CameraState>
  }
}

type Request = (kernelId: KernelId, request: KernelRequest) => Promise<Record<string, unknown>>

export function startKernelDevice(request: Request): KernelDevice {
  const ask = async <T>(kernelId: KernelId, command: DeviceCommand, read: Read<T>, field: string = command.op): Promise<T> => {
    const body: DeviceRequest = { Device: { command } }
    const reply = await request(kernelId, body)
    const result = isRecord(reply.Device) ? reply.Device.result : undefined
    const state = isRecord(result) && result.op === command.op ? read(result[field]) : undefined
    if (state === undefined) throw new Error(`The machine did not answer the ${command.op} request with its state.`)
    return state
  }
  const wifi = (kernelId: KernelId, command: WifiCommand) => ask(kernelId, { op: "wifi", ...command }, wifiStateOf)
  const bluetooth = (kernelId: KernelId, command: BluetoothCommand) => ask(kernelId, { op: "bluetooth", ...command }, bluetoothStateOf)
  const mobile = (kernelId: KernelId, command: MobileCommand) => ask(kernelId, { op: "mobile", ...command }, mobileStateOf)
  const sound = (kernelId: KernelId, command: SoundCommand) => ask(kernelId, { op: "sound", ...command }, soundStateOf)
  return {
    airplane: {
      status: kernelId => ask(kernelId, { op: "airplane", action: "status" }, airplaneStateOf),
      setEnabled: (kernelId, enabled) => ask(kernelId, { op: "airplane", action: "set_enabled", enabled }, airplaneStateOf),
    },
    notifications: {
      status: kernelId => ask(kernelId, { op: "notifications", action: "status" }, notificationsStateOf),
      setDoNotDisturb: (kernelId, enabled) => ask(kernelId, { op: "notifications", action: "set_do_not_disturb", enabled }, notificationsStateOf),
    },
    areas: kernelId => ask(kernelId, { op: "areas" }, deviceAreasOf, "areas"),
    wifi: {
      status: kernelId => wifi(kernelId, { action: "status" }),
      setEnabled: (kernelId, enabled) => wifi(kernelId, { action: "set_enabled", enabled }),
      scan: kernelId => wifi(kernelId, { action: "scan" }),
      connect: async (kernelId, ssid, choice, selectionId) => {
        const join = { action: "connect", ssid, ...(selectionId ? { selection_id: selectionId } : {}) } as const
        if (choice === undefined) return wifi(kernelId, join)
        if (isRecord(choice)) {
          const keys = Object.keys(choice)
          const correct = choice.request_password === true
          if (keys.length === 1 && keys[0] === "request_password" && correct) {
            return wifi(kernelId, { ...join, request_password: true })
          }
          if (keys.includes("password_ref") && typeof choice.password_ref === "string" && choice.password_ref.trim()) {
            const selected = { ...join, password_ref: choice.password_ref }
            if (keys.length === 1) return wifi(kernelId, selected)
            if (keys.length === 2 && keys.includes("request_password") && correct) {
              return wifi(kernelId, { ...selected, request_password: true })
            }
          }
        }
        throw new Error("Choose a Vault entry or request a new password.")
      },
      forget: (kernelId, ssid) => wifi(kernelId, { action: "forget", ssid }),
    },
    bluetooth: {
      status: kernelId => bluetooth(kernelId, { action: "status" }),
      setEnabled: (kernelId, enabled) => bluetooth(kernelId, { action: "set_enabled", enabled }),
      setDiscovering: (kernelId, on) => bluetooth(kernelId, { action: "set_discovering", on }),
      pair: (kernelId, address) => bluetooth(kernelId, { action: "pair", address }),
      connect: (kernelId, address) => bluetooth(kernelId, { action: "connect", address }),
      disconnect: (kernelId, address) => bluetooth(kernelId, { action: "disconnect", address }),
      forget: (kernelId, address) => bluetooth(kernelId, { action: "forget", address }),
    },
    mobile: {
      status: kernelId => mobile(kernelId, { action: "status" }),
      setDataEnabled: (kernelId, on) => mobile(kernelId, { action: "set_data_enabled", on }),
      setDataRoaming: (kernelId, allowed) => mobile(kernelId, { action: "set_data_roaming", allowed }),
      unlockSim: (kernelId, pin) => mobile(kernelId, { action: "unlock_sim", pin }),
      unlockSimPuk: (kernelId, puk, newPin) => mobile(kernelId, { action: "unlock_sim_puk", puk, new_pin: newPin }),
    },
    sound: {
      status: kernelId => sound(kernelId, { action: "status" }),
      setVolume: (kernelId, target, percent) => sound(kernelId, { action: "set_volume", target, percent }),
      setMuted: (kernelId, target, muted) => sound(kernelId, { action: "set_muted", target, muted }),
      setDefault: (kernelId, target, id) => sound(kernelId, { action: "set_default", target, id }),
    },
    display: {
      status: kernelId => ask(kernelId, { op: "display", action: "status" }, displayStateOf),
      setBrightness: (kernelId, percent) => ask(kernelId, { op: "display", action: "set_brightness", percent }, displayStateOf),
    },
    power: {
      status: kernelId => ask(kernelId, { op: "power", action: "status" }, powerStateOf),
      setBatterySaving: (kernelId, enabled) => ask(kernelId, { op: "power", action: "set_battery_saving", enabled }, powerStateOf),
    },
    location: {
      status: kernelId => ask(kernelId, { op: "location", action: "status" }, locationStateOf),
      setEnabled: (kernelId, enabled) => ask(kernelId, { op: "location", action: "set_enabled", enabled }, locationStateOf),
      setAgents: (kernelId, allowed) => ask(kernelId, { op: "location", action: "set_agents", allowed }, locationStateOf),
      stop: kernelId => ask(kernelId, { op: "location", action: "stop" }, locationStateOf),
    },
    camera: {
      status: kernelId => ask(kernelId, { op: "camera", action: "status" }, cameraStateOf),
      setPolicy: (kernelId, allow_agents) => ask(kernelId, { op: "camera", action: "set_policy", allow_agents }, cameraStateOf),
    },
  }
}

/**
 * Plain refusal text and machine code extracted from a kernel `Device` error.
 */
export function deviceRefusal(error: unknown, fallback: string): { readonly code: string | null; readonly text: string } {
  const attached = error !== null && typeof error === "object" && "code" in error && typeof (error as { code: unknown }).code === "string"
    ? (error as { code: string }).code
    : null
  const code = attached ?? /\(code=([a-z_]+)\b/.exec(error instanceof Error ? error.message : "")?.[1] ?? null
  return { code, text: plainFailureText(error, fallback) }
}

export { bluetoothStateOf, displayStateOf, mobileStateOf, powerStateOf, soundStateOf, wifiStateOf } from "./device-area-readers.js"
export { mergeWifiNetworksInOrder } from "@chariox/kernel-client/wifi-panel"

/** True when the kernel's default microphone input (or sole input) is muted in PipeWire/WirePlumber. */
export function isDefaultInputMuted(sound: SoundState): boolean {
  const active = sound.inputs.find(input => input.default) ?? (sound.inputs.length === 1 ? sound.inputs[0] : undefined)
  return active?.muted === true
}

/** Best-effort default-microphone mute check; returns `false` when Device.sound is unavailable (e.g. desktops). */
export async function readDefaultInputMuted(request: Request, kernelId: KernelId): Promise<boolean> {
  try {
    const sound = await startKernelDevice(request).sound.status(kernelId)
    return isDefaultInputMuted(sound)
  } catch {
    return false
  }
}

/** Unmutes the kernel's default microphone input and returns `true` when confirmed unmuted. */
export async function unmuteDefaultInput(request: Request, kernelId: KernelId): Promise<boolean> {
  const sound = await startKernelDevice(request).sound.setMuted(kernelId, "input", false)
  return !isDefaultInputMuted(sound)
}
