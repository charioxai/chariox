// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Opens the App a notice came from, or says in the person's words why it cannot.
import { useCallback, useRef } from "react"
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

/** `offline` and `no-access`: the machine can't be asked. `asking`: it is being asked now. */
export type MissingAppState = InstalledAppAnswer | "offline" | "unreachable" | "no-access" | "asking"

/** How long an answer may take before the notice says that the machine is being asked. */
const askingWordsMs = 150

/** What is known the moment a notice is pressed, from the state the page already shows for the machine. */
function stateNow(kernel: OutlineKernel | undefined): Exclude<MissingAppState, InstalledAppAnswer> {
  switch (kernel?.connectivity.state) {
    case "offline": return "offline"
    case "unreachable": return "unreachable"
    case "access-expired": return "no-access"
    default: return "asking"
  }
}

export function missingAppText(appId: string, appName: string | null | undefined, machine: string | undefined, answer: MissingAppState): string {
  const where = machine?.trim() || "this machine", app = shownAppName(appId, appName) ?? "This App"
  if (answer === "removed") return `${app} is no longer installed on ${where}.`
  if (answer === "background") return `${app} has no window to open. It is installed on ${where}.`
  if (answer === "offline") return `${where} is offline. ${app} can’t be opened now.`
  if (answer === "unreachable") return `${where} can’t be reached. ${app} can’t be opened now.`
  if (answer === "no-access") return `Your access to ${where} has ended. ${app} can’t be opened now.`
  if (answer === "asking") return `Looking for ${app} on ${where}…`
  return `The Apps on ${where} have not loaded yet. Try again in a moment.`
}

export function useNotificationAppOpener(navigator: Pick<Navigator, "watchKernelResource" | "data">, machineApps: readonly MachineAppEntry[], kernels: readonly OutlineKernel[], openAppView: OpenAppView, notify: (message: string) => void, withdraw: (message: string) => void): (kernelId: KernelId, appId: string, item?: OpenAppItem) => boolean {
  // The question that is open now: pressing its notice again waits for the same answer, and another notice takes its place.
  const asking = useRef<{ readonly question: string; words: string | null } | null>(null)
  return useCallback((kernelId, appId, item) => {
    const found = resolveNotificationAppEntry(machineApps, kernelId, appId)
    if (!found) {
      const kernel = kernels.find(other => other.id === kernelId), question = JSON.stringify([kernelId, appId]), known = stateNow(kernel)
      const say = (answer: MissingAppState) => { notify(missingAppText(appId, item?.appName, kernel?.name, answer)) }
      if (known !== "asking") { asking.current = null; say(known); return false }
      if (asking.current?.question === question) return false
      const open: NonNullable<typeof asking.current> = { question, words: null }
      asking.current = open
      // The page mostly knows the answer already; only a real wait gets words of its own, still within the press.
      const waiting = setTimeout(() => { if (asking.current === open) { open.words = missingAppText(appId, item?.appName, kernel?.name, "asking"); notify(open.words) } }, askingWordsMs)
      // The desk lists only Apps with a window, so the machine itself has to say whether this one is gone.
      const settle = (answer: InstalledAppAnswer) => { clearTimeout(waiting); if (asking.current === open) { asking.current = null; say(answer) } }
      void import("./installed-app-check.js").then(check => check.askInstalledApp(navigator, kernelId, appId)).then(settle, () => { settle("unknown") })
      return false
    }
    // Nobody waits for that answer any more, so its words go too.
    if (asking.current?.words) withdraw(asking.current.words)
    asking.current = null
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
  }, [navigator, machineApps, kernels, openAppView, notify, withdraw])
}
