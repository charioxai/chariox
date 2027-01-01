// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { lookKit, lookOwnerStorageName, lookStorageKey, lookStorageName, phoneMediaQuery, type PersonLook } from "@chariox/terminal-os-model"
import { preloadLandscape } from "@chariox/ui-shell/landscape"
import { startEarlyPromptTyping } from "@chariox/ui-shell/platform/early-prompt-typing"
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
    const view = document.defaultView
    const phone = new URLSearchParams(document.location.search).has("top_inset")
    const narrow = phone || (view?.matchMedia?.(phoneMediaQuery)?.matches ?? false)
    let storedRaw: string | null = null
    let storedOwner: string | null = null
    try {
      storedRaw = view?.localStorage?.getItem(lookStorageName) ?? null
      storedOwner = view?.localStorage?.getItem(lookOwnerStorageName) ?? null
    } catch {
      storedRaw = null
      storedOwner = null
    }
    const storedLook = storedRaw !== null ? lookStorageKey.parse(storedRaw) : undefined
    if (storedRaw !== null && storedLook === undefined) {
      try {
        view?.localStorage?.removeItem(lookStorageName)
        view?.localStorage?.removeItem(lookOwnerStorageName)
      } catch { /* ignore unavailable storage */ }
    }
    const hasValidOwnedLook = storedLook !== undefined && storedOwner !== null
    if (hasValidOwnedLook && !narrow) startEarlyPromptTyping(document, { expectedPrincipal: storedOwner })
    // Warm the predicted full background image at t=0 only from browser Cache Storage (never over the network)
    // so a cached wallpaper adds ~0 ms to reveal without contending with boot JS bundles on slow lines.
    const preloadTheme = hasValidOwnedLook
      ? (!storedLook.background ? storedLook.theme : null)
      : null
    if (preloadTheme) preloadLandscape(view, preloadTheme, narrow, { cacheOnly: true })

    // Exchange the short-lived ticket in parallel with loading the shell bundles. A failed
    // exchange still aborts before mount and never opens the pairing page or tries a hosted session.
    const personDocPreload = hasValidOwnedLook ? null : import("@chariox/ui-web-platform/person-doc-start").catch(() => null)
    let resolvedEarlyLook: PersonLook | undefined
    const connectionPromise = local
      ? connectLocalUi(document).then(conn => {
          const startEarlyPrefetch = () => {
            const earlyReply = conn.prefetchPersonDoc()
            const pdMod = personDocPreload ?? import("@chariox/ui-web-platform/person-doc-start").catch(() => null)
            // Derive the confirmed look as soon as the early SyncPersonDoc reply returns side-by-side with bundle loading,
            // and preload its background image immediately (e.g. catppuccin-mocha on dark-first) before mount() even runs.
            void Promise.all([earlyReply, pdMod]).then(([reply, mod]) => {
              const look = mod?.lookFromSyncedReply(reply, conn.localKernelId, lookKit) ?? null
              if (!look) return
              resolvedEarlyLook = look
              if (!look.background) preloadLandscape(view, look.theme, narrow, { cacheOnly: true })
            }, () => {})
          }
          // Asked as soon as the session answers: the page shows nothing stored before it knows whose it is.
          const principalReady = conn.identity.principal()
          if (!hasValidOwnedLook) {
            if (storedRaw !== null || storedOwner !== null) {
              try {
                view?.localStorage?.removeItem(lookStorageName)
                view?.localStorage?.removeItem(lookOwnerStorageName)
              } catch { /* ignore unavailable storage */ }
            }
            startEarlyPrefetch()
          } else {
            // Verify stored look belongs to the signed-in principal; on an account change clear it and fetch the new owner's look.
            void principalReady.then(currentPrincipal => {
              if (storedOwner === currentPrincipal) return
              try {
                view?.localStorage?.removeItem(lookStorageName)
                view?.localStorage?.removeItem(lookOwnerStorageName)
              } catch { /* ignore unavailable storage */ }
              startEarlyPrefetch()
            }, () => {})
          }
          return conn
        })
      : Promise.resolve(null)
    const phoneLayoutChunks = narrow
      ? Promise.all([
          import("@chariox/ui-shell/terminal-os/phone-bar-chunk").then(part => part.phoneBarChunk.load()),
          import("@chariox/ui-shell/terminal-os/phone-prompt-layout-chunk").then(part => part.phonePromptLayoutChunk.load()),
        ]).catch(() => null)
      : null
    const screens = local ? import("./device-screens.js") : null
    const mountImport = import("./mount.js")
    // Prevent unhandled rejections on parallel loads if connectionPromise rejects first.
    void mountImport.catch(() => {})
    void screens?.catch(() => {})
    const onDemand = screens?.then(part => part.loadScreensOnDemand(phone)).then(() => null, (error: unknown) => ({ error }))
    const everyStart = screens?.then(part => part.loadScreensOfEveryStart(phone))
    void everyStart?.catch(() => {})
    const connection = await connectionPromise
    const [{ mount }] = await Promise.all([mountImport, everyStart, phoneLayoutChunks])
    const lost = await waitForOnDemandScreens(onDemand, view ?? (globalThis as unknown as Window))
    if (lost) {
      if ("timedOut" in lost) {
        console.error("[ui] started without waiting for a part it draws on demand (call screen, keyboard, SIM sheet): still loading after 10 s")
        void onDemand?.then(late => { if (late) console.error("[ui] a part it draws on demand did not load after the start either", late.error) })
      } else {
        if (isFailedLoad(lost.error) && mayReloadForScreens(document.defaultView!)) { askForReload(document); return }
        console.error("[ui] started without a part it draws on demand (call screen, keyboard, SIM sheet): the code did not load", lost.error)
      }
    }
    await mount(document, connection, undefined, () => resolvedEarlyLook)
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
