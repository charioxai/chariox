// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import type { KernelLink, PromptNotesHost } from "@chariox/terminal-domain"
import { multidomainEnabled } from "./multidomain-feature.js"
import { noteComposer } from "../notes/composer-store.js"
import type { UserAppKernelClient } from "../user-app-views/contract.js"
import { kernelLinkClient } from "@chariox/ui-web-platform/kernel-link-client"

// The notes controller tells a new kernel connection by the identity of its client, so one link keeps one client.
const clients = new WeakMap<KernelLink, UserAppKernelClient>()
/** The overlay's client for a Room's kernel link: it reports the protocol the kernel's status carries. */
export function notesClient(link: KernelLink | null): UserAppKernelClient | null {
  if (!link) return null
  let client = clients.get(link)
  if (!client) { client = kernelLinkClient(link); clients.set(link, client) }
  return client
}

type NotesOverlayModule = Pick<typeof import("../notes/overlay.js"), "mountNotesOverlay">

export function createPromptNotesHost(
  loadOverlay: () => Promise<NotesOverlayModule> = () => import("../notes/overlay.js"),
  isEnabled: () => boolean = multidomainEnabled,
): PromptNotesHost {
  return {
    mount: deps => {
      // The overlay is a multi-domain feature: a page without it never loads the overlay's code.
      if (!isEnabled()) return undefined
      let stop: (() => void) | undefined
      let closed = false
      void loadOverlay().then(({ mountNotesOverlay }) => {
        if (closed) return
        stop = mountNotesOverlay({
          ...deps,
          client: () => notesClient(deps.client()),
          container: () => typeof document !== "undefined" ? document.querySelector<HTMLElement>(".terminal-os") : null,
        })
      }).catch(error => {
        if (!closed) console.debug("[chariox:notes] overlay chunk failed to load", error)
      })
      return () => {
        if (closed) return
        closed = true
        const release = stop
        stop = undefined
        release?.()
      }
    },
    edit: ({ note, anchor, submit }) => noteComposer.open({ ...note, anchor, submit, cancel: () => {} }),
  }
}

/** The same product notes overlay used by the classic Prompt bar: a selection in a Room's browser becomes a note on the draft. It lives inside the shell so the shell's skin reaches it. */
export const promptNotesHost: PromptNotesHost = createPromptNotesHost()
