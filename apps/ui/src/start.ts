// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { isLocalUiBootCandidate } from "@chariox/ui-web-platform/local-ui-boot"
import { connectLocalUi } from "@chariox/ui-web-platform/local-ui-session"
import { isFailedLoad, mayReloadForScreens, startLoadFailedEvent } from "./start-reload.js"

/** How long a page that is otherwise ready waits for the parts it draws on demand. A part that takes longer goes on loading. */
const onDemandWaitMs = 10_000

export async function startTerminalOs(document: Document, onFailure = showTerminalStartupFailure): Promise<void> {
  const local = isLocalUiBootCandidate(document.location, document.documentElement)
  try {
    // Exchange the short-lived ticket before loading the shell. A failed
    // exchange must never open the pairing page or try a hosted session.
    const connection = local ? await connectLocalUi(document) : null
    // Asked while the shell loads: the page shows nothing stored before it knows whose it is.
    void connection?.identity.principal()
    const phone = new URLSearchParams(document.location.search).has("top_inset")
    const screens = local ? import("./device-screens.js") : null
    const onDemand = screens?.then(part => part.loadScreensOnDemand(phone)).then(() => null, (error: unknown) => ({ error }))
    const [{ mount }] = await Promise.all([import("./mount.js"), screens?.then(part => part.loadScreensOfEveryStart(phone))])
    const lost = onDemand && await inTime(document.defaultView!, onDemand)
    if (lost === "late") {
      console.error(`[ui] started without a part it draws on demand (call screen, keyboard, SIM sheet): still loading after ${onDemandWaitMs / 1_000} s`)
      void onDemand?.then(late => { if (late) console.error("[ui] a part it draws on demand did not load after the start either", late.error) })
    } else if (lost) {
      if (isFailedLoad(lost.error) && mayReloadForScreens(document.defaultView!)) { askForReload(document); return }
      console.error("[ui] started without a part it draws on demand (call screen, keyboard, SIM sheet): the code did not load", lost.error)
    }
    await mount(document, connection)
  } catch (error) {
    console.error("[ui] startup failed", error)
    onFailure(document, local
      ? "Local Chariox session could not start. Reload this page, or reopen Chariox on this device. "
      : "Chariox could not finish loading. ")
    if (isFailedLoad(error)) askForReload(document)
  }
}

async function inTime<T>(view: Window, loading: Promise<T>): Promise<T | "late"> {
  let timer: number | undefined
  try {
    return await Promise.race([loading, new Promise<"late">(resolve => { timer = view.setTimeout(() => resolve("late"), onDemandWaitMs) })])
  } finally { view.clearTimeout(timer) }
}

const askForReload = (document: Document) => { document.dispatchEvent(new document.defaultView!.Event(startLoadFailedEvent)) }

export function showTerminalStartupFailure(document: Document, message: string): void {
  document.documentElement.dataset.terminalBoot = "error"
  for (const placeholder of document.querySelectorAll("[data-terminal-boot-placeholder], [data-terminal-loading-delay]")) placeholder.remove()
  const status = document.createElement("p")
  status.className = "terminal-initial-view-error"
  status.setAttribute("role", "alert")
  const retry = document.createElement("a")
  retry.href = document.location.href
  retry.textContent = "Reload"
  status.append(message, retry)
  document.body.append(status)
}
