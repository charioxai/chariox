// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Shared selected-machine service visibility across Dock, Desktop, Apps grid, and Apps search.
// One rule: machine-service apps (Phone = voice modem, Messages = SMS modem, Camera = camera device)
// show only when the currently selected machine advertises that service. Contacts is universal
// (always visible on every machine; see docs/PERSON_CONTACTS_STORE_DESIGN_NOTE.md).
import { createContext, useCallback, useContext, useEffect, useMemo, useRef } from "react"
import {
  deviceAreasResource,
  messagesStatusResource,
  phoneStatusResource,
  type ClientStorage,
  type KernelId,
} from "@chariox/terminal-domain"

import { SelectedMachineContext } from "../selected-machine.js"
import { useOptionalResource } from "./use-resource.js"
import { StoreAvailable } from "./use-store-availability.js"

export type MachineServiceKey = "phone" | "messages" | "camera"

export interface MachineServices {
  readonly phone: boolean
  readonly messages: boolean
  readonly camera: boolean
}

export type MachineServicesMap = ReadonlyMap<KernelId, Partial<MachineServices>>

/** Built-in apps gated on a service advertised by the selected machine. Contacts is universal (never gated). */
export const MACHINE_SERVICE_APPS: Readonly<Record<string, MachineServiceKey>> = {
  phone: "phone",
  messages: "messages",
  camera: "camera",
}

export function isAppVisibleForMachine(
  app: { readonly id: string },
  services: Partial<MachineServices> | null | undefined,
): boolean {
  const required = MACHINE_SERVICE_APPS[app.id]
  if (!required) return true
  return services?.[required] === true
}

export const machineServicesStoragePrefix = "chariox.machine-services.v1:"

type StoredServicesRecord = Record<string, { readonly phone?: boolean; readonly messages?: boolean }>

const storageKey = (principal: string) => ({
  name: `${machineServicesStoragePrefix}${principal}`,
  serialize: (value: StoredServicesRecord) => JSON.stringify(value),
  parse: (raw: string): StoredServicesRecord | undefined => {
    try {
      const parsed = JSON.parse(raw) as unknown
      if (!parsed || typeof parsed !== "object" || Array.isArray(parsed)) return undefined
      const out: StoredServicesRecord = {}
      for (const [id, entry] of Object.entries(parsed as Record<string, unknown>)) {
        if (!id || !entry || typeof entry !== "object" || Array.isArray(entry)) continue
        const rec = entry as Record<string, unknown>
        const next: { phone?: boolean; messages?: boolean } = {}
        if (typeof rec.phone === "boolean") next.phone = rec.phone
        if (typeof rec.messages === "boolean") next.messages = rec.messages
        if (next.phone !== undefined || next.messages !== undefined) out[id] = next
      }
      return out
    } catch {
      return undefined
    }
  },
})

export function readRememberedMachineServices(storage: ClientStorage, principal: string | null): StoredServicesRecord {
  if (!principal) return {}
  return storage.read(storageKey(principal)) ?? {}
}

export const MachineServicesContext = createContext<MachineServicesMap | null>(null)

export function useMachineServices(
  storage: ClientStorage,
  principal: string | null,
  signals: {
    readonly voiceCapable: ReadonlySet<KernelId>
    readonly nonVoice: ReadonlySet<KernelId>
    readonly smsCapable: ReadonlySet<KernelId>
    readonly nonSms: ReadonlySet<KernelId>
  },
): MachineServicesMap {
  const { voiceCapable, nonVoice, smsCapable, nonSms } = signals
  const learnedRef = useRef<{
    storage: ClientStorage
    principal: string | null
    map: Map<KernelId, { phone?: boolean; messages?: boolean }>
  } | null>(null)
  if (!learnedRef.current || learnedRef.current.storage !== storage || learnedRef.current.principal !== principal) {
    const initial = new Map<KernelId, { phone?: boolean; messages?: boolean }>()
    for (const [id, entry] of Object.entries(readRememberedMachineServices(storage, principal))) {
      initial.set(id as KernelId, { ...entry })
    }
    learnedRef.current = { storage, principal, map: initial }
  }

  const merged = useMemo(() => {
    const map = new Map<KernelId, { phone?: boolean; messages?: boolean }>()
    for (const [id, entry] of learnedRef.current!.map) {
      map.set(id, { ...entry })
    }
    const setFlag = (id: KernelId, key: "phone" | "messages", value: boolean) => {
      const current = map.get(id) ?? {}
      if (current[key] === value) return
      map.set(id, { ...current, [key]: value })
    }
    for (const id of nonVoice) setFlag(id, "phone", false)
    for (const id of voiceCapable) setFlag(id, "phone", true)
    for (const id of nonSms) setFlag(id, "messages", false)
    for (const id of smsCapable) setFlag(id, "messages", true)
    learnedRef.current!.map = map
    return map as MachineServicesMap
  }, [storage, principal, voiceCapable, nonVoice, smsCapable, nonSms])

  // Persist non-sensitive per-machine capability booleans only (never numbers, unread counts, or rules)
  // so reloads keep the selected machine's service visibility with zero flash.
  useEffect(() => {
    if (!principal) return
    const current = readRememberedMachineServices(storage, principal)
    let changed = false
    const next: StoredServicesRecord = { ...current }
    for (const [id, entry] of merged) {
      const prev = current[id]
      const phone = entry.phone ?? prev?.phone
      const messages = entry.messages ?? prev?.messages
      if (phone === prev?.phone && messages === prev?.messages) continue
      const record: { phone?: boolean; messages?: boolean } = {}
      if (phone !== undefined) record.phone = phone
      if (messages !== undefined) record.messages = messages
      next[id] = record
      changed = true
    }
    if (changed) storage.write(storageKey(principal), next)
  }, [storage, principal, merged])

  return merged
}

export function useAppVisibility() {
  const selected = useContext(SelectedMachineContext)
  const servicesByKernel = useContext(MachineServicesContext)
  const store = useContext(StoreAvailable)
  const selectedId = selected?.kernel?.id ?? null
  const areas = useOptionalResource(deviceAreasResource, selectedId, undefined)
  const livePhone = useOptionalResource(phoneStatusResource, selectedId, undefined)
  const liveMessages = useOptionalResource(messagesStatusResource, selectedId, undefined)
  const advertised = selectedId && servicesByKernel ? servicesByKernel.get(selectedId) : undefined
  const areaAvailable = (area: string) =>
    areas.state === "data" && areas.data.some(row => row.area === area && row.availability.state === "available")
  const cameraAvailable = advertised?.camera ?? areaAvailable("camera")
  // Never fall back to `areaAvailable("modem")`: Linux ModemManager reports the modem area available
  // even on machines with no voice modem, which would flash Phone on then off when calls status settles.
  const phone = advertised?.phone
    ?? (livePhone.state === "data" ? livePhone.data.voice_capable : false)
  const messages = advertised?.messages
    ?? (liveMessages.state === "data" ? liveMessages.data.sms_capable : false)
  return useCallback(
    (app: { readonly id: string }) => (app.id === "store" ? store : isAppVisibleForMachine(app, { phone, messages, camera: cameraAvailable })),
    [store, phone, messages, cameraAvailable],
  )
}

const GATED_APP_IDS = new Set(["phone", "messages", "camera", "store"])

/**
 * Keeps already-painted Desktop and Dock icons in place when a capability-gated app (`phone`, `messages`,
 * `camera`, `store`) becomes visible after first paint on a fresh browser: late arrivals append at the end
 * until the next load (when remembered capabilities paint them in canonical order on frame 1). Switching
 * between two known machines resets to canonical order for the newly selected machine.
 */
export function useStableVisibleOrder<T>(
  items: readonly T[],
  idOf: (item: T) => string,
  userOrderKey?: string,
): readonly T[] {
  const machineId = useContext(SelectedMachineContext)?.kernel?.id ?? null
  const stateRef = useRef<{
    machineId: KernelId | null
    userOrderKey: string | undefined
    initial: Set<string>
    late: string[]
  } | null>(null)
  const currentIds = items.map(idOf)
  const switchedMachine = Boolean(
    stateRef.current && stateRef.current.machineId !== null && machineId !== null && stateRef.current.machineId !== machineId,
  )
  const userReordered = Boolean(stateRef.current && stateRef.current.userOrderKey !== userOrderKey)
  if (!stateRef.current || switchedMachine || userReordered) {
    stateRef.current = { machineId, userOrderKey, initial: new Set(currentIds), late: [] }
  } else {
    if (stateRef.current.machineId === null && machineId !== null) stateRef.current.machineId = machineId
    const { initial, late } = stateRef.current
    for (const id of currentIds) {
      if (!initial.has(id) && !late.includes(id)) {
        if (GATED_APP_IDS.has(id)) late.push(id)
        else initial.add(id)
      }
    }
  }
  const late = stateRef.current.late
  if (late.length === 0) return items
  const lateSet = new Set(late)
  const head: T[] = []
  const lateById = new Map<string, T>()
  for (const item of items) {
    const id = idOf(item)
    if (lateSet.has(id)) lateById.set(id, item)
    else head.push(item)
  }
  if (lateById.size === 0) return items
  const tail: T[] = []
  for (const id of late) {
    const item = lateById.get(id)
    if (item) tail.push(item)
  }
  return [...head, ...tail]
}
