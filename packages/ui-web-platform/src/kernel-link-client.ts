// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import type { KernelLink, KernelRequest } from "@chariox/terminal-domain"

import type { UserAppKernelClient } from "@chariox/kernel-transport/app-client"

/** The capture and notes overlays read the kernel's protocol version from their client, and a shared link tells it through its status. */
export function kernelLinkClient(link: KernelLink): UserAppKernelClient {
  return {
    send: (request, options) => link.send(request as KernelRequest, options?.timeoutMs === undefined ? undefined : { timeoutMs: options.timeoutMs }),
    get localDaemonProtocolVersion() {
      const status = link.status()
      return status.state === "ready" ? status.protocol ?? undefined : undefined
    },
  }
}
