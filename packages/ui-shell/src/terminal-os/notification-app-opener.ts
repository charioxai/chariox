// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Opens the App a notice came from, or says in the person's words why it cannot.
import { useCallback } from "react"
import type { AppWindowMode, KernelId, Navigator, OutlineKernel } from "@chariox/terminal-domain"
import type { InstalledAppAnswer } from "./installed-app-check.js"
import type { MachineAppEntry } from "./machine-apps.js"
import { resolveNotificationAppEntry } from "./notification-center/open-inbox-target.js"
import type { OpenAppItem } from "./pane-turn-info.js"

type OpenAppView = (kernelId: KernelId, installationId: string, name: string, windowMode?: AppWindowMode, navigation?: { readonly route: string; readonly params: Record<string, string>; readonly nonce: number }) => void

/** The App's name as the notice shows it, or `null` when the notice only knows an internal id. */
function shownAppName(appId: string, appName: string | null | undefined): string | null {
  const name = appName?.trim() ?? ""
  if (!name || name === appId || /^[\w-]+(?:\.[\w-]+){2,}$/.test(name)) return null
  const installationId = appId.startsWith("install:") ? appId.slice("install:".length).trim().toLowerCase() : null
  return installationId !== null && installationId.replace(/^inst[-_]/, "") === name.toLowerCase().replace(/^inst[-_]/, "") ? null : name
}

export function missingAppText(appId: string, appName: string | null | undefined, machine: string | undefined, answer: InstalledAppAnswer): string {
  const where = machine?.trim() || "this machine", app = shownAppName(appId, appName) ?? "This App"
  if (answer === "removed") return `${app} is no longer installed on ${where}.`
  if (answer === "background") return `${app} has no window to open. It is installed on ${where}.`
  return `The Apps on ${where} have not loaded yet. Try again in a moment.`
}

export function useNotificationAppOpener(navigator: Pick<Navigator, "watchKernelResource" | "data">, machineApps: readonly MachineAppEntry[], kernels: readonly OutlineKernel[], openAppView: OpenAppView, notify: (message: string) => void): (kernelId: KernelId, appId: string, item?: OpenAppItem) => boolean {
  return useCallback((kernelId, appId, item) => {
    const found = resolveNotificationAppEntry(machineApps, kernelId, appId)
    if (!found) {
      // The desk lists only Apps with a window, so the machine itself has to say whether this one is gone.
      const say = (answer: InstalledAppAnswer) => { notify(missingAppText(appId, item?.appName, kernels.find(kernel => kernel.id === kernelId)?.name, answer)) }
      void import("./installed-app-check.js").then(check => check.askInstalledApp(navigator, kernelId, appId)).then(say, () => { say("unknown") })
      return false
    }
    const params: Record<string, string> = {}
    if (item?.itemId) params.itemId = item.itemId
    if (item?.itemData && typeof item.itemData === "object") {
      for (const [k, v] of Object.entries(item.itemData as Record<string, unknown>)) {
        if (typeof v === "string" && v.length > 0) params[k] = v
      }
    }
    const navigation = Object.keys(params).length > 0 ? { route: "/item", params, nonce: Date.now() } : undefined
    openAppView(found.kernelId, found.installationId, found.name, found.windowMode, navigation)
    return true
  }, [navigator, machineApps, kernels, openAppView, notify])
}
