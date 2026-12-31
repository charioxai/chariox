// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { wifiSelection } from "@chariox/kernel-client/wifi-panel"
// Data layer hooks for Settings > Wi-Fi (o#2103 Device Wi-Fi + o#2110 `device_areas` / `device_area` kernel feed).
// Zero polling: the kernel pushes area and Wi-Fi changes while the view watches them.
import { useEffect, useMemo, useRef, useState } from "react"
import type { WifiJoinChoice, WifiState } from "@chariox/kernel-client/device"
import {
  deviceWifiResource,
  type KernelId,
  type Navigator,
  type VaultEntry,
} from "@chariox/terminal-domain"
import { vaultEntriesResource } from "@chariox/terminal-domain/vault"
import { deviceRefusal, startKernelDevice } from "@chariox/terminal-domain/device"

import { reportBackgroundReadError, reportUiError } from "../ui-error.js"
import { useDataStore } from "./data-context.js"
import { useAction } from "./use-action.js"
import { useResource } from "./use-resource.js"

export const WIFI_JOIN_TIMEOUT_MS = 45_000

export type WifiActionOutcome =
  | { readonly ok: true }
  | { readonly ok: false; readonly code: string | null; readonly message: string }

export type WifiPasswordJoinOutcome =
  | { readonly ok: true; readonly passwordRef: string }
  | { readonly ok: false; readonly code: string | null; readonly message: string; readonly passwordRef?: string }

export interface DeviceWifiController {
  readonly state: WifiState | null
  readonly absent: boolean
  readonly absentReason: string | null
  readonly readError: boolean
  readonly busy: boolean
  readonly scanning: boolean
  readonly joiningSsid: string | null
  readonly setEnabled: (enabled: boolean) => Promise<WifiActionOutcome>
  readonly scan: () => Promise<WifiActionOutcome>
  readonly connect: (ssid: string, choice?: WifiJoinChoice) => Promise<WifiActionOutcome>
  readonly connectWithPassword: (ssid: string, password: string, replaceId?: string | null) => Promise<WifiPasswordJoinOutcome>
  readonly forget: (ssid: string) => Promise<WifiActionOutcome>
  readonly refresh: () => Promise<WifiActionOutcome>
}

function withJoinTimeout<T>(work: Promise<T>, message: string): Promise<T> {
  let timer: ReturnType<typeof setTimeout> | undefined
  const timeout = new Promise<never>((_, reject) => {
    timer = setTimeout(() => reject(new Error(message)), WIFI_JOIN_TIMEOUT_MS)
  })
  return Promise.race([work, timeout]).finally(() => {
    if (timer !== undefined) clearTimeout(timer)
  })
}

function isVaultLockedError(error: unknown): boolean {
  const code = typeof error === "object" && error !== null && "code" in error ? (error as { code?: unknown }).code : undefined
  if (code === "vault_locked" || code === "wifi_vault_locked") return true
  const message = error instanceof Error ? error.message : String(error)
  return /\b(?:wifi_)?vault_locked\b|vault is locked/i.test(message)
}

async function saveWifiPassword(
  navigator: Navigator,
  kernelId: KernelId,
  ssid: string,
  password: string,
  replaceId?: string | null,
): Promise<string> {
  const request = replaceId
    ? { OwnerVault: { action: "replace", id: replaceId, value: password } }
    : {
      OwnerVault: {
        action: "create",
        name: `Wi-Fi ${ssid}`,
        kind: "Password",
        use_binding: { target: { kind: "wifi", ssid }, value_kind: "secret" },
        value: password,
      },
    }
  const response = await navigator.requestKernel(kernelId, request) as Record<string, unknown>
  const result = (response.OwnerVault as { result?: { action?: unknown; id?: unknown } } | undefined)?.result
  if (result?.action !== "saved" || typeof result.id !== "string" || result.id.length === 0) {
    throw new Error(`Could not save the password for ${ssid}. Try again.`)
  }
  return result.id
}

/** Only subscribe to value-free metadata when the kernel asks the owner to choose. */
export function useDeviceWifiVaultEntries(
  navigator: Navigator,
  kernelId: KernelId,
  ssid: string | null,
): readonly VaultEntry[] {
  const view = useResource(vaultEntriesResource, kernelId, undefined)
  useEffect(() => {
    if (ssid === null) return
    return navigator.watchKernelResource(kernelId, vaultEntriesResource, undefined, {}, () => {})
  }, [navigator, kernelId, ssid])
  const entries = view.state === "data" ? view.data : undefined
  return useMemo(() => (entries ?? []).filter(entry => entry.wifiSsid === ssid), [entries, ssid])
}

/**
 * Watches `device_area` (`{ area: "network" }`) while the Wi-Fi page is visible (zero polling) and
 * sends typed `Device { op: "wifi", ... }` actions whose returned `WifiState` updates the store directly.
 */
export function useDeviceWifi(
  navigator: Navigator,
  kernelId: KernelId,
  active: boolean,
): DeviceWifiController {
  const store = useDataStore()
  const view = useResource(deviceWifiResource, kernelId, undefined)
  const service = useMemo(
    () => startKernelDevice((id, request) => navigator.requestKernel(id, request)),
    [navigator],
  )
  const [scanning, setScanning] = useState(false)
  const [joiningSsid, setJoiningSsid] = useState<string | null>(null)
  const [unavailable, setUnavailable] = useState<{
    readonly kernel: KernelId
    readonly kind: "absent" | "unavailable"
    readonly reason: string | null
  } | null>(null)
  const state = view.state === "data" ? view.data : null

  useEffect(() => {
    if (!active) return
    return navigator.watchKernelResource(kernelId, deviceWifiResource, undefined, { area: "network" }, () => {})
  }, [navigator, kernelId, active])

  // The feed delivers values only. A machine with NetworkManager but no Wi-Fi radio refuses with
  // `wifi_absent`, so resolve a cold panel once without replacing a newer feed value (as useMobileArea does).
  // Keep a resolved unavailable state when the Settings window loses focus (`active: true -> false`)
  // while remaining visible beside another desktop window.
  useEffect(() => {
    if (state || store.view(deviceWifiResource, kernelId, undefined).state === "data") {
      setUnavailable(null)
      return
    }
    setUnavailable(prev => prev?.kernel === kernelId ? prev : null)
    if (!active || typeof navigator.requestKernel !== "function") return
    let current = true
    void service.wifi.status(kernelId).then(value => {
      if (current) {
        setUnavailable(null)
        if (store.view(deviceWifiResource, kernelId, undefined).state !== "data") {
          store.put(deviceWifiResource, kernelId, undefined, value)
        }
      }
    }, error => {
      if (!current) return
      const refusal = deviceRefusal(error, "")
      if (refusal.code === "wifi_absent") {
        setUnavailable({ kernel: kernelId, kind: "absent", reason: refusal.text || null })
        return
      }
      reportBackgroundReadError("device.wifi.status", error)
      setUnavailable({ kernel: kernelId, kind: "unavailable", reason: null })
    })
    return () => { current = false }
  }, [active, kernelId, state, store, service, navigator])

  const lastOutcome = useRef<WifiActionOutcome>({ ok: true })

  const runWifi = useAction("device.wifi.action", async (
    work: () => Promise<WifiState>,
    fallback: string,
    onDone?: () => void,
  ) => {
    try {
      const next = await work()
      store.put(deviceWifiResource, kernelId, undefined, next)
      lastOutcome.current = { ok: true }
    } catch (error) {
      reportUiError("device.wifi.action", error)
      const refused = deviceRefusal(error, fallback)
      lastOutcome.current = { ok: false, code: refused.code, message: refused.text }
    } finally {
      onDone?.()
    }
  })

  const execute = async (work: () => Promise<WifiState>, fallback: string, onDone?: () => void): Promise<WifiActionOutcome> => {
    const started = await runWifi.run(work, fallback, onDone)
    if (!started) return { ok: false, code: null, message: "Wait for the current Wi-Fi change to finish." }
    return lastOutcome.current
  }

  const activeUnavailable = unavailable?.kernel === kernelId && !state ? unavailable : null

  return {
    state,
    absent: activeUnavailable?.kind === "absent",
    absentReason: activeUnavailable?.kind === "absent" ? activeUnavailable.reason : null,
    readError: activeUnavailable?.kind === "unavailable",
    busy: runWifi.busy,
    scanning,
    joiningSsid,
    setEnabled: enabled => execute(
      () => service.wifi.setEnabled(kernelId, enabled),
      enabled ? "Could not turn Wi-Fi on. Try again." : "Could not turn Wi-Fi off. Try again.",
    ),
    scan: () => {
      setScanning(true)
      return execute(
        () => service.wifi.scan(kernelId),
        "Could not scan for Wi-Fi networks. Try again.",
        () => setScanning(false),
      )
    },
    connect: (ssid, choice) => {
      setJoiningSsid(ssid)
      return execute(
        () => withJoinTimeout(
          service.wifi.connect(kernelId, ssid, choice, wifiSelection(ssid).selection_id),
          `Could not confirm the connection to ${ssid}.`,
        ),
        `Could not join ${ssid}. Try again.`,
        () => setJoiningSsid(null),
      )
    },
    connectWithPassword: async (ssid, password, replaceId) => {
      setJoiningSsid(ssid)
      let savedId: string | undefined
      const outcome = await execute(
        async () => {
          try {
            savedId = await withJoinTimeout(
              saveWifiPassword(navigator, kernelId, ssid, password, replaceId),
              `Could not save the password for ${ssid}. Try again.`,
            )
          } catch (error) {
            if (isVaultLockedError(error)) {
              throw new Error("Unlock the Vault and try joining again. (code=wifi_vault_locked retryable=false)")
            }
            throw error
          }
          return withJoinTimeout(
            service.wifi.connect(kernelId, ssid, { password_ref: savedId }, wifiSelection(ssid).selection_id),
            `Could not confirm the connection to ${ssid}.`,
          )
        },
        `Could not join ${ssid}. Try again.`,
        () => setJoiningSsid(null),
      )
      if (outcome.ok) return { ok: true, passwordRef: savedId! }
      return savedId ? { ...outcome, passwordRef: savedId } : outcome
    },
    forget: ssid => execute(
      () => service.wifi.forget(kernelId, ssid),
      `Could not forget ${ssid}. Try again.`,
    ),
    refresh: async () => {
      setUnavailable(prev => prev?.kernel === kernelId ? null : prev)
      const outcome = await execute(
        () => service.wifi.status(kernelId),
        "Could not read Wi-Fi status. Try again.",
      )
      if (!outcome.ok && store.view(deviceWifiResource, kernelId, undefined).state !== "data") {
        if (outcome.code === "wifi_absent") {
          setUnavailable({ kernel: kernelId, kind: "absent", reason: outcome.message || null })
        } else {
          setUnavailable({ kernel: kernelId, kind: "unavailable", reason: null })
        }
      }
      return outcome
    },
  }
}
