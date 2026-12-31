// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { createSelfHostedControlPlane, storedKernelsKey, type StoredKernel } from "@chariox/control-plane-none"
import { DEFAULT_CONTROL_PLANE_URL } from "@chariox/kernel-client/default-control-plane"
import { browserRelayKeyStore } from "@chariox/kernel-transport/browser-relay-identity"
import { createDataStore, personDocResource, RelayAccessEndedError, startNavigator, whenKernelReady, type ClientStorage } from "@chariox/terminal-domain"
import type { KernelId, Navigator } from "@chariox/terminal-domain"
import { closeOtherMachineWindows, loadShellState, lookKit, lookOwnerStorageName, lookResetStorageName, lookStorageName, saveShellState, type PersonLook, type ShellState } from "@chariox/terminal-os-model"
import { startTerminalOs } from "@chariox/ui-shell"
import { promptCaptureHost } from "@chariox/ui-shell/platform/prompt-capture"
import { promptNotesHost } from "@chariox/ui-shell/platform/prompt-notes"
import { createKernelSetup } from "@chariox/ui-shell/terminal-os/data/kernel-setup"
import { openProgram } from "@chariox/ui-shell/terminal-os/programs/open-program"
import { ownerViewTabIdentity } from "@chariox/ui-shell/terminal-os/owner-view-tab"
import { CloudAccount } from "@chariox/ui-shell/terminal-os/settings-cloud-account"
import { ShellLink } from "@chariox/ui-shell/terminal-os/shell-link"
import { browserClientStorage } from "@chariox/ui-web-platform/browser-client-storage"
import { browserDictationRecorder } from "@chariox/ui-web-platform/browser-dictation"
import { browserKernelLinks } from "@chariox/ui-web-platform/browser-kernel-links"
import { browserLook } from "@chariox/ui-web-platform/browser-look"
import { browserClipboard } from "@chariox/ui-web-platform/clipboard"
import { indexedDbResourcePersistence, personDocDatabase } from "@chariox/ui-web-platform/indexeddb-resource-persistence"
import { localUiAccount } from "@chariox/ui-web-platform/local-ui-account"
import type { connectLocalUi } from "@chariox/ui-web-platform/local-ui-session"
import { readRememberedRecords } from "@chariox/ui-web-platform/remembered-records"
import { roomBrowserHost } from "@chariox/ui-web-platform/room-browser-host"

function pairedMachines(storage: ClientStorage, openLinks: typeof browserKernelLinks) {
  const host = (globalThis as {
    __charioxDesktopHost?: { kind: string; controlPlane: string; localKernel?: Omit<StoredKernel, "admission"> }
  }).__charioxDesktopHost
  const seed = host?.kind === "chariox-desktop" && host.controlPlane === "local" ? host.localKernel : undefined
  if (seed) {
    const other = (storage.read(storedKernelsKey) ?? []).filter(entry => entry.kernelId !== seed.kernelId)
    const result = storage.write(storedKernelsKey, [...other, { ...seed, displayName: seed.displayName || seed.kernelId, admission: { state: "paired" } }])
    if (!result.saved) throw new Error(result.reason)
  }
  const controlPlane = createSelfHostedControlPlane(storage)
  const links = openLinks(controlPlane.relayAccess, browserRelayKeyStore(globalThis.indexedDB))
  const setup = createKernelSetup({ controlPlane, openKernelLink: links.open, publicKeyThumbprint: links.publicKeyThumbprint })
  return {
    identity: controlPlane.identity, directory: controlPlane.kernelDirectory, openKernelLink: links.open,
    localKernelId: seed?.kernelId as KernelId | undefined,
    display: links.display, linkCarriers: links.linkCarriers, machineEnrollment: { kind: "pairing" as const, setup },
  }
}

/** Set from the sign-in until the page it opens has read it: what other accounts have on the device is to be brought along. */
const bringAlongKey = "chariox-bring-accounts-along"

function takeBringAlong(view: Window): boolean {
  try {
    const wanted = view.sessionStorage.getItem(bringAlongKey) !== null
    view.sessionStorage.removeItem(bringAlongKey)
    return wanted
  } catch { return false } // Without storage the page still offers it, and only does not open it by itself.
}

/** Clears the browser's cached first-paint look on sign-in or sign-out so another person never sees the previous owner's colours or wallpaper. */
function clearStoredLook(view: Window) {
  try {
    view.localStorage.removeItem(lookStorageName)
    view.localStorage.removeItem(lookOwnerStorageName)
    view.localStorage.removeItem(lookResetStorageName)
  } catch { /* ignore unavailable storage */ }
}

/** The account of the device this page belongs to. A change opens every page of the device anew. */
function deviceAccount(view: Window, storage: ClientStorage, principal: string, kernelId: KernelId, cloudOrigin: string, navigator: Navigator) {
  const pages = new BroadcastChannel("chariox-local-account")
  const openAnew = (change: (state: ShellState) => ShellState) => {
    clearStoredLook(view)
    saveShellState(storage, principal, change(loadShellState(storage, principal).state))
    // An agent that signed in or out hears so before this page goes, as with its own reload of the page.
    view.setTimeout(() => view.location.reload(), 50)
  }
  // Each page keeps its own windows, so each closes those of the machines it no longer reaches.
  const signedOut = () => openAnew(state => closeOtherMachineWindows(state, kernelId))
  pages.onmessage = (event: MessageEvent<"signed-in" | "signed-out">) => {
    clearStoredLook(view)
    if (event.data === "signed-out") signedOut()
    else view.location.reload()
  }
  return localUiAccount({
    cloudOrigin,
    request: request => navigator.requestKernel(kernelId, request),
    linkUp: () => new Promise<void>((resolve, reject) => {
      const check = (): "wait" | "ready" | Error => {
        const item = navigator.kernels.get().byId[kernelId]
        if (item?.link?.state === "ready") return "ready"
        if (item?.link?.state === "access-expired" || item?.connectivity.state === "access-expired") {
          return new RelayAccessEndedError("Chariox was restarted and this page was not let back in. Open Chariox again from its icon to check your accounts.")
        }
        if (item?.link?.state === "needs-update" || item?.connectivity.state === "needs-update") {
          return new Error("Chariox was updated and this page was not let back in. Open Chariox again from its icon to check your accounts.")
        }
        return "wait"
      }
      const first = check()
      if (first === "ready") return resolve()
      if (first instanceof Error) return reject(first)
      const stop = navigator.kernels.subscribe(() => {
        const next = check()
        if (next === "wait") return
        stop()
        if (next === "ready") resolve()
        else reject(next)
      })
    }),
    ready: () => whenKernelReady(navigator.kernels, kernelId),
    bringAlong: takeBringAlong(view),
    changed: (account, bringAlong) => {
      if (bringAlong) try { view.sessionStorage.setItem(bringAlongKey, "1") } catch { /* see takeBringAlong */ }
      pages.postMessage(account)
      // The page comes back to Settings, also from the approval page in Browser.
      if (account === "signed-in") openAnew(state => openProgram(state, { programId: "settings", kernelId: null }))
      else signedOut()
    },
  })
}

/** Starts the shell on the local kernel's session, or without one on the machines this browser paired, whose links `openLinks` opens. Returns its stop. */
export async function mount(document: Document, local: Awaited<ReturnType<typeof connectLocalUi>> | null, openLinks: typeof browserKernelLinks = browserKernelLinks, confirmedLook?: () => PersonLook | undefined) {
  const view = document.defaultView!
  const storage = browserClientStorage()
  const connection = local ?? pairedMachines(storage, openLinks)
  const { identity, directory, openKernelLink, linkCarriers, display } = connection
  const principal = await identity.principal()
  const remembered = await readRememberedRecords(principal)
  const data = createDataStore({ principal, persistence: indexedDbResourcePersistence(), remembered })
  // What an earlier owner or an earlier local kernel left in this browser goes at each start (row 1570).
  void data.settlePrincipal(principal)
  view.addEventListener("pagehide", () => { void data.flush() })
  const navigator = startNavigator({ directory, openKernelLink, data })
  const look = browserLook(view, async (show, preview) => {
    const { startPersonDoc, navigatorPersonDocKernels } = await import("@chariox/ui-web-platform/person-doc-start")
    return startPersonDoc({ kernels: navigatorPersonDocKernels(navigator), data, resource: personDocResource, lookKit, show, preview,
      store: globalThis.indexedDB ? { database: personDocDatabase() } : null })
  }, undefined, confirmedLook?.(), principal)
  const accountUrl = new URL("/terminal", local?.accountOrigin ?? DEFAULT_CONTROL_PLANE_URL)
  // Only a page of the device's own kernel that names its Cloud signs that device in; any other page links to Cloud.
  const account = local?.accountOrigin ? deviceAccount(view, storage, principal, local.localKernelId, local.accountOrigin, navigator) : null
  const stopShell = startTerminalOs(document, {
    identity, storage, navigator, data, look, linkCarriers,
    localKernelId: connection.localKernelId,
    callScreenDrawn: local?.callScreenDrawn,
    ringingCalls: local?.ringingCalls,
    screenLock: local?.screenLock,
    ownerViewTab: () => ownerViewTabIdentity(view),
    roomBrowser: roomBrowserHost({ open: openKernelLink, display }),
    clipboard: browserClipboard(view.navigator),
    dictation: browserDictationRecorder(),
    promptCapture: promptCaptureHost,
    promptNotes: promptNotesHost,
    machineEnrollment: "machineEnrollment" in connection ? connection.machineEnrollment : undefined,
    extensions: {
      settings: { subsections: [{
        id: "connect-account", targetSection: "machines", placement: "after-list",
        render: () => account
          ? <CloudAccount account={account} />
          : local
            ? <section className="settings-account-group" aria-label="Account" data-cloud-account="unconfigured">
                <h3 className="settings-window-section">Account</h3>
                <p className="settings-accounts-note">Signing in is not set up on this machine. It keeps working on its own.</p>
              </section>
            : <ShellLink className="nav-row nav-row-primary" href={accountUrl.href} target="_blank" rel="noopener noreferrer" data-action="open-cloud-account">Connect an account</ShellLink>,
      }] },
    },
  })
  return () => { stopShell(); void navigator.close() }
}
