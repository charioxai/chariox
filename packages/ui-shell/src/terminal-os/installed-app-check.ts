// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Asks a machine whether an App that has no window on the desk is really gone. Loaded with the first such notice a person opens.
import type { KernelId, Navigator } from "@chariox/terminal-domain"
import { appInstallationsResource, type AppInstallationRecord } from "@chariox/terminal-domain/dist/data/app-dev-mode-resource.js"

/** `background`: installed, but without a window. `unknown`: no answer yet, or an App whose window the page has still to hear of. */
export type InstalledAppAnswer = "removed" | "background" | "unknown"

function answerOf(installations: readonly AppInstallationRecord[], appId: string): InstalledAppAnswer {
  const installationId = appId.startsWith("install:") ? appId.slice("install:".length).trim() : ""
  const active = installations.filter(app => app.hasActiveRelease && (app.appId === appId || (installationId.length > 0 && app.installationId === installationId)))
  if (active.length === 0) return "removed"
  return active.some(app => app.hasView !== false) ? "unknown" : "background"
}

export function askInstalledApp(navigator: Pick<Navigator, "watchKernelResource" | "data">, kernelId: KernelId, appId: string, patienceMs = 5_000): Promise<InstalledAppAnswer> {
  return new Promise(resolve => {
    let stop: (() => void) | null = null, done = false
    // What this page remembers is shown first, inside the call, and can be old. Any list after it is current: the machine's answer, or
    // at once the copy that another view of the same feed keeps up to date.
    let old = navigator.data?.view(appInstallationsResource, kernelId, undefined).state === "data"
    const finish = (answer: InstalledAppAnswer) => { if (done) return; done = true; clearTimeout(timer); stop?.(); resolve(answer) }
    const timer = setTimeout(() => finish("unknown"), patienceMs)
    const watching = navigator.watchKernelResource(kernelId, appInstallationsResource, undefined, {}, installations => {
      if (old) { old = false; return }
      finish(answerOf(installations, appId))
    })
    if (done) watching(); else stop = watching
  })
}
