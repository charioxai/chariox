// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Browser test harness for apps/ui/phone-cold-start.test.mjs, kept in TypeScript so
// every shell port (including LinkCarriers) is checked against the real interface at compile time.
import {
  createDataStore,
  startNavigator,
  type KernelEventRecord,
  type KernelId,
  type KernelLink,
  type KernelLinkStatus,
  type NavigatorDeps,
} from "@chariox/terminal-domain"
import { builtInLook } from "@chariox/terminal-os-model"
import { startTerminalOs } from "@chariox/ui-shell"
import { browserClientStorage } from "@chariox/ui-web-platform/browser-client-storage"
import type { LinkCarrier, LinkCarriers } from "@chariox/ui-web-platform/link-carriers"

type TerminalOsArgs = Parameters<typeof startTerminalOs>[1]

const phoneId = "phone-1" as KernelId
const lockState = {
  pin_configured: true,
  pin_length: 4,
  locked: false,
  chariox_locked: false,
  shell_locked: false,
  screen_blanked: false,
  failed_attempts: 0,
  enforced_for_client: true,
}

const eventListeners = new Set<(event: KernelEventRecord) => void>()
const statusListeners = new Set<(status: KernelLinkStatus) => void>()
const linkStatus: KernelLinkStatus = { state: "ready", protocol: 1100 }
const emit = (event: KernelEventRecord) => {
  for (const listener of [...eventListeners]) listener(event)
}

const lockResourceEvent = (revision: string): KernelEventRecord =>
  ({
    event: "kernel_resource_changed",
    resource: "device_area",
    params: { area: "lock" },
    revision,
    body: { snapshot: { data: { result: { op: "lock", lock: lockState } } } },
  }) as KernelEventRecord

const link: KernelLink = {
  kernelId: phoneId,
  status: () => linkStatus,
  onStatus: listener => {
    statusListeners.add(listener)
    return () => {
      statusListeners.delete(listener)
    }
  },
  onEvent: listener => {
    eventListeners.add(listener)
    return () => {
      eventListeners.delete(listener)
    }
  },
  watchRoomList: async () => {},
  watchSession: async () => {},
  unwatchSession: async () => {},
  openUiSurface: async () => "ui-surface-subscription",
  watchResources: async watches => {
    queueMicrotask(() => {
      for (const watch of watches) {
        const area = (watch.params as { readonly area?: string } | undefined)?.area
        if (watch.resource === "device_area" && area === "lock") {
          emit(lockResourceEvent("r1"))
        }
      }
    })
    return []
  },
  send: async <TResponse,>(request: Record<string, unknown>): Promise<TResponse> => {
    const dev = (request.Device as { readonly command?: { readonly op?: string } } | undefined)?.command
    if (dev?.op === "lock") return { Device: { result: { op: "lock", lock: lockState } } } as TResponse
    if (dev?.op === "battery") return { Device: { result: { op: "battery", battery: { percent: 84, charging: false, present: true } } } } as TResponse
    if (dev?.op === "wifi") return { Device: { result: { op: "wifi", wifi: { enabled: true, connected: true, ssid: "Home" } } } } as TResponse
    if (dev?.op === "mobile") return { Device: { result: { op: "mobile", mobile: { available: false } } } } as TResponse
    if (dev?.op === "notifications") return { Device: { result: { op: "notifications", notifications: { do_not_disturb: false } } } } as TResponse
    if ("ListSessions" in request) return { SessionsListed: { sessions: [] } } as TResponse
    if ("GetPersonInbox" in request) return { PersonInbox: { cards: [], mutes: [], app_rules: [] } } as TResponse
    if ("ListAppInstallations" in request) return { AppInstallations: { installations: [], next_cursor: null } } as TResponse
    if ("ListAssistants" in request) return { Assistants: { assistants: [] } } as TResponse
    if ("GetMachineInfo" in request) {
      return { MachineInfo: { machine_id: "phone", display_name: "Phone", hostname: "phone", os: "linux", arch: "aarch64" } } as TResponse
    }
    if ("ListProviders" in request) return { ProvidersListed: { providers: [] } } as TResponse
    if ("ListComponentUpdates" in request) return { ComponentUpdatesListed: { entries: [] } } as TResponse
    return {} as TResponse
  },
  close: async () => {},
}

const directory: NavigatorDeps["directory"] = {
  list: async () => [
    {
      kernelId: phoneId,
      displayName: "Phone",
      issuer: "cloud",
      presence: "online",
      localProtocol: 1100,
    },
  ],
  onChanged: () => () => {},
}

const identity: TerminalOsArgs["identity"] = {
  principal: async () => "person-1",
  lastPrincipal: () => "person-1",
  userId: () => null,
}

const themeId = document.documentElement.dataset.theme === "dark" ? "catppuccin-mocha" : "original"
const lookValue = builtInLook(themeId)
const look: TerminalOsArgs["look"] = {
  current: () => lookValue,
  subscribe: () => () => {},
  changeLayout: () => {},
  reset: () => {},
  document: () => new Promise(() => {}),
}

const emptyLinkCarriers: readonly LinkCarrier[] = []
const linkCarriers: LinkCarriers = {
  snapshot: () => emptyLinkCarriers,
  subscribe: () => () => {},
  setMode: async () => {},
}

const storage = browserClientStorage()
const data = createDataStore({ principal: "person-1", persistence: null })
const navigator = startNavigator({ directory, openKernelLink: () => link, data })

startTerminalOs(document, {
  identity,
  storage,
  navigator,
  data,
  look,
  localKernelId: phoneId,
  linkCarriers,
})

setTimeout(() => {
  emit(lockResourceEvent("r2"))
}, 100)
