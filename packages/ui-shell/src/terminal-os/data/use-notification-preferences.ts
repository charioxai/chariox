// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Per-principal notification preferences (agent/system kinds + per-App sound) backed by ClientStorage with live in-tab sync.
import { useCallback, useEffect, useState } from "react"
import type { ClientStorage } from "@chariox/terminal-domain"
import {
  defaultNotificationDeliveryPreferences,
  loadNotificationPreferences,
  saveNotificationPreferences,
  type NotificationDeliveryPreferences,
} from "@chariox/terminal-os-model"

const listeners = new Set<() => void>()

export function notifyNotificationPreferencesChanged(): void {
  for (const listener of listeners) listener()
}

export function useNotificationPreferences(
  storage: ClientStorage | undefined,
  principal: string | null,
): readonly [NotificationDeliveryPreferences, (update: (current: NotificationDeliveryPreferences) => NotificationDeliveryPreferences) => void] {
  const [prefs, setPrefs] = useState<NotificationDeliveryPreferences>(() =>
    storage ? loadNotificationPreferences(storage, principal) : defaultNotificationDeliveryPreferences,
  )
  useEffect(() => {
    const refresh = () => setPrefs(storage ? loadNotificationPreferences(storage, principal) : defaultNotificationDeliveryPreferences)
    refresh()
    listeners.add(refresh)
    return () => { listeners.delete(refresh) }
  }, [storage, principal])
  const update = useCallback((fn: (current: NotificationDeliveryPreferences) => NotificationDeliveryPreferences) => {
    if (!storage) return
    const next = fn(loadNotificationPreferences(storage, principal))
    saveNotificationPreferences(storage, principal, next)
    setPrefs(next)
    notifyNotificationPreferencesChanged()
  }, [storage, principal])
  return [prefs, update] as const
}
