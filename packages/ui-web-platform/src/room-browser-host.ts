// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import type { KernelId, RoomBrowserBinding } from "@chariox/terminal-domain"
import type { BrowserKernelClient } from "@chariox/kernel-transport/browser-kernel-client"
import type { BoundRoomBrowser, BoundRoomBrowserContext } from "./room-browser-bound-host.js"
import type { browserKernelLinks } from "./browser-kernel-links.js"

export type RoomBrowserClient = BrowserKernelClient

/** A Room's Browser view shows the kernel's own browser over the page's link to that kernel. */
export type RoomBrowserHost = {
  openRoom?(kernelId: KernelId, binding: RoomBrowserBinding, tabId: string, context: BoundRoomBrowserContext): BoundRoomBrowser | Promise<BoundRoomBrowser>
  open(kernelId: KernelId): { readonly client: Promise<RoomBrowserClient>; close(): Promise<void> }
}

/** Shares the page's relay identity and kernel link; the view brings its own browser controller. */
export function roomBrowserHost(
  links: Pick<ReturnType<typeof browserKernelLinks>, "open" | "display">,
  loadBoundHost: () => Promise<typeof import("./room-browser-bound-host.js")> = () => import("./room-browser-bound-host.js"),
): RoomBrowserHost {
  let bound: Promise<ReturnType<typeof import("./room-browser-bound-host.js")["boundRoomBrowserHost"]>> | undefined
  return { openRoom: (kernelId, binding, tabId, context) => {
    if (!bound) {
      const attempt = Promise.resolve()
        .then(loadBoundHost)
        .then(module => module.boundRoomBrowserHost(links))
        .catch(error => {
          if (bound === attempt) bound = undefined
          throw error
        })
      bound = attempt
    }
    return bound.then(open => open(kernelId, binding, tabId, context))
  }, open(kernelId) {
    const link = links.open(kernelId)
    return { client: link.client, close: () => link.close() }
  } }
}
