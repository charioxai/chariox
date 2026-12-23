// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import type { RelayAccess, RelayGrant } from "@chariox/terminal-domain"

import { BrowserKernelClient } from "@chariox/kernel-transport/browser-kernel-client"
import { pageKernelTargetPacing } from "@chariox/kernel-transport/browser-kernel-target-pacing"
import type { BrowserRelayKeyStore } from "@chariox/kernel-transport/browser-relay-identity"
import { createPageKernelTransports } from "@chariox/kernel-transport/page-kernel-transports"
import type { BrowserKernelLocalDirect, LocalDirectStatus } from "@chariox/kernel-transport/browser-kernel-local-direct"
import { openBrowserKernelLink } from "./browser-kernel-link.js"
import type { CarrierMode, LinkCarrier, LinkCarriers } from "./link-carriers.js"

/** Direct only never uses the relay: without a direct socket the link is down, not on the relay. */
export function carrierOf(status: LocalDirectStatus | null, mode: CarrierMode | null): LinkCarrier["carrier"] {
  if (status === "local") return "direct"
  if (mode === "direct") return "down"
  return status === null ? "none" : status
}

/**
 * Kernel links for one page: one relay key (kept in `keyStore` when the page may keep one,
 * else for this page only) shared by every link, and the control plane's `RelayAccess`
 * granting each kernel's relay token. Every link also carries the direct carrier the classic
 * page uses: it connects directly to a kernel when the bootstrap offers one and
 * the browser can reach it, and stays on the relay otherwise. `localDirectEnvironment` replaces the
 * browser services that carrier reads.
 */
export function browserKernelLinks(
  relayAccess: RelayAccess<RelayGrant>,
  keyStore: BrowserRelayKeyStore | null,
  localDirectEnvironment: Partial<ConstructorParameters<typeof BrowserKernelLocalDirect>[0]> = {},
) {
  const { display, localDirect } = createPageKernelTransports(relayAccess, keyStore, localDirectEnvironment)
  const publicKeyThumbprint = async (targetRef?: string) => (await display.binding(targetRef)).publicKeyThumbprint
  // Every open link's client, per kernel, from the moment it exists: a link that failed to connect still has a kernel to choose a carrier for.
  const kernels = new Map<string, { readonly kernelRef: string | null; readonly clients: Set<BrowserKernelClient> }>()
  let carriers: readonly LinkCarrier[] = []
  const readCarriers = (): readonly LinkCarrier[] => {
    const next = [...kernels].map(([kernelId, { kernelRef, clients }]): LinkCarrier => {
      const mode = kernelRef ? localDirect.carrierMode(kernelRef) : null
      const statuses = [...clients].map(client => client.localConnectionStatus())
      const status = statuses.includes("local") ? "local" : statuses.find(candidate => candidate !== null) ?? null
      return { kernelId, carrier: carrierOf(status, mode), mode, detail: kernelRef ? localDirect.blockedReason(kernelRef) : null }
    })
    if (JSON.stringify(next) !== JSON.stringify(carriers)) carriers = next
    return carriers
  }
  const linkCarriers: LinkCarriers = {
    snapshot: readCarriers,
    subscribe: listener => localDirect.onChange(listener),
    setMode: async (kernelId, mode) => {
      const kernelRef = kernels.get(kernelId)?.kernelRef
      if (kernelRef) localDirect.setCarrierMode(kernelRef, mode)
    },
  }
  return {
    display,
    localDirect,
    publicKeyThumbprint,
    linkCarriers,
    open: (kernelId: Parameters<typeof openBrowserKernelLink>[0], options: { readonly pairing?: boolean } = {}) => {
      let client: BrowserKernelClient | null = null
      const link = openBrowserKernelLink(kernelId, {
        relayAccess,
        publicKeyThumbprint: () => publicKeyThumbprint(kernelId),
        ...(options.pairing ? { pairing: true } : {}),
        createClient: (bootstrap, refreshBootstrap) => {
          client = new BrowserKernelClient(bootstrap, {
            relayKeypair: () => display.runtimeRelayKeypair(kernelId), refreshBootstrap, localDirect, pacing: pageKernelTargetPacing(),
          })
          const entry = kernels.get(kernelId) ?? { kernelRef: bootstrap.target.daemonId ?? null, clients: new Set<BrowserKernelClient>() }
          entry.clients.add(client)
          kernels.set(kernelId, entry)
          localDirect.notifyCarrierChange()
          return client
        },
      })
      const close = link.close.bind(link)
      link.close = async () => {
        const entry = kernels.get(kernelId)
        if (client && entry) { entry.clients.delete(client); if (entry.clients.size === 0) kernels.delete(kernelId) }
        await close()
        localDirect.notifyCarrierChange()
      }
      return link
    },
  }
}
