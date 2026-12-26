// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Browser choices for existing shell views.
import type { ClientStorage, ClientStorageKey, ClientStorageWrite } from "@chariox/terminal-domain"

/**
 * Device settings sections in Debian / GNOME Mobile order (row 1041).
 * Same code for every selected machine (phone, laptop, desktop, server): each hardware section
 * appears only when backed by a real available capability from `device_areas`; About always appears.
 * Contacts is intentionally excluded: Contacts stays an App, never a Settings section.
 */
export const deviceSettingsSections = [
  "wifi",
  "mobile",
  "bluetooth",
  "sound",
  "display",
  "power",
  "location",
  "about",
] as const
export type DeviceSettingsSection = typeof deviceSettingsSections[number]
export const phoneSettingsSections = deviceSettingsSections
export type PhoneSettingsSection = DeviceSettingsSection

export function deviceSectionsForAreas(
  areas: readonly { readonly area: string; readonly availability: { readonly state: string } }[] | null | undefined,
): readonly DeviceSettingsSection[] {
  const available = new Set(
    (areas ?? [])
      .filter(entry => entry.area !== "contacts" && entry.availability.state === "available")
      .map(entry => entry.area),
  )
  const list: DeviceSettingsSection[] = []
  if (available.has("network")) list.push("wifi")
  if (available.has("modem")) list.push("mobile")
  if (available.has("bluetooth")) list.push("bluetooth")
  if (available.has("sound")) list.push("sound")
  if (available.has("display")) list.push("display")
  if (available.has("power")) list.push("power")
  if (areas?.some(entry => entry.area === "location")) list.push("location")
  list.push("about")
  return list
}

/** Settings' Chariox sections in their order: the list the window draws and a saved choice is checked against.
 *  Archived Rooms and Addresses are drawn by the (lazy) Settings window after Dictation and never saved, so their ids stay off the first load. */
export const settingsSections = ["appearance", "notification-settings", "machines", "lock", "updates", "apps", "accounts", "dictation", "extensions", "skills", "slices"] as const
export type WorkspaceSettingsSection = typeof settingsSections[number]
export const allSettingsSections = [...deviceSettingsSections, ...settingsSections] as const
export type SettingsSection = typeof allSettingsSections[number] | "archived" | "addresses"
const deviceSectionSet: readonly string[] = deviceSettingsSections
const sections: readonly string[] = allSettingsSections
export const isDeviceSettingsSection = (value: SettingsSection): value is DeviceSettingsSection => deviceSectionSet.includes(value)
export const isPhoneSettingsSection = isDeviceSettingsSection
export const isSettingsSection = (value: string): value is SettingsSection => sections.includes(value)
export const settingsSectionStorageName = "chariox.os.v1.settings-section"
const settingsKey: ClientStorageKey<SettingsSection> = {
  name: settingsSectionStorageName,
  parse: value => isSettingsSection(value) ? value : undefined,
  serialize: value => value,
}

export const loadSettingsSection = (storage: ClientStorage): SettingsSection | undefined => storage.read(settingsKey)
export const saveSettingsSection = (storage: ClientStorage, value: SettingsSection): ClientStorageWrite => storage.write(settingsKey, value)

export const deviceLockKernelStorageName = (principal: string): string => `chariox.os.v1.device-lock-kernel.${principal}`
const deviceLockKernelKey = (principal: string): ClientStorageKey<string> => ({
  name: deviceLockKernelStorageName(principal),
  parse: value => value.trim() ? value : undefined,
  serialize: value => value,
})
export const loadDeviceLockKernel = (storage: ClientStorage, principal: string): string | undefined => storage.read(deviceLockKernelKey(principal))
export const saveDeviceLockKernel = (storage: ClientStorage, principal: string, kernelId: string): ClientStorageWrite => storage.write(deviceLockKernelKey(principal), kernelId)
const stopWithoutAskingKey: ClientStorageKey<boolean> = {
  name: "chariox.os.v1.stop-without-asking",
  parse: value => value === "true" ? true : value === "false" ? false : undefined,
  serialize: String,
}
/** The person chose "Don't ask again" on the Stop popup: a Stop ends what the agent waits on without asking. */
export const loadStopWithoutAsking = (storage: ClientStorage): boolean => storage.read(stopWithoutAskingKey) === true
export const saveStopWithoutAsking = (storage: ClientStorage, value: boolean): ClientStorageWrite => storage.write(stopWithoutAskingKey, value)

export type NotificationAgentKind = "room_agent" | "assistant" | "chariox"

export interface NotificationKindPreference {
  readonly enabled: boolean
  readonly banner: boolean
  readonly sound: boolean
}

export interface NotificationDeliveryPreferences {
  readonly kinds: Readonly<Record<NotificationAgentKind, NotificationKindPreference>>
  readonly appSound: Readonly<Record<string, boolean>>
}

export const defaultNotificationDeliveryPreferences: NotificationDeliveryPreferences = {
  kinds: {
    room_agent: { enabled: true, banner: true, sound: true },
    assistant: { enabled: true, banner: true, sound: true },
    chariox: { enabled: true, banner: true, sound: true },
  },
  appSound: {},
}

function readKindPreference(raw: unknown, fallback: NotificationKindPreference): NotificationKindPreference {
  if (!raw || typeof raw !== "object") return fallback
  const obj = raw as Record<string, unknown>
  return {
    enabled: typeof obj.enabled === "boolean" ? obj.enabled : fallback.enabled,
    banner: typeof obj.banner === "boolean" ? obj.banner : fallback.banner,
    sound: typeof obj.sound === "boolean" ? obj.sound : fallback.sound,
  }
}

export const notificationPreferencesStorageName = (principal: string): string => `chariox.os.v1.notification-prefs.${principal}`

const notificationPreferencesKey = (principal: string): ClientStorageKey<NotificationDeliveryPreferences> => ({
  name: notificationPreferencesStorageName(principal),
  parse: raw => {
    try {
      const parsed = JSON.parse(raw) as Record<string, unknown>
      if (!parsed || typeof parsed !== "object") return undefined
      const kindsRaw = parsed.kinds && typeof parsed.kinds === "object" ? parsed.kinds as Record<string, unknown> : {}
      const appSoundRaw = parsed.appSound && typeof parsed.appSound === "object" ? parsed.appSound as Record<string, unknown> : {}
      const appSound: Record<string, boolean> = {}
      for (const [key, value] of Object.entries(appSoundRaw)) {
        if (typeof value === "boolean") appSound[key] = value
      }
      return {
        kinds: {
          room_agent: readKindPreference(kindsRaw.room_agent, defaultNotificationDeliveryPreferences.kinds.room_agent),
          assistant: readKindPreference(kindsRaw.assistant, defaultNotificationDeliveryPreferences.kinds.assistant),
          chariox: readKindPreference(kindsRaw.chariox, defaultNotificationDeliveryPreferences.kinds.chariox),
        },
        appSound,
      }
    } catch {
      return undefined
    }
  },
  serialize: value => JSON.stringify(value),
})

export const loadNotificationPreferences = (storage: ClientStorage, principal: string | null): NotificationDeliveryPreferences =>
  storage.read(notificationPreferencesKey(principal ?? "local")) ?? defaultNotificationDeliveryPreferences

export const saveNotificationPreferences = (
  storage: ClientStorage,
  principal: string | null,
  value: NotificationDeliveryPreferences,
): ClientStorageWrite => storage.write(notificationPreferencesKey(principal ?? "local"), value)
