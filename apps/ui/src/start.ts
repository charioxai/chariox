// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { phoneMediaQuery } from "@chariox/terminal-os-model"
import { isLocalUiBootCandidate } from "@chariox/ui-web-platform/local-ui-boot"
import { connectLocalUi } from "@chariox/ui-web-platform/local-ui-session"
import { isFailedLoad, mayReloadForScreens, startLoadFailedEvent } from "./start-reload.js"

/** Maximum time to wait for optional on-demand device screens (call screen, keyboard, SIM sheet) before starting the shell. */
export const onDemandScreensTimeoutMs = 10_000

export type OnDemandScreensOutcome =
  | null
  | { readonly error: unknown }
  | { readonly timedOut: true }

/** Waits for optional on-demand device screens up to `timeoutMs` so a hanging chunk never traps the opening screen. */
export async function waitForOnDemandScreens(
  onDemand: Promise<null | { readonly error: unknown }> | null | undefined,
  view: Pick<Window, "setTimeout" | "clearTimeout"> = globalThis as unknown as Window,
  timeoutMs = onDemandScreensTimeoutMs,
): Promise<OnDemandScreensOutcome> {
  if (!onDemand) return null
  let timer: number | undefined
  const timeout = new Promise<{ readonly timedOut: true }>(resolve => {
    timer = view.setTimeout(() => resolve({ timedOut: true }), timeoutMs)
  })
  try {
    return await Promise.race([onDemand, timeout])
  } finally {
    if (timer !== undefined) view.clearTimeout(timer)
  }
}

export async function startTerminalOs(document: Document, onFailure = showTerminalStartupFailure): Promise<void> {
  const local = isLocalUiBootCandidate(document.location, document.documentElement)
  try {
    // Exchange the short-lived ticket before loading the shell. A failed
    // exchange must never open the pairing page or try a hosted session.
    const connection = local ? await connectLocalUi(document) : null
    // Asked while the shell loads: the page shows nothing stored before it knows whose it is.
    void connection?.identity.principal()
    const phone = new URLSearchParams(document.location.search).has("top_inset")
    const narrow = phone || (document.defaultView?.matchMedia?.(phoneMediaQuery)?.matches ?? false)
    const phoneLayoutChunks = narrow
      ? Promise.all([
          import("@chariox/ui-shell/terminal-os/phone-bar-chunk").then(part => part.phoneBarChunk.load()),
          import("@chariox/ui-shell/terminal-os/phone-prompt-layout-chunk").then(part => part.phonePromptLayoutChunk.load()),
        ]).catch(() => null)
      : null
    const screens = local ? import("./device-screens.js") : null
    const onDemand = screens?.then(part => part.loadScreensOnDemand(phone)).then(() => null, (error: unknown) => ({ error }))
    const [{ mount }] = await Promise.all([import("./mount.js"), screens?.then(part => part.loadScreensOfEveryStart(phone)), phoneLayoutChunks])
    const lost = await waitForOnDemandScreens(onDemand, document.defaultView ?? (globalThis as unknown as Window))
    if (lost) {
      if ("timedOut" in lost) {
        console.error("[ui] started without waiting for a part it draws on demand (call screen, keyboard, SIM sheet): still loading after 10 s")
        void onDemand?.then(late => { if (late) console.error("[ui] a part it draws on demand did not load after the start either", late.error) })
      } else {
        if (isFailedLoad(lost.error) && mayReloadForScreens(document.defaultView!)) { askForReload(document); return }
        console.error("[ui] started without a part it draws on demand (call screen, keyboard, SIM sheet): the code did not load", lost.error)
      }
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

const askForReload = (document: Document) => { document.dispatchEvent(new document.defaultView!.Event(startLoadFailedEvent)) }

export function showTerminalStartupFailure(document: Document, message: string): void {
  document.documentElement.dataset.terminalBoot = "error"
  for (const placeholder of document.querySelectorAll("[data-terminal-boot-placeholder], [data-terminal-loading-delay]")) placeholder.remove()
  const status = document.createElement("p")
  status.className = "terminal-document-loading"
  status.setAttribute("role", "alert")
  const retry = document.createElement("a")
  retry.href = document.location.href
  retry.textContent = "Reload"
  // The address can hold the ticket after "#", and a link to the address it is on would then only move within the page.
  retry.addEventListener("click", event => { event.preventDefault(); document.defaultView?.location.reload() })
  status.append(message, retry)
  document.body.append(status)
}
