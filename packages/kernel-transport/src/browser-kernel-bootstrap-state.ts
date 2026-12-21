// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
import {
  redactedRelayUrl,
  relayTokenExpiresAtMs,
  type RelayTarget,
} from "./browser-kernel-transport.js"
import {
  BrowserAuthenticationGenerationFence,
  type BrowserAuthenticationGeneration,
} from "./browser-authentication-generation.js"
import { IntervalGate, failureRefreshIntervalMs } from "./browser-kernel-target-pacing.js"

const relayTokenRefreshSkewMs = 60_000

export class BrowserKernelRenewalDeniedError extends Error {}

export type BrowserKernelBootstrap = {
  readonly relayUrl: string
  readonly relayEndpoints?: readonly BrowserKernelRelayEndpoint[]
  readonly relayToken: string
  readonly relayTokenExpiresAt: string
  readonly target: {
    readonly kernelRef: string
    readonly daemonId?: string
    readonly machineId?: string
    readonly name?: string
    readonly acceptingLeases?: boolean | null
    readonly available_providers?: readonly string[]
    readonly provider_accounts?: readonly import("./runtime-types.js").ProviderAccountSummary[]
    readonly freshness?: import("./runtime-types.js").KernelTarget["freshness"]
    readonly localDaemonProtocolVersion?: number
    readonly status: string
  }
  readonly profile?: {
    readonly accountId: string
    readonly realmId: string
    readonly userId: string
  }
  /** Cloud renews direct-connection leases for this caller and target. */
  readonly localConnectionAvailable?: boolean
}

export type BrowserKernelRelayEndpoint = {
  readonly relayUrl: string
  readonly targetRef: string
  readonly priority: number
  readonly selected: boolean
  readonly status: string
}

export type BrowserKernelBootstrapLogger = (
  level: "debug" | "info" | "warn",
  event: string,
  fields: Record<string, unknown>,
) => void

export class BrowserKernelBootstrapState {
  private relayUrlValue: string
  private relayUrlsValue: RelayUrls
  private relayTokenValue: string
  private relayTokenExpiresAtValueMs: number
  private relayTargetValue: RelayTarget
  private localDaemonProtocolVersionValue: number | undefined
  private connectedProtocol: {
    readonly version: number
    readonly capabilities: readonly string[]
    readonly authGen: BrowserAuthenticationGeneration
    readonly daemonId: string | null | undefined
    readonly accountId: string | undefined
    readonly realmId: string | undefined
    readonly userId: string | undefined
  } | undefined
  private localConnectionAvailableValue: boolean
  private profileValue: BrowserKernelBootstrap["profile"]
  private cachedOwnerKey: string | null
  private refreshPromise: Promise<void> | null = null
  private readonly failureRefreshes: IntervalGate
  private refreshPromiseGeneration = 0
  private refreshPromiseAuthenticationGeneration: BrowserAuthenticationGeneration | null = null
  private refreshGeneration = 0
  private observedAuthenticationGeneration: BrowserAuthenticationGeneration
  private readonly authenticationGeneration: BrowserAuthenticationGenerationFence

  constructor(
    bootstrap: BrowserKernelBootstrap,
    private readonly options: {
      readonly refreshBootstrap?: () => Promise<BrowserKernelBootstrap>
      readonly logTransport?: BrowserKernelBootstrapLogger
      readonly nowMs?: () => number
      readonly browserHostname?: () => string
      readonly authenticationGeneration?: BrowserAuthenticationGenerationFence
      /** Shared with the page's other clients of this kernel, so that the page forces one refresh per interval, not one per client. */
      readonly failureRefreshes?: IntervalGate
    } = {},
  ) {
    this.failureRefreshes = options.failureRefreshes ?? new IntervalGate(failureRefreshIntervalMs)
    this.authenticationGeneration = options.authenticationGeneration ?? new BrowserAuthenticationGenerationFence()
    this.observedAuthenticationGeneration = this.authenticationGeneration.current()
    this.relayUrlsValue = relayUrlsFromBootstrap(bootstrap, this.browserHostname())
    this.relayUrlValue = this.relayUrlsValue[0]
    this.relayTokenValue = bootstrap.relayToken
    this.relayTokenExpiresAtValueMs = relayTokenExpiresAtMs(bootstrap.relayTokenExpiresAt)
    this.relayTargetValue = relayTargetFromBootstrap(bootstrap)
    this.localDaemonProtocolVersionValue = bootstrap.target.localDaemonProtocolVersion
    this.localConnectionAvailableValue = bootstrap.localConnectionAvailable === true
    this.profileValue = bootstrap.profile
    this.cachedOwnerKey = ownerKey(this.relayTargetValue.daemon_id, this.profileValue)
  }

  get relayUrl(): string {
    return this.relayUrlValue
  }

  get relayToken(): string {
    return this.relayTokenValue
  }


  // ordinary grant renewal must retain the browser identity,
  // kernel and relay endpoints. Identity recovery has its own generation fence.
  async refreshForRelayRenewal(): Promise<void> {
    const identity = this.renewalIdentity()
    const generation = this.authenticationGeneration.current()
    await this.refreshNow()
    if (generation !== this.authenticationGeneration.current()) {
      throw new Error("stale browser authentication generation")
    }
    if (identity !== this.renewalIdentity()) {
      throw new BrowserKernelRenewalDeniedError("relay renewal changed browser identity or target")
    }
    if (this.relayTokenExpiresAtValueMs <= this.nowMs()) {
      throw new BrowserKernelRenewalDeniedError("relay renewal returned an expired grant")
    }
  }

  private renewalIdentity(): string {
    return JSON.stringify([
      [...this.relayUrlsValue].sort(), this.relayTargetValue.daemon_id,
      this.profileValue?.accountId, this.profileValue?.realmId, this.profileValue?.userId,
    ])
  }

  get relayUrls(): readonly string[] {
    return this.relayUrlsValue
  }

  get localDaemonProtocolVersion(): number | undefined {
    return this.connectedProtocolMatches()
      ? this.connectedProtocol!.version : this.localDaemonProtocolVersionValue
  }

  /** What the answering kernel advertised in its status; none before discovery, for another kernel or identity. */
  get localDaemonCapabilities(): readonly string[] {
    return this.connectedProtocolMatches() ? this.connectedProtocol!.capabilities : []
  }

  rememberConnectedProtocol(version: number, capabilities: readonly string[] = []): void {
    this.connectedProtocol = {
      version,
      capabilities,
      authGen: this.authenticationGeneration.current(),
      daemonId: this.relayTargetValue.daemon_id,
      accountId: this.profileValue?.accountId,
      realmId: this.profileValue?.realmId,
      userId: this.profileValue?.userId,
    }
  }

  private connectedProtocolMatches(): boolean {
    const p = this.connectedProtocol
    return p !== undefined
      && p.authGen === this.authenticationGeneration.current()
      && p.daemonId === this.relayTargetValue.daemon_id
      && p.accountId === this.profileValue?.accountId
      && p.realmId === this.profileValue?.realmId
      && p.userId === this.profileValue?.userId
  }


  get localConnectionAvailable(): boolean {
    return this.localConnectionAvailableValue
  }

  get relayTokenExpiresAtMs(): number {
    return this.relayTokenExpiresAtValueMs
  }

  advanceAuthenticationGeneration(generation: BrowserAuthenticationGeneration): void {
    this.authenticationGeneration.advanceTo(generation)
    if (generation <= this.observedAuthenticationGeneration) {
      return
    }
    this.observedAuthenticationGeneration = generation
    // Any result started for the previous browser identity is unusable even
    // while the old request is still in flight. Keep the promise available so
    // recovery can await and discard it, but fence its result immediately.
    this.refreshGeneration += 1
  }

  async refreshIfNeeded(nowMs = this.nowMs()): Promise<void> {
    if (!this.options.refreshBootstrap || nowMs < this.relayTokenExpiresAtValueMs - relayTokenRefreshSkewMs) {
      return
    }
    const refresh = this.currentOrStartRefresh()
    try {
      await refresh
    } catch (error) {
      if (this.nowMs() >= this.relayTokenExpiresAtValueMs) {
        throw error
      }
      this.options.logTransport?.("warn", "relay_bootstrap_refresh_deferred", {
        tokenExpiresAtMs: this.relayTokenExpiresAtValueMs,
        message: error instanceof Error ? error.message : String(error),
        target: this.safeRelayTarget(),
      })
    }
  }

  async refreshNow(): Promise<void> {
    await this.currentOrStartRefresh()
  }

  /**
   * A failed socket attempt asks Cloud for a fresh endpoint set. A kernel that stays down fails every attempt of every lane of
   * every client of the page, so only the first failure of each interval does; the others share the refresh in flight or go on
   * with what is known.
   */
  async refreshAfterFailure(): Promise<void> {
    if (!this.failureRefreshes.passes(this.nowMs())) {
      await this.refreshPromise
      return
    }
    await this.currentOrStartRefresh()
  }

  /**
   * Force a bootstrap fetched after the browser identity changed. A refresh
   * already in flight may have been authorized for the previous identity, so
   * wait for it only to discard its result before starting the new request.
   */
  async refreshNowAfterAuthenticationChange(): Promise<void> {
    while (this.refreshPromise) {
      const staleRefresh = this.refreshPromise
      this.refreshGeneration += 1
      await staleRefresh.catch((error) => {
        this.options.logTransport?.("debug", "relay_bootstrap_refresh_discarded", {
          message: error instanceof Error ? error.message : String(error),
        })
      })
    }
    await this.startRefresh()
  }

  /** The kernel as the Cloud knows it: its daemon id. */
  relayTargetRef(): string | undefined {
    return this.relayTargetValue.daemon_id ?? undefined
  }

  requireRelayTarget(): RelayTarget {
    if (!this.relayTargetValue.daemon_id) {
      throw new Error("relay target daemon id is required")
    }
    return this.relayTargetValue
  }

  /** Same as `kernelOwnerKey(bootstrap)`, from the target and profile this client is bound to now. */
  get kernelOwnerKey(): string | null {
    return this.cachedOwnerKey
  }

  safeRelayTarget(): RelayTarget {
    return {
      daemon_id: this.relayTargetValue.daemon_id ?? null,
    }
  }

  redactedRelayUrl(): string {
    return redactedRelayUrl(this.relayUrlValue)
  }

  private currentOrStartRefresh(): Promise<void> {
    const authenticationGeneration = this.authenticationGeneration.current()
    if (
      this.refreshPromise
      && this.refreshPromiseAuthenticationGeneration === authenticationGeneration
    ) {
      return this.refreshPromise
    }
    return this.startRefresh()
  }

  private startRefresh(): Promise<void> {
    const generation = ++this.refreshGeneration
    const authenticationGeneration = this.authenticationGeneration.current()
    const refresh = this.refresh(generation, authenticationGeneration).finally(() => {
      if (
        this.refreshPromise === refresh
        && this.refreshPromiseGeneration === generation
        && this.refreshPromiseAuthenticationGeneration === authenticationGeneration
      ) {
        this.refreshPromise = null
        this.refreshPromiseGeneration = 0
        this.refreshPromiseAuthenticationGeneration = null
      }
    })
    this.refreshPromise = refresh
    this.refreshPromiseGeneration = generation
    this.refreshPromiseAuthenticationGeneration = authenticationGeneration
    return refresh
  }

  private async refresh(
    generation: number,
    authenticationGeneration: BrowserAuthenticationGeneration,
  ): Promise<void> {
    const startedAtMs = this.nowMs()
    const bootstrap = await this.options.refreshBootstrap?.()
    if (!bootstrap) {
      return
    }
    if (
      generation !== this.refreshGeneration
      || authenticationGeneration !== this.authenticationGeneration.current()
    ) {
      this.options.logTransport?.("debug", "relay_bootstrap_refresh_discarded", {
        message: "bootstrap refresh completed after its generation was superseded",
      })
      return
    }
    // Read everything before changing anything: a bootstrap this client cannot
    // use leaves the previous relay grant in place.
    const relayUrls = relayUrlsFromBootstrap(bootstrap, this.browserHostname())
    const relayTokenExpiresAtValueMs = relayTokenExpiresAtMs(bootstrap.relayTokenExpiresAt)
    const relayTarget = relayTargetFromBootstrap(bootstrap)
    this.relayUrlsValue = relayUrls
    this.relayUrlValue = relayUrls[0]
    this.relayTokenValue = bootstrap.relayToken
    this.relayTokenExpiresAtValueMs = relayTokenExpiresAtValueMs
    this.relayTargetValue = relayTarget
    this.localDaemonProtocolVersionValue = bootstrap.target.localDaemonProtocolVersion
    this.localConnectionAvailableValue = bootstrap.localConnectionAvailable === true
    this.profileValue = bootstrap.profile
    this.cachedOwnerKey = ownerKey(this.relayTargetValue.daemon_id, this.profileValue)
    this.options.logTransport?.("info", "relay_bootstrap_refreshed", {
      tokenExpiresAt: bootstrap.relayTokenExpiresAt,
      refreshMs: this.nowMs() - startedAtMs,
      endpointCount: this.relayUrlsValue.length,
      target: this.safeRelayTarget(),
    })
  }

  private nowMs(): number {
    return this.options.nowMs?.() ?? Date.now()
  }

  private browserHostname(): string {
    return this.options.browserHostname?.()
      ?? (typeof window === "undefined" ? "" : window.location.hostname)
  }
}

type RelayUrls = readonly [string, ...string[]]

/**
 * An explicit endpoint list is the whole truth: when Cloud admits none of its
 * relays (all draining, stale, offline or revoked), the client has no relay
 * rather than the legacy URL those endpoints replaced.
 */
function relayUrlsFromBootstrap(
  bootstrap: BrowserKernelBootstrap,
  browserHostname: string,
): RelayUrls {
  if ((bootstrap.relayEndpoints?.length ?? 0) === 0) {
    return [browserReachableRelayUrl(bootstrap.relayUrl, browserHostname)]
  }
  const [first, ...rest] = effectiveRelayEndpointsFromBootstrap(bootstrap)
    .map((endpoint) => browserReachableRelayUrl(endpoint.relayUrl, browserHostname))
  if (first === undefined) throw new Error("No relay is accepting connections for this kernel right now.")
  return [first, ...rest]
}

/**
 * Returns only origins that the authenticated bootstrap made effective for
 * browser display admission. Endpoint payloads do not get to self-attest an
 * origin, and an explicit endpoint list never falls back to the legacy URL.
 */
export function relayDisplayOriginsFromBootstrap(
  bootstrap: BrowserKernelBootstrap | null | undefined,
  browserHostname = typeof window === "undefined" ? "" : window.location.hostname,
): readonly string[] {
  if (!bootstrap) return []
  const endpoints = effectiveRelayEndpointsFromBootstrap(bootstrap)
  const relayUrls = endpoints.map((endpoint) => browserReachableRelayUrl(endpoint.relayUrl, browserHostname))
  if ((bootstrap.relayEndpoints?.length ?? 0) === 0) {
    relayUrls.push(browserReachableRelayUrl(bootstrap.relayUrl, browserHostname))
  }
  return [...new Set(relayUrls.map(relayUrlToDisplayOrigin).filter((origin): origin is string => origin !== null))]
}

function effectiveRelayEndpointsFromBootstrap(
  bootstrap: BrowserKernelBootstrap,
): readonly BrowserKernelRelayEndpoint[] {
  return [...(bootstrap.relayEndpoints ?? [])]
    .filter((endpoint) => endpoint.relayUrl && isUsableRelayEndpointStatus(endpoint.status))
    .sort((left, right) => {
      const leftStatus = relayEndpointStatusRank(left.status)
      const rightStatus = relayEndpointStatusRank(right.status)
      if (leftStatus !== rightStatus) {
        return leftStatus - rightStatus
      }
      if (left.selected !== right.selected) {
        return left.selected ? -1 : 1
      }
      return left.priority - right.priority
    })
}

function relayUrlToDisplayOrigin(value: string): string | null {
  try {
    const url = new URL(value)
    if (url.protocol === "ws:") url.protocol = "http:"
    if (url.protocol === "wss:") url.protocol = "https:"
    if (url.protocol !== "http:" && url.protocol !== "https:") return null
    return url.origin
  } catch {
    return null
  }
}

function browserReachableRelayUrl(relayUrl: string, browserHostname: string): string {
  if (browserHostname !== "host.docker.internal") {
    return relayUrl
  }
  try {
    const url = new URL(relayUrl)
    if (!["127.0.0.1", "localhost", "::1", "[::1]"].includes(url.hostname)) {
      return relayUrl
    }
    url.hostname = browserHostname
    return url.toString()
  } catch {
    return relayUrl
  }
}

function isUsableRelayEndpointStatus(status: string): boolean {
  switch (status.toUpperCase()) {
    case "DRAINING":
    case "STALE":
    case "OFFLINE":
    case "REVOKED":
      return false
    default:
      return true
  }
}

function relayEndpointStatusRank(status: string): number {
  switch (status.toUpperCase()) {
    case "ONLINE":
    case "HEALTHY":
      return 0
    case "DEGRADED":
      return 1
    case "DRAINING":
      return 2
    case "STALE":
      return 3
    case "OFFLINE":
      return 4
    case "REVOKED":
      return 5
    default:
      return 6
  }
}

/** The kernel and owner a bootstrap authenticates to, within its relay account and realm
 * (targets are unique per account, realm and daemon). Equal keys name the same kernel and
 * user whichever client object holds the connection; null when either is unknown. */
export function kernelOwnerKey(bootstrap: Pick<BrowserKernelBootstrap, "target" | "profile">): string | null {
  return ownerKey(bootstrap.target.daemonId, bootstrap.profile)
}

function ownerKey(daemonId: string | null | undefined, profile: BrowserKernelBootstrap["profile"]): string | null {
  if (!daemonId || !profile?.accountId || !profile.realmId || !profile.userId) return null
  return JSON.stringify([profile.accountId, profile.realmId, "id", daemonId, profile.userId])
}

function relayTargetFromBootstrap(bootstrap: BrowserKernelBootstrap): RelayTarget {
  return {
    daemon_id: bootstrap.target.daemonId ?? null,
  }
}
