export * from "@chariox/kernel-client/ipc"
export type * from "@chariox/kernel-client/ipc"

import { recordKernelTransportDiagnostic } from "./kernel-transport-diagnostics.js"
import { createCliRelayIdentityStore } from "./cli-relay-identity-store.js"
import type { LocalIpcClientOptions } from "@chariox/kernel-client/ipc"
import { LocalIpcClient as KernelClient } from "@chariox/kernel-client/ipc"
import { exactPromptCancellationCapability, exactPromptCancellationMinimumProtocolVersion } from "@chariox/kernel-client/ipc-requests"
import { kernelFeatureMinimum, requireKernelFeatureProtocol } from "./kernel-feature-minimum.js"
import { loadLocalKernelPresences, localKernelEndpoint, localKernelPresenceFreshnessMs } from "./local-kernel-presence.js"

type AdvertisedProtocol = { version: number | undefined; expiresAtMs: number }

export class LocalIpcClient extends KernelClient {
  private advertisedProtocol: AdvertisedProtocol | undefined
  private protocolLookup: Promise<AdvertisedProtocol> | undefined

  constructor(endpoint: string, options: LocalIpcClientOptions = {}) {
    const resolved = options.relayAuthToken && !options.relayIdentity
      ? { ...options, relayIdentity: createCliRelayIdentityStore().load() ?? undefined } : options
    super(endpoint, { ...resolved, onTransportDiagnostic: options.onTransportDiagnostic ?? recordKernelTransportDiagnostic })
  }

  protected override localDirectEligible(target: { daemon_id?: string | null }): boolean {
    // MP-08/MP-11: id-addressed, fresh same-machine discovery gates attempts
    // only. Never use an alias to select a local kernel across realms/relays.
    return Boolean(target.daemon_id && !target.daemon_id.startsWith("slice:")
      && loadLocalKernelPresences().some(p => p.kernelId === target.daemon_id && (p.protocolVersion ?? 0) >= 520))
  }

  protected override remoteDirectEligible(target: { daemon_id?: string | null }): boolean {
    if (!target.daemon_id || target.daemon_id.startsWith("slice:")) return false
    const localPresence = loadLocalKernelPresences().find(p => p.kernelId === target.daemon_id)
    // An older same-machine kernel (< 520) must stay on relay without receiving direct connect requests.
    if (localPresence && (localPresence.protocolVersion ?? 0) < 520) return false
    return true
  }

  protected override onControlConnectionChanged(): void {
    this.clearAdvertisedProtocol()
  }

  override async send<TResponse>(request: unknown): Promise<TResponse> {
    const feature = kernelFeatureMinimum(request)
    if (feature) {
      let version = (await this.kernelProtocol()).version
      if (version === undefined && feature.feature === "Exact prompt cancellation") {
        // Unix and remote relay attachments have no local version advertisement.
        // Probe the attached kernel's existing status, never the relay issuer.
        const response = await super.send<unknown>({ RelayStatus: null })
        const relayStatus = response && typeof response === "object" && !Array.isArray(response) && Object.hasOwn(response, "RelayStatus")
          ? (response as Record<string, unknown>).RelayStatus
          : undefined
        const status = relayStatus && typeof relayStatus === "object" && !Array.isArray(relayStatus) && Object.hasOwn(relayStatus, "status")
          ? (relayStatus as Record<string, unknown>).status
          : undefined
        const capabilities = status && typeof status === "object" && !Array.isArray(status) && Object.hasOwn(status, "capabilities")
          ? (status as Record<string, unknown>).capabilities
          : undefined
        if (Array.isArray(capabilities) && capabilities.includes(exactPromptCancellationCapability)) {
          version = exactPromptCancellationMinimumProtocolVersion
        }
      }
      requireKernelFeatureProtocol(request, version)
    }
    return super.send<TResponse>(request)
  }

  override async close(): Promise<void> {
    this.clearAdvertisedProtocol()
    await super.close()
  }

  override destroy(): void {
    this.clearAdvertisedProtocol()
    super.destroy()
  }

  private clearAdvertisedProtocol(): void {
    this.advertisedProtocol = undefined
    this.protocolLookup = undefined
  }

  private async kernelProtocol(): Promise<AdvertisedProtocol> {
    if (this.advertisedProtocol && this.advertisedProtocol.expiresAtMs > Date.now()) return this.advertisedProtocol
    if (this.protocolLookup) return this.protocolLookup
    const lookup = this.resolveAdvertisedProtocol()
    this.protocolLookup = lookup
    try {
      const result = await lookup
      if (this.protocolLookup === lookup) this.advertisedProtocol = result
      return result
    } finally {
      if (this.protocolLookup === lookup) this.protocolLookup = undefined
    }
  }

  private async resolveAdvertisedProtocol(): Promise<AdvertisedProtocol> {
    const now = Date.now()
    // Unix admission is process-bound and may precede the access popup.
    // Let the kernel's decode/authorization diagnostics handle unknown versions.
    if (this.socketPath.startsWith("ws+unix://")) {
      return { version: undefined, expiresAtMs: now + localKernelPresenceFreshnessMs }
    }
    const presences = loadLocalKernelPresences(undefined, now)
    const presence = presences.find(value => localKernelEndpoint(value) === this.socketPath)
    return {
      version: presence?.protocolVersion,
      expiresAtMs: Math.min(now + localKernelPresenceFreshnessMs,
        (presence?.heartbeatAtMs ?? now) + localKernelPresenceFreshnessMs),
    }
  }
}
