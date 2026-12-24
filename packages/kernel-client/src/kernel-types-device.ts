// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
import type { DeviceLockCommand } from "./kernel-types-lock.js"
import type { WifiNetwork } from "./wifi-panel.js"

// `Device`, the system controls of the machine a kernel runs on (a phone's Wi-Fi, Bluetooth, mobile data and SIM,
// sound, screen brightness, battery and address book). Quick settings also watches the airplane and notifications areas.

export const deviceAreas = [
  "network", "bluetooth", "modem", "sound", "display", "power", "contacts", "lock", "airplane", "notifications", "camera", "location",
] as const
export type DeviceArea = typeof deviceAreas[number]
/** `service` names what runs the area on this machine; `reason` says in plain words what is missing. */
export type DeviceAvailability = { readonly state: "available"; readonly service: string } | { readonly state: "absent"; readonly reason: string }
export interface DeviceAreaStatus { readonly area: DeviceArea; readonly availability: DeviceAvailability }

export type WifiSecurity = WifiNetwork["security"]
export type { WifiNetwork } from "./wifi-panel.js"
/** `radio_available` is false while a hardware switch or airplane mode keeps the radio off. The joined network is first, then by signal. */
export interface WifiState { readonly enabled: boolean; readonly radio_available: boolean; readonly networks: readonly WifiNetwork[] }

export type BluetoothDeviceKind = "audio" | "keyboard" | "pointer" | "phone" | "computer" | "other"
export interface BluetoothDevice { readonly address: string; readonly name: string; readonly kind: BluetoothDeviceKind; readonly paired: boolean; readonly connected: boolean; readonly battery_percent?: number }
/** Connected devices first, then paired ones, then by name. */
export interface BluetoothState { readonly enabled: boolean; readonly discovering: boolean; readonly devices: readonly BluetoothDevice[] }

export type SimState =
  | { readonly state: "missing" | "carrier_locked" | "ready" }
  | { readonly state: "pin_required" | "puk_required"; readonly retries_left?: number }
export type MobileRegistration = "home" | "roaming" | "searching" | "denied" | "none"
export type MobileAccessTechnology = "2g" | "3g" | "4g" | "5g"
export interface MobileState {
  readonly sim: SimState
  readonly own_number?: string
  readonly operator?: string
  readonly registration: MobileRegistration
  readonly access_technology?: MobileAccessTechnology
  readonly signal_percent: number
  readonly data_enabled: boolean
  readonly data_connected: boolean
  readonly data_roaming_allowed: boolean
}

export type SoundTarget = "output" | "input" | "ringer"
/** `id` changes when the device is plugged in again; take it from a fresh state. */
export interface SoundDevice { readonly id: number; readonly name: string; readonly default: boolean; readonly volume_percent: number; readonly muted: boolean }
/** Persisted incoming-call ringer volume, independent of media output and call routes. */
export interface RingerState { readonly volume_percent: number; readonly muted: boolean }
/** Each list has its default device first. */
export interface SoundState { readonly outputs: readonly SoundDevice[]; readonly inputs: readonly SoundDevice[]; readonly ringer?: RingerState }

export interface DisplayState { readonly brightness_percent: number }

export type BatteryState = "charging" | "discharging" | "full" | "not_charging" | "unknown"
export type BatteryWarning = "none" | "low" | "critical" | "shutdown_imminent"
export type NotChargingReason = "thermal" | "charge_limit" | "paused" | "weak_charger" | "full"
export interface PowerState {
  readonly battery_percent: number
  readonly state: BatteryState
  readonly seconds_to_empty?: number
  readonly seconds_to_full?: number
  readonly on_external_power: boolean
  readonly warning: BatteryWarning
  readonly not_charging_reason?: NotChargingReason
}

export type ContactPhoneLabel = "mobile" | "home" | "work" | "other"
export type ContactEmailLabel = "home" | "work" | "other"
export interface ContactPhone { readonly number: string; readonly label?: ContactPhoneLabel }
export interface ContactEmail { readonly address: string; readonly label?: ContactEmailLabel }
interface ContactInfo {
  readonly name: string
  readonly phones: readonly ContactPhone[]
  readonly emails: readonly ContactEmail[]
  readonly organization?: string
}

interface ContactFlags {
  readonly favorite: boolean
  readonly is_me: boolean
}

export interface ContactSummary extends ContactInfo, ContactFlags {
  readonly id: string
  readonly photo_data_url?: string
}
export interface Contact extends ContactSummary { readonly note?: string }
export interface ContactFields extends ContactInfo, ContactFlags { readonly note?: string }
export interface ContactList {
  readonly contacts: readonly ContactSummary[]
  readonly total: number
  readonly next_offset?: number
}

export type ContactImportSource =
  | { readonly vcard_text: string; readonly path?: never }
  | { readonly path: string; readonly vcard_text?: never }

export interface ContactImportPreviewItem {
  readonly action: "create" | "merge" | "unchanged"
  readonly name: string
  readonly existing_id?: string
  readonly existing_name?: string
  readonly phones: readonly ContactPhone[]
  readonly emails: readonly ContactEmail[]
  readonly has_photo: boolean
}

export type ContactsResult =
  | ({ readonly kind: "list" } & ContactList)
  | { readonly kind: "contact"; readonly contact: Contact }
  | { readonly kind: "deleted"; readonly id: string }
  | {
      readonly kind: "import_preview"
      readonly total_in_file: number
      readonly new_count: number
      readonly merge_count: number
      readonly unchanged_count: number
      readonly skipped_count: number
      readonly items: readonly ContactImportPreviewItem[]
    }
  | {
      readonly kind: "imported"
      readonly batch_id: string
      readonly total_in_file: number
      readonly created: number
      readonly merged: number
      readonly unchanged: number
      readonly skipped: number
    }
  | { readonly kind: "import_undone"; readonly batch_id: string; readonly removed: number; readonly restored: number }
  | { readonly kind: "exported"; readonly vcard_text: string; readonly count: number }

export type WifiJoinChoice =
  | { readonly password_ref: string; readonly request_password?: true }
  | { readonly request_password: true; readonly password_ref?: never }

export type WifiCommand =
  | { readonly action: "status" | "scan" }
  | { readonly action: "set_enabled"; readonly enabled: boolean }
  | ({ readonly action: "connect"; readonly ssid: string; readonly selection_id?: string } & (WifiJoinChoice | { readonly password_ref?: never; readonly request_password?: never }))
  | { readonly action: "forget"; readonly ssid: string }
export type BluetoothCommand =
  | { readonly action: "status" }
  | { readonly action: "set_enabled"; readonly enabled: boolean }
  | { readonly action: "set_discovering"; readonly on: boolean }
  | { readonly action: "pair" | "connect" | "disconnect" | "forget"; readonly address: string }
export type MobileCommand =
  | { readonly action: "status" }
  | { readonly action: "set_data_enabled"; readonly on: boolean }
  | { readonly action: "set_data_roaming"; readonly allowed: boolean }
  | { readonly action: "unlock_sim"; readonly pin: string }
  | { readonly action: "unlock_sim_puk"; readonly puk: string; readonly new_pin: string }
export type SoundCommand =
  | { readonly action: "status" }
  | { readonly action: "set_volume"; readonly target: SoundTarget; readonly percent: number }
  | { readonly action: "set_muted"; readonly target: SoundTarget; readonly muted: boolean }
  | { readonly action: "set_default"; readonly target: SoundTarget; readonly id: number }
export type DisplayCommand = { readonly action: "status" } | { readonly action: "set_brightness"; readonly percent: number }
export type PowerCommand = { readonly action: "status" }
export type ContactsCommand =
  | { readonly action: "list"; readonly query?: string; readonly limit?: number; readonly offset?: number }
  | { readonly action: "get" | "delete"; readonly id: string }
  | ({ readonly action: "create" } & Omit<ContactFields, keyof ContactFlags> & Partial<ContactFlags>)
  | ({ readonly action: "update"; readonly id: string } & ContactFields)
  | ({ readonly action: "preview_import" | "import_vcard" } & ContactImportSource)
  | { readonly action: "undo_import"; readonly batch_id: string }
  | { readonly action: "export_vcard"; readonly ids?: readonly string[] }

/** An update replaces the editable fields. Never forward a read-only photo or default a missing flag. */
export function contactUpdateRequest(id: string, fields: ContactFields) {
  const { name, phones, emails, organization, note, favorite, is_me } = fields
  return { Device: { command: {
    op: "contacts", action: "update", id, name, phones, emails, favorite, is_me,
    ...(organization !== undefined ? { organization } : {}),
    ...(note !== undefined ? { note } : {}),
  } } } satisfies DeviceRequest
}

export interface AirplaneState { readonly enabled: boolean; readonly wifi: boolean; readonly mobile: boolean; readonly bluetooth: boolean }
export interface DeviceNotificationsState { readonly do_not_disturb: boolean }

export type CameraFacing = "back" | "front" | "external"
export type CameraFlashMode = "off" | "auto" | "on" | "torch"
export type CameraCaptureMode = "photo" | "video"
export type CameraAgentPolicy = "allow" | "ask" | "deny"
export interface CameraResolution { readonly width: number; readonly height: number }
export interface CameraDevice {
  readonly id: string
  readonly name: string
  readonly facing: CameraFacing
  readonly resolutions: readonly CameraResolution[]
  readonly has_flash: boolean
  readonly min_zoom_tenths: number
  readonly max_zoom_tenths: number
  readonly rotation_degrees: number
}
export interface CameraSettings {
  readonly camera_id?: string
  readonly resolution?: CameraResolution
  readonly flash: CameraFlashMode
  readonly timer_seconds: number
  readonly zoom_tenths: number
  readonly mode: CameraCaptureMode
}
export interface CameraActivity {
  readonly in_use: boolean
  readonly recording: boolean
  readonly viewfinder_open: boolean
  readonly active_camera_id?: string
  readonly actor?: string
  readonly since_ms?: number
}
export type CameraMediaKind = "photo" | "video"
export interface CameraMediaItem {
  readonly path: string
  readonly name: string
  readonly kind: CameraMediaKind
  readonly mime_type: string
  readonly size_bytes: number
  readonly created_at_ms: number
  readonly width: number
  readonly height: number
  readonly duration_ms?: number
  readonly camera_id?: string
  readonly facing?: CameraFacing
}
export interface CameraPolicy { readonly allow_agents: CameraAgentPolicy }
export interface CameraState {
  readonly revision: number
  readonly cameras: readonly CameraDevice[]
  readonly settings: CameraSettings
  readonly active: CameraActivity
  readonly policy: CameraPolicy
  readonly save_dir: string
  readonly gallery: readonly CameraMediaItem[]
}
export type CameraCommand =
  | { readonly action: "status" | "list" | "stop_viewfinder" | "preview_frame" }
  | {
      readonly action: "set_settings"
      readonly camera_id?: string
      readonly lens?: CameraFacing
      readonly resolution?: CameraResolution
      readonly flash?: CameraFlashMode
      readonly timer_seconds?: number
      readonly zoom_tenths?: number
      readonly mode?: CameraCaptureMode
    }
  | { readonly action: "start_viewfinder"; readonly camera_id?: string; readonly lens?: CameraFacing }
  | {
      readonly action: "capture_photo"
      readonly camera_id?: string
      readonly lens?: CameraFacing
      readonly resolution?: CameraResolution
      readonly flash?: CameraFlashMode
      readonly timer_seconds?: number
      readonly zoom_tenths?: number
    }
  | {
      readonly action: "capture_video"
      readonly duration_seconds?: number
      readonly camera_id?: string
      readonly lens?: CameraFacing
      readonly resolution?: CameraResolution
      readonly flash?: CameraFlashMode
      readonly zoom_tenths?: number
    }
  | { readonly action: "gallery"; readonly limit?: number }
  | { readonly action: "read_media" | "delete_media"; readonly path: string }
  | { readonly action: "set_policy"; readonly allow_agents: CameraAgentPolicy }

export interface LocationState {
  readonly enabled: boolean
  readonly allow_agents: boolean
  readonly in_use: boolean
  readonly tracking: boolean
  readonly actor: string | null
  readonly interval_s: number | null
  readonly issue: string | null
}

/** The person's other devices that this phone signs in; only from the phone's own screen. */
export type SignInsCommand =
  | { readonly action: "status" | "disallow" }
  | { readonly action: "show_code" | "refuse"; readonly code: string }
  | { readonly action: "approve"; readonly code: string; readonly pin: string }
  | { readonly action: "allow"; readonly pin: string }
  | { readonly action: "sign_out"; readonly id: string }

/** `waiting`: turned on in a browser, not yet confirmed on this phone. */
export type SignInsPermission = "off" | "waiting" | "on"

export interface SignedInDevice {
  readonly id: string
  readonly device: string
  /** Absent when it is not known. */
  readonly place?: string
  readonly phone_name: string
  readonly signed_in_at: string
  readonly expires_at: string
}

export interface WaitingDevice {
  readonly code: string
  readonly device: string
  readonly place?: string
  readonly requested_at: string
  readonly expires_at: string
  readonly signed_in_for_days: number
  /** This phone approved it already; the device collects the sign-in by itself. */
  readonly approved: boolean
}

export type SignInsResult =
  | { readonly kind: "state"; readonly permission: SignInsPermission; readonly pin_configured: boolean; readonly devices: readonly SignedInDevice[] }
  | { readonly kind: "waiting"; readonly waiting: WaitingDevice }
  | { readonly kind: "approved" | "refused"; readonly device: string }
  | { readonly kind: "done" }

export type DeviceCommand =
  | ({ readonly op: "sign_ins" } & SignInsCommand)
  | { readonly op: "location"; readonly action: "status" | "stop" }
  | { readonly op: "location"; readonly action: "set_enabled"; readonly enabled: boolean }
  | { readonly op: "location"; readonly action: "set_agents"; readonly allowed: boolean }
  | { readonly op: "airplane" | "notifications"; readonly action: "status" }
  | { readonly op: "airplane"; readonly action: "set_enabled"; readonly enabled: boolean }
  | { readonly op: "notifications"; readonly action: "set_do_not_disturb"; readonly enabled: boolean }
  | { readonly op: "areas" }
  | ({ readonly op: "wifi" } & WifiCommand)
  | ({ readonly op: "bluetooth" } & BluetoothCommand)
  | ({ readonly op: "mobile" } & MobileCommand)
  | ({ readonly op: "sound" } & SoundCommand)
  | ({ readonly op: "display" } & DisplayCommand)
  | ({ readonly op: "power" } & PowerCommand)
  | ({ readonly op: "lock" } & DeviceLockCommand)
  | ({ readonly op: "contacts" } & ContactsCommand)
  | ({ readonly op: "camera" } & CameraCommand)
/** A type alias, so it is a kernel request (`{ [method]: unknown }`) as it stands. */
export type DeviceRequest = { readonly Device: { readonly command: DeviceCommand } }
