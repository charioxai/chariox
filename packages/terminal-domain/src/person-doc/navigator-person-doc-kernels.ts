// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The carrier's kernels are the Navigator's live links: the ones whose link is ready, the requests sent on them and their resource feed.
import { PERSON_DOC_RESOURCE } from "@chariox/kernel-client/person-doc"

import type { Navigator } from "../navigator/navigator.js"
import type { KernelId } from "../platform/kernel-link.js"
import type { PersonDocKernels } from "./person-doc-carrier.js"

export function navigatorPersonDocKernels(navigator: Pick<Navigator, "kernels" | "requestKernel" | "watchKernelFeed"> & Partial<Pick<Navigator, "onMissedEvents">>): PersonDocKernels {
  return {
    ready() {
      const { order, byId } = navigator.kernels.get()
      const ready = new Map<KernelId, number | null>()
      for (const id of order) {
        const connectivity = byId[id]?.connectivity
        if (connectivity?.state === "connected") ready.set(id, connectivity.protocol)
      }
      return ready
    },
    onChange: listener => navigator.kernels.subscribe(listener),
    send: (kernel, request) => navigator.requestKernel(kernel, request),
    // The carrier syncs on connect, so a copy the kernel confirms unchanged needs nothing.
    watch: (kernel, moved) => navigator.watchKernelFeed(kernel, PERSON_DOC_RESOURCE, {}, { snapshot: data => moved(data) }),
    onUnlock: (kernel, listener) => navigator.onMissedEvents?.(kernel, () => listener()) ?? (() => {}),
  }
}
