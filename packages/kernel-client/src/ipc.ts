import { KernelCatalogReads, captureKernelCatalogRead } from './kernel-catalog-reads.js'
import { RelayFrameReceiver, relayTransportUrl, relayResponseInProgress } from "./relay-frame-transport.js"
import { TerminalLocalDirect } from "./terminal-local-direct.js"
import { TerminalRtcSocket } from "./terminal-rtc-socket.js"
import { RelayAuthRenewal, type RelayGrantProvider } from "./relay-auth-renewal.js"
import { RelaySubscriptionDiagnostics, type RelaySubscriptionDiagnostic } from "./relay-subscription-diagnostics.js"
export type { RelaySubscriptionDiagnostic } from "./relay-subscription-diagnostics.js"
import { relayAuthorization, requireRenewedRelayAuthorization, RelayAuthorizationRenewal, reauthenticateRelaySocket, relayCloseError, relayAuthorizationRenewalCapability, relayAuthorizationRenewalMinimumProtocolVersion } from "./relay-authorization.js"
import { issueCloudRelayClientTokenRequest } from "./ipc-relay-control-requests.js"
import { isLocalRelayIssuerEndpoint, type RelayAuthorizationIssuer } from "./relay-authorization.js"
import { randomUUID } from "node:crypto"
import {
  closeSync,
  constants as fsConstants,
  fstatSync,
  lstatSync,
  openSync,
  readFileSync,
  unlinkSync,
} from "node:fs"

import WebSocket from "ws"

import { kernelUpgradeRejectionHandler } from "./websocket-upgrade-rejection.js"

import { getKernelResourceTelemetryRequest } from "./ipc-kernel-control-requests.js"
import { requireKernelControlCapability } from "./ipc-control-capability.js"
import type { KernelEvent } from "./kernel-events.js"
import type {
  IpcEnvelope,
  KernelSocketLane,
  KernelTransportEventFrame,
  KernelTransportResponseFrame,
  RelayCloseFrame,
  RelayConnectedFrame,
  RelayEventFrame,
  RelayResponseFrame,
  RelayTarget,
} from "./kernel-transport-frames.js"
import type { KernelResourceTelemetryResponse } from "./kernel-types.js"
import { normalizeWebSocketRequest, type KernelRequestRoute, type KernelTarget } from "./kernel-transport-requests.js"
import {
  buildKernelSubscriptionTransportRequest,
  createKernelSessionSubscriptionStart,
  createRoomListSubscriptionStart,
  kernelSubscriptionScopeValue,
  type KernelSubscriptionState,
} from "./kernel-subscriptions.js"
import { readLocalKernelAuthToken } from "./local-kernel-auth-token.js"
import { LocalIpcError } from "./local-ipc-error.js"
import { waitsForKernelAuthorization } from "./kernel-authorization-request-policy.js"
import {
  createRelayKeypair,
  type RelayClientIdentity,
} from "./relay-crypto.js"
import type { EncryptedRelayPayload } from "./kernel-transport-frames.js"
import { decodeBinaryRelayEvent, decodeBinaryRelayResponse, decodeDisplayEvent } from "./browser-relay-crypto.js"
import {
  buildRelayConnectFrame,
  buildRelaySubscribeFrame,
  buildRelayUnsubscribeFrame,
  decryptRelayPayloadFromExpectedSender,
  normalizeRelayRequest,
} from "./relay-transport.js"
import { KernelPendingRequestRegistry } from "./websocket-pending-requests.js"
import { KernelRequestLifetime, waitForKernelRequestReplay } from "./websocket-request-lifetime.js"
import { formatTransportError, isWebSocketEndpoint } from "./websocket-transport-diagnostics.js"
import { KernelSocketResponsiveness } from "./kernel-socket-responsiveness.js"

// Slice start can cold-build the managed Linux image before returning the
// worker kernel endpoint. Keep the control request open long enough for first
// run provisioning while lifecycle progress remains request/response based.
const IPC_TIMEOUT_MS = 600_000
// A busy kernel still answers a loopback upgrade in milliseconds; one that has not after this long
// is not accepting, and the connect fails so the request can retry or report instead of waiting.
const LOCAL_HANDSHAKE_TIMEOUT_MS = 15_000
const DEFAULT_KERNEL_EVENT_STALE_MS = 0
const DEFAULT_KERNEL_PING_INTERVAL_MS = 5_000
const DEFAULT_KERNEL_MAX_MISSED_PONGS = 2
const IPC_WEBSOCKET_CLOSE_TIMEOUT_MS = 1_000
const IPC_CLIENT_CLOSE_TIMEOUT_MS = 1_500
const KERNEL_RECONNECT_BASE_DELAY_MS = 250
const KERNEL_RECONNECT_MAX_DELAY_MS = 5_000
const KERNEL_RECONNECT_JITTER_MS = 250
// A link that stayed up this long was healthy; a shorter one does not reset the backoff.
const KERNEL_RECONNECT_STABLE_LINK_MS = 60_000
// The kernel already announces planned reloads on the relay close frame.
const KERNEL_RELOAD_RECONNECT_WINDOW_MS = 10_000
const KERNEL_RELOAD_RECONNECT_JITTER_MS = 50
const KERNEL_CONTROL_REQUEST_RETRY_DEADLINE_MS = 60_000
const KERNEL_CONTROL_RESPONSE_STALL_MS = 5_000
// The kernel answers one replay of a finished command per ten seconds and tells the others
// `duplicate_command_unavailable`. A command that ran past the retry deadline is still owed its
// result, so its replays continue for three of those windows, counted once from the first refusal
// (never earlier than the original deadline): a command that ran longer than the retry deadline
// gets its first refusal late, and a kernel that keeps refusing must not keep the request alive.
const KERNEL_DUPLICATE_ANSWER_RETRY_MS = 30_000
// The kernel runs these again when they are replayed: they carry no request id
// its ledgers deduplicate, and it keeps them out of its command-result cache
// (`request_is_cacheable`, whose tests check this list). Worker control stops an App
// worker, which can outlast the stall window; a replay then meets the first
// one's operation guard and answers `busy` (or, once the first has finished,
// restarts the worker again or is refused by the uninstall's generation fence)
// although the first one succeeds. Once written, they wait for their answer
// and are never resent; losing the answer rejects with `outcome_unknown`.
// User view opens allocate instances/tabs and frontend calls may mutate App
// state. They likewise have no request-id receipts: neither may be resent.
const KERNEL_REQUESTS_RUN_AGAIN_ON_REPLAY = new Set(["ControlAppWorker", "UninstallApp", "OpenUserAppView", "ClientAppView", "CallUserAppView", "RespondToHandoff", "CreateTerminalPairingLink", "OwnerVault"])
const MAX_KERNEL_LOCAL_AUTH_TOKEN_BYTES = 8 * 1024

export type { KernelEvent } from "./kernel-events.js"
export { LocalIpcError } from "./local-ipc-error.js"
export { RelayClientIdentity } from "./relay-crypto.js"
export { TerminalRtcSocket } from "./terminal-rtc-socket.js"

type BoundKernelLocalAuthCredential = {
  endpoint: string
  token: string
}

const hostedPublicationEnvironmentNames = [
  "CHARIOX_PUBLICATION_AGENT_APP_AUDIT_URL",
  "CHARIOX_PUBLICATION_AGENT_APP_AUDIT_URL_FILE",
  "CHARIOX_PUBLICATION_CLOUD_API_URL",
  "CHARIOX_PUBLICATION_CLOUD_DEPLOYMENT_ID",
  "CHARIOX_PUBLICATION_CLOUD_RUNNER_KEY",
] as const

let kernelLocalAuthCredentialFromEnvironment: BoundKernelLocalAuthCredential | undefined

export function consumeKernelLocalAuthTokenFromEnv(endpoint = configuredLocalKernelEndpoint()): string | undefined {
  const rawAgentToken = process.env.CHARIOX_AGENT_CLI_TOKEN
  const rawEnvironmentToken = process.env.CHARIOX_KERNEL_LOCAL_AUTH_TOKEN
  const rawTokenFile = process.env.CHARIOX_KERNEL_LOCAL_AUTH_TOKEN_FILE
  delete process.env.CHARIOX_AGENT_CLI_TOKEN
  delete process.env.CHARIOX_KERNEL_LOCAL_AUTH_TOKEN
  delete process.env.CHARIOX_KERNEL_LOCAL_AUTH_TOKEN_FILE
  if (rawEnvironmentToken !== undefined && rawTokenFile !== undefined) {
    throw new Error("kernel local auth token and token file cannot both be configured")
  }
  if (kernelLocalAuthCredentialFromEnvironment) {
    if (rawAgentToken !== undefined || rawEnvironmentToken !== undefined || rawTokenFile !== undefined) {
      throw new Error("kernel local auth credential cannot be reconfigured after consumption")
    }
    const canonicalEndpoint = requireCanonicalLoopbackKernelEndpoint(endpoint)
    if (canonicalEndpoint !== kernelLocalAuthCredentialFromEnvironment.endpoint) {
      throw new Error(
        `kernel local auth credential is bound to kernel endpoint ${kernelLocalAuthCredentialFromEnvironment.endpoint}`,
      )
    }
    return kernelLocalAuthCredentialFromEnvironment.token
  }
  if (rawAgentToken !== undefined) {
    if (rawEnvironmentToken !== undefined || rawTokenFile !== undefined) {
      throw new Error("agent and kernel local auth credentials cannot both be configured")
    }
    const agentEndpoint = requireCanonicalLoopbackKernelEndpoint(configuredLocalKernelEndpoint())
    if (requireCanonicalLoopbackKernelEndpoint(endpoint) !== agentEndpoint) {
      throw new Error(`agent CLI credential is bound to kernel endpoint ${agentEndpoint}`)
    }
    const token = rawAgentToken.trim()
    if (!token) throw new Error("agent CLI credential must not be empty")
    kernelLocalAuthCredentialFromEnvironment = { endpoint: agentEndpoint, token }
    return token
  }
  if (rawEnvironmentToken === undefined && rawTokenFile === undefined) return undefined

  const canonicalEndpoint = requireCanonicalLoopbackKernelEndpoint(endpoint)
  const environmentToken = rawEnvironmentToken?.trim()
  const tokenFile = rawTokenFile?.trim()
  if (rawEnvironmentToken !== undefined && !environmentToken) {
    throw new Error("kernel local auth token must not be empty")
  }
  if (rawTokenFile !== undefined && !tokenFile) {
    throw new Error("kernel local auth token file path must not be empty")
  }
  if (environmentToken && isHostedPublicationGateway()) {
    throw new Error("hosted publication gateways require a one-shot kernel local auth token file")
  }
  const token = environmentToken ?? readPrivateKernelLocalAuthToken(tokenFile!)
  kernelLocalAuthCredentialFromEnvironment = { endpoint: canonicalEndpoint, token }
  return token
}

function readPrivateKernelLocalAuthToken(path: string): string {
  let descriptor: number
  try {
    descriptor = openSync(path, fsConstants.O_RDONLY | fsConstants.O_NOFOLLOW)
  } catch (error) {
    throw new Error(`kernel local auth token file could not be opened safely: ${String(error)}`)
  }
  try {
    const metadata = fstatSync(descriptor)
    const currentUid = process.getuid?.()
    if (
      !metadata.isFile()
      || (metadata.mode & 0o077) !== 0
      || (currentUid !== undefined && metadata.uid !== currentUid)
      || metadata.nlink !== 1
      || metadata.size > MAX_KERNEL_LOCAL_AUTH_TOKEN_BYTES
    ) {
      throw new Error(
        "kernel local auth token file must be a bounded, single-link owned regular file with mode 0600",
      )
    }
    const pathMetadata = lstatSync(path)
    if (
      !pathMetadata.isFile()
      || pathMetadata.isSymbolicLink()
      || pathMetadata.dev !== metadata.dev
      || pathMetadata.ino !== metadata.ino
    ) {
      throw new Error("kernel local auth token file changed while it was being consumed")
    }
    unlinkSync(path)
    if (fstatSync(descriptor).nlink !== 0) {
      throw new Error("kernel local auth token file was not consumed from its validated descriptor")
    }
    const token = readFileSync(descriptor, "utf8").trim()
    if (!token) throw new Error("kernel local auth token file must not be empty")
    return token
  } finally {
    closeSync(descriptor)
  }
}

function requireCanonicalLoopbackKernelEndpoint(endpoint: string): string {
  const canonicalEndpoint = canonicalLoopbackKernelEndpoint(endpoint)
  if (!canonicalEndpoint) {
    throw new Error("kernel local auth credentials require an exact canonical loopback kernel endpoint")
  }
  return canonicalEndpoint
}

function canonicalLoopbackKernelEndpoint(endpoint: string): string | null {
  let url: URL
  try {
    url = new URL(endpoint)
  } catch {
    return null
  }
  if (
    url.protocol !== "ws:"
    || (url.hostname !== "127.0.0.1" && url.hostname !== "[::1]")
    || url.username !== ""
    || url.password !== ""
    || url.pathname !== "/"
    || url.search !== ""
    || url.hash !== ""
  ) {
    return null
  }
  return url.href
}

function configuredLocalKernelEndpoint() {
  return process.env.CHARIOX_KERNEL_URL?.trim()
    || `ws://${process.env.CHARIOX_KERNEL_HOST?.trim() || "127.0.0.1"}:${process.env.CHARIOX_KERNEL_PORT?.trim() || "43118"}`
}

function isHostedPublicationGateway() {
  return hostedPublicationEnvironmentNames.some((name) => Boolean(process.env[name]?.trim()))
}

/** MP-08/MP-10: fixed transport metadata only; never auth or packet contents. */
/** A frame is present for events the kernel streamed, absent for events the client raises itself. */
export type KernelEventHandler = (event: KernelEvent, frame?: KernelTransportEventFrame<KernelEvent>) => void

export type KernelTransportDiagnostic = {
  lane: "control" | "event"
  cause: "reset" | "request_replay" | "heartbeat_missed" | "heartbeat_failed" | "socket_close" | "socket_error" | "lease_response_refused" | "lease_transport_failed"
    | "renewal_failed" | "authorization_ended"
  local: boolean
  missedPongs: number
  operation?: string
  code?: string | null
  retryable?: boolean
  closeCode?: number
  retrying?: boolean
  sequenceMatches?: boolean
  expired?: boolean
}

export type LocalIpcClientOptions = {
  onTransportDiagnostic?: ((diagnostic: KernelTransportDiagnostic) => void) | undefined
  /** State directory of a private local kernel; never used for relay connections. */
  localAuthEnvironment?: NodeJS.ProcessEnv | undefined
  localAuthToken?: string | undefined
  relayAuthToken?: string | undefined
  targetDaemonId?: string | undefined
  targetDaemonAlias?: string | undefined
  kernelEventStaleMs?: number | undefined
  kernelPingIntervalMs?: number | undefined
  kernelMaxMissedPongs?: number | undefined
  reconnectJitterMs?: number | undefined
  reconnectRandom?: (() => number) | undefined
  controlRequestRetryDeadlineMs?: number | undefined
  duplicateAnswerRetryMs?: number | undefined
  controlResponseStallMs?: number | undefined
  relayIdentity?: RelayClientIdentity | undefined
  relayAuthorizationIssuer?: RelayAuthorizationIssuer | undefined
  /** Another kernel for the local kernel to forward requests and event subscriptions to (requests also take a list of kernels or "all"); ignored in relay mode. */
  kernel?: KernelTarget | undefined
  /** Idempotency key sent as the request's command id; ignored in relay mode. */
  commandId?: string | undefined
  /** Covered scheduled-job credential (row 819); accepted over local ws+unix:// only. */
  accessJobToken?: string | undefined
  /** The kernel ended an acknowledged subscription by answering its request a second time with an error. */
  onSubscriptionEnded?: ((error: LocalIpcError) => void) | undefined
}

export class LocalIpcClient {
  prioritizeInteractiveDisplay(): () => void { return this.catalogReads.hold() }

  isReceivingKernelResponse(): boolean { return relayResponseInProgress(this.getWebSocket("control")) }

  private readonly catalogReads = new KernelCatalogReads()
  private readonly transportObserver: LocalIpcClientOptions["onTransportDiagnostic"]
  private readonly subscriptionEndedObserver: LocalIpcClientOptions["onSubscriptionEnded"]
  readonly socketPath: string
  private readonly relayIssuer: LocalIpcClient | null
  private readonly relayIssuerDaemonId: string | null
  private relayIssuerNoticeSent = false
  private readonly localAuthEnvironment: NodeJS.ProcessEnv
  private readonly localAuthEndpoint: string | null
  private readonly localAuthToken: string | null
  private readonly accessJobToken: string | null
  private relayAuthToken: string | null
  private relayAuthRenewal: RelayAuthRenewal | undefined
  private renewalRetainers = 0
  private renewalCloseRequested = false
  private readonly relayTarget: RelayTarget | null
  private readonly relayIdentity: RelayClientIdentity | null
  private readonly terminalLocalDirect: TerminalLocalDirect | null
  private relayRenewal: RelayAuthorizationRenewal | null = null
  private relayRenewalNegotiated = false
  private relayAuthorizationFailure: LocalIpcError | null = null
  private relayAuthorizationClosureEmitted = false
  private controlWebsocket: WebSocket | null = null
  private eventWebsocket: WebSocket | null = null
  private connectingControlWebsocket: WebSocket | null = null
  private connectingEventWebsocket: WebSocket | null = null
  private controlWebsocketConnectPromise: Promise<WebSocket> | null = null
  private eventWebsocketConnectPromise: Promise<WebSocket> | null = null
  private readonly pendingRequests = new KernelPendingRequestRegistry(IPC_TIMEOUT_MS)
  private readonly drainingControlSockets = new Set<WebSocket>()
  private readonly rotatedControlSockets = new WeakSet<WebSocket>()
  private readonly requestLifetime = new KernelRequestLifetime()
  private readonly requestKinds = new Map<string, number>()
  private readonly requestTimeline: Array<[string, number]> = []
  private readonly relaySubscriptionDiagnostics = new RelaySubscriptionDiagnostics()
  private eventHandlers = new Set<KernelEventHandler>()
  private activeKernelSubscription: KernelSubscriptionState | null = null
  private reconnectTimeout: NodeJS.Timeout | null = null
  private localHandshakeTimeoutMs = LOCAL_HANDSHAKE_TIMEOUT_MS
  private reconnectDelayMs = 250
  private linkResumedAt: number | null = null
  private kernelReloadUntilMs = 0
  private lastReceivedEventId: number | null = null
  private lastKernelEventAtMs = 0
  private readonly relaySubscriptionSockets = new WeakMap<KernelSubscriptionState, WebSocket>()
  private readonly pendingRelaySubscribes = new WeakMap<KernelSubscriptionState, Promise<void>>()
  private kernelEventWatchdog: NodeJS.Timeout | null = null
  private controlHeartbeat: NodeJS.Timeout | null = null
  private eventHeartbeat: NodeJS.Timeout | null = null
  private readonly reconnectJitterMs: number
  private readonly reconnectRandom: () => number
  private readonly controlRequestRetryDeadlineMs: number
  private readonly duplicateAnswerRetryMs: number
  private readonly controlResponseStallMs: number
  private missedControlPongs = 0
  private readonly socketResponsiveness = new KernelSocketResponsiveness()
  private missedEventPongs = 0
  private suppressNextControlCloseEvent = false
  private suppressNextEventCloseEvent = false
  private controlRelayDaemonPublicKey: string | null = null
  private eventRelayDaemonPublicKey: string | null = null
  private readonly kernelEventStaleMs: number
  private readonly kernelPingIntervalMs: number
  private readonly kernelMaxMissedPongs: number
  private readonly requestRoute: KernelRequestRoute

  constructor(endpoint: string, options: LocalIpcClientOptions = {}) {
    this.transportObserver = options.onTransportDiagnostic
    this.subscriptionEndedObserver = options.onSubscriptionEnded
    this.requestRoute = { kernel: options.kernel, commandId: options.commandId }
    if (!isWebSocketEndpoint(endpoint)) {
      if (endpoint.includes("://") && !endpoint.startsWith("unix://")) throw new Error("unsupported kernel endpoint")
      endpoint = `ws+unix://${endpoint.replace(/^unix:\/\//, "")}`
    }
    if (endpoint.startsWith("ws+unix://") && (options.localAuthToken !== undefined || options.relayAuthToken !== undefined)) {
      throw new Error("Unix kernel access uses OS process identity, without bearer credentials")
    }
    if (!endpoint.startsWith("ws+unix://") && options.accessJobToken !== undefined) {
      throw new Error("Access job credentials can only be used with local Unix kernel access")
    }
    const trimmedAccessJobToken = options.accessJobToken?.trim()
    if (options.accessJobToken !== undefined && !trimmedAccessJobToken) {
      throw new Error("Access job credential must not be empty")
    }
    this.accessJobToken = trimmedAccessJobToken ?? null
    this.socketPath = endpoint
    const localAuthEnvironment = options.localAuthEnvironment ?? process.env
    this.localAuthEnvironment = {
      CHARIOX_HOME: localAuthEnvironment.CHARIOX_HOME,
      XDG_STATE_HOME: localAuthEnvironment.XDG_STATE_HOME,
      HOME: localAuthEnvironment.HOME,
    }
    const staleMs = options.kernelEventStaleMs ?? DEFAULT_KERNEL_EVENT_STALE_MS
    this.kernelEventStaleMs = staleMs > 0 ? Math.max(staleMs, 250) : 0
    this.kernelPingIntervalMs = Math.max(options.kernelPingIntervalMs ?? DEFAULT_KERNEL_PING_INTERVAL_MS, 250)
    this.kernelMaxMissedPongs = Math.max(options.kernelMaxMissedPongs ?? DEFAULT_KERNEL_MAX_MISSED_PONGS, 1)
    this.reconnectJitterMs = Math.max(options.reconnectJitterMs ?? KERNEL_RECONNECT_JITTER_MS, 0)
    this.reconnectRandom = options.reconnectRandom ?? Math.random
    this.controlRequestRetryDeadlineMs = Math.max(
      options.controlRequestRetryDeadlineMs ?? KERNEL_CONTROL_REQUEST_RETRY_DEADLINE_MS,
      0,
    )
    this.duplicateAnswerRetryMs = Math.max(options.duplicateAnswerRetryMs ?? KERNEL_DUPLICATE_ANSWER_RETRY_MS, 0)
    this.controlResponseStallMs = Math.max(
      options.controlResponseStallMs ?? KERNEL_CONTROL_RESPONSE_STALL_MS,
      10,
    )
    this.relayAuthToken = options.relayAuthToken?.trim() || null
    this.relayIdentity = options.relayIdentity ?? null
    const issuer = options.relayAuthorizationIssuer
    if (issuer && (!this.relayAuthToken || !issuer.daemonId || !isLocalRelayIssuerEndpoint(issuer.endpoint))) throw new Error("relay renewal issuer must identify an authenticated local kernel")
    this.relayIssuerDaemonId = issuer?.daemonId ?? null
    this.relayIssuer = issuer ? new LocalIpcClient(issuer.endpoint, {localAuthEnvironment, kernelPingIntervalMs: 60_000, controlRequestRetryDeadlineMs: 0, controlResponseStallMs: 10_000}) : null
    if (this.relayIdentity && !this.relayAuthToken) {
      throw new Error("a CLI relay identity can only be used with relay transport")
    }
    const explicitLocalAuthToken = options.localAuthToken?.trim()
    if (options.localAuthToken !== undefined && !explicitLocalAuthToken) {
      throw new Error("kernel local auth token must not be empty")
    }
    if (explicitLocalAuthToken && (
      process.env.CHARIOX_AGENT_CLI_TOKEN !== undefined
      || process.env.CHARIOX_KERNEL_LOCAL_AUTH_TOKEN !== undefined
      || process.env.CHARIOX_KERNEL_LOCAL_AUTH_TOKEN_FILE !== undefined
    )) {
      throw new Error("explicit and environment kernel local auth credentials cannot both be configured")
    }
    // A terminal may inherit credentials for its local renewal issuer. A relay
    // connection leaves them untouched and never attaches them to its transport.
    if (this.relayAuthToken && explicitLocalAuthToken) {
      throw new Error("kernel local auth credentials cannot be used with relay transport")
    }
    if (explicitLocalAuthToken && isHostedPublicationGateway()) {
      throw new Error("hosted publication gateways require a one-shot kernel local auth token file")
    }
    this.localAuthToken = this.relayAuthToken || endpoint.startsWith("ws+unix://")
      ? null
      : explicitLocalAuthToken ?? consumeKernelLocalAuthTokenFromEnv(endpoint) ?? null
    this.localAuthEndpoint = this.localAuthToken
      ? requireCanonicalLoopbackKernelEndpoint(endpoint)
      : null
    this.relayTarget = this.relayAuthToken
      ? {
        daemon_id: options.targetDaemonId?.trim() || null,
        daemon_alias: options.targetDaemonAlias?.trim() || null,
      }
      : null
    this.terminalLocalDirect = this.relayAuthToken && this.relayTarget && this.relayIdentity
      ? new TerminalLocalDirect({ relayUrl: this.socketPath, token: () => this.relayAuthToken!, target: this.relayTarget,
        onDiagnostic: diagnostic => this.reportTransportDiagnostic("control", diagnostic.cause, diagnostic),
        identity: this.relayIdentity,
        eligible: () => this.localDirectEligible(this.relayTarget!),
        remoteEligible: () => this.remoteDirectEligible(this.relayTarget!),
        retryCarrier: (lane?: KernelSocketLane, allowDirectRotation = false) => {
          const lanes: KernelSocketLane[] = lane ? [lane] : ["control", "event"]
          for (const targetLane of lanes) {
            if (!this.terminalLocalDirect?.hasStaged(targetLane)) continue
            this.retryCarrierUpgrade(targetLane, allowDirectRotation)
          }
        },
        onCooldownExpired: () => {
          for (const lane of ["control", "event"] as const) {
            const socket = this.getWebSocket(lane)
            if (!socket || socket.readyState !== WebSocket.OPEN) continue
            if (this.terminalLocalDirect?.isLocal(socket)) continue
            const key = this.getRelayDaemonPublicKey(lane)
            if (key) this.terminalLocalDirect?.stageRemoteInBackground(lane, key)
          }
        },
        onVoluntaryDemote: (directSocket: WebSocket) => {
          void this.voluntaryDemoteToRelay(directSocket)
        },
      }) : null
  }

  protected localDirectEligible(_target: RelayTarget): boolean { return false }

  private retireSocketGracefully(socket: WebSocket): void {
    if (socket instanceof TerminalRtcSocket) {
      socket.close(1000, "carrier rotated")
      return
    }
    socket.terminate()
  }

  private finishDrainingControlSocket(socket: WebSocket): void {
    if (!this.drainingControlSockets.delete(socket)) return
    this.retireSocketGracefully(socket)
  }

  private retryCarrierUpgrade(lane: KernelSocketLane = "control", allowDirectRotation = false): void {
    const socket = this.getWebSocket(lane)
    if (!socket) return
    const currentlyDirect = this.terminalLocalDirect?.isLocal(socket) === true
    if (currentlyDirect && !allowDirectRotation) return
    if (!this.terminalLocalDirect?.hasStaged(lane)) return
    const expectedKey = this.getRelayDaemonPublicKey(lane)
    const replacement = expectedKey ? this.terminalLocalDirect?.takeStaged(lane, expectedKey) : null
    if (!replacement || !expectedKey) return
    // Adopt the staged direct carrier through the unified swap path for both
    // initial relay->direct promotion and direct->direct rotation: control
    // drains in-flight requests on the old socket while new commands go to the
    // replacement, and event preserves any pending public subscribe attempt.
    this.adoptReplacementRelaySocket(lane, socket, replacement, new RelayFrameReceiver(), expectedKey)
    if (lane === "event" && this.activeKernelSubscription && !this.pendingRelaySubscribes.has(this.activeKernelSubscription)) {
      this.scheduleReconnect(0)
    }
  }

  private async voluntaryDemoteToRelay(directSocket: WebSocket): Promise<void> {
    if (!this.isRelayMode() || !this.relayAuthToken || !this.relayTarget) return
    const lane: KernelSocketLane | null = this.getWebSocket("control") === directSocket
      ? "control"
      : this.getWebSocket("event") === directSocket
        ? "event"
        : null
    if (!lane) return
    const expectedKey = this.getRelayDaemonPublicKey(lane)
    if (!expectedKey) return
    // Prepare and authenticate a replacement relay socket BEFORE retiring direct.
    let replacement: {
      socket: WebSocket
      relayFrames: RelayFrameReceiver
      failed: () => boolean
      detachStandby: () => Array<{ data: WebSocket.RawData; isBinary: boolean }>
    }
    try {
      replacement = await this.openAuthenticatedRelayReplacement(expectedKey)
    } catch {
      // Replacement admission failed: keep serving on the working direct socket.
      return
    }
    if (
      this.getWebSocket(lane) !== directSocket
      || replacement.socket.readyState !== WebSocket.OPEN
      || replacement.failed()
    ) {
      replacement.detachStandby()
      replacement.socket.terminate()
      return
    }
    // Swap immediately: new commands route to the live relay socket while any
    // in-flight requests (including protected commands) drain on directSocket.
    this.adoptReplacementRelaySocket(
      lane,
      directSocket,
      replacement.socket,
      replacement.relayFrames,
      expectedKey,
      replacement.detachStandby,
    )
    if (lane === "event" && this.activeKernelSubscription && !this.pendingRelaySubscribes.has(this.activeKernelSubscription)) {
      this.scheduleReconnect(0)
    }
  }

  private relayReplacementHandshakeTimeoutMs = 10_000

  private openAuthenticatedRelayReplacement(expectedKey: string): Promise<{
    socket: WebSocket
    relayFrames: RelayFrameReceiver
    failed: () => boolean
    detachStandby: () => Array<{ data: WebSocket.RawData; isBinary: boolean }>
  }> {
    return new Promise((resolve, reject) => {
      const socket = this.openKernelWebSocket()
      const relayFrames = new RelayFrameReceiver()
      const bufferedMessages: Array<{ data: WebSocket.RawData; isBinary: boolean }> = []
      let settled = false
      let standbyFailed = false
      const swallowTeardownError = () => {}
      const onStandbyMessage = (data: WebSocket.RawData, isBinary: boolean) => {
        bufferedMessages.push({ data, isBinary })
      }
      const onStandbyError = () => {
        standbyFailed = true
        socket.off("message", onStandbyMessage)
        bufferedMessages.length = 0
        socket.terminate()
      }
      const timer = setTimeout(() => fail("relay replacement handshake timed out"), this.relayReplacementHandshakeTimeoutMs)
      timer.unref()
      const cleanup = () => {
        clearTimeout(timer)
        socket.off("open", onOpen)
        socket.off("message", onMessage)
        socket.off("error", onError)
        socket.off("close", onClose)
      }
      const fail = (message: string) => {
        if (settled) return
        settled = true
        // Keep an error listener installed through terminate() teardown so an
        // async `ws` error emitted during a stalled upgrade never crashes the CLI.
        socket.on("error", swallowTeardownError)
        cleanup()
        socket.terminate()
        reject(new Error(message))
      }
      const onError = () => fail("relay replacement error")
      const onClose = () => fail("relay replacement closed before admission")
      const onOpen = () => {
        try {
          socket.send(JSON.stringify(buildRelayConnectFrame(this.relayAuthToken!, this.relayTarget!)))
        } catch {
          fail("relay replacement connect send failed")
        }
      }
      const onMessage = (data: WebSocket.RawData) => {
        let frame: RelayConnectedFrame | RelayCloseFrame
        try {
          const text = relayFrames.receive(String(data), receipt => socket.send(receipt))
          if (text === null) return
          frame = JSON.parse(text) as RelayConnectedFrame | RelayCloseFrame
        } catch {
          fail("relay replacement invalid handshake frame")
          return
        }
        if (frame.kind === "client_connected") {
          if (!relayTargetMatches(frame.target, this.relayTarget) || frame.daemon_public_key !== expectedKey) {
            fail("relay replacement identity mismatch")
            return
          }
          this.terminalLocalDirect?.setIceServers((frame as { ice_servers?: unknown }).ice_servers)
          settled = true
          // Keep standby error and message listeners installed across the async
          // handoff until adoptReplacementRelaySocket attaches the live handlers,
          // so no incoming relay frame drops its transport_ack receipt.
          socket.on("error", onStandbyError)
          socket.on("message", onStandbyMessage)
          cleanup()
          resolve({
            socket,
            relayFrames,
            failed: () => standbyFailed,
            detachStandby: () => {
              socket.off("error", onStandbyError)
              socket.off("message", onStandbyMessage)
              return bufferedMessages.splice(0, bufferedMessages.length)
            },
          })
          return
        }
        fail("relay replacement refused")
      }
      socket.once("open", onOpen)
      socket.on("message", onMessage)
      socket.once("error", onError)
      socket.once("close", onClose)
    })
  }

  private adoptReplacementRelaySocket(
    lane: KernelSocketLane,
    previousSocket: WebSocket,
    socket: WebSocket,
    relayFrames: RelayFrameReceiver,
    daemonPublicKey: string,
    detachStandby?: () => Array<{ data: WebSocket.RawData; isBinary: boolean }>,
  ): void {
    this.setSuppressNextCloseEvent(lane, true)
    this.clearKernelHeartbeat(lane)
    this.setWebSocket(lane, socket)
    this.setRelayDaemonPublicKey(lane, daemonPublicKey)
    this.setSuppressNextCloseEvent(lane, false)
    this.startKernelHeartbeat(socket, lane)
    const handleRuntimeMessage = (data: WebSocket.RawData, isBinary: boolean) => {
      const isActive = this.getWebSocket(lane) === socket
      const isDraining = lane === "control" && this.drainingControlSockets.has(socket)
      if (!isActive && !isDraining) return
      try {
        if (isBinary) {
          const raw = Buffer.isBuffer(data) ? data : Buffer.concat(Array.isArray(data) ? data : [Buffer.from(data)])
          const bytes = relayFrames.receiveBinary(Uint8Array.from(raw).buffer, frame => {
            this.pendingRequests.noteTransportProgress(lane, socket)
            socket.send(frame)
          })
          if (bytes === null) return
          const wire = new Uint8Array(bytes)
          const frame = wire[3] === 50 ? decodeBinaryRelayResponse(wire) : decodeBinaryRelayEvent(wire)
          const key = frame.kind === "client_response" ? "encrypted_response" : "encrypted_event"
          const payload = frame.kind === "client_response" ? frame.encrypted_response : frame.encrypted_event
          this.handleWebSocketMessage(Buffer.from(JSON.stringify({
            ...frame,
            [key]: { ...payload, ciphertext: Buffer.from(payload.ciphertext).toString("base64") },
          })), lane, socket)
          if (isDraining && !this.pendingRequests.hasPendingForSocket(socket)) {
            this.finishDrainingControlSocket(socket)
          }
          return
        }
        const text = relayFrames.receive(String(data), frame => {
          this.pendingRequests.noteTransportProgress(lane, socket)
          socket.send(frame)
        })
        if (text !== null) {
          this.handleWebSocketMessage(Buffer.from(text), lane, socket)
          if (isDraining && !this.pendingRequests.hasPendingForSocket(socket)) {
            this.finishDrainingControlSocket(socket)
          }
        }
      } catch {
        if (isDraining) {
          this.pendingRequests.rejectForSocket(socket, "invalid relay transport frame")
          this.finishDrainingControlSocket(socket)
        } else {
          this.rejectPending("invalid relay transport frame", lane, socket)
          socket.terminate()
        }
      }
    }
    socket.on("message", handleRuntimeMessage)
    socket.on("pong", () => {
      if (this.getWebSocket(lane) !== socket) return
      this.socketResponsiveness.recordPong(socket)
      this.setMissedKernelPongs(lane, 0)
    })
    socket.once("close", (code: number, reason: Buffer) => {
      const closeMessage = reason.length > 0 ? reason.toString("utf8") : `kernel websocket closed${code ? ` (${code})` : ""}`
      if (lane === "control" && this.drainingControlSockets.delete(socket)) {
        this.pendingRequests.rejectForSocket(socket, closeMessage)
        return
      }
      if (this.getWebSocket(lane) !== socket) return
      this.reportTransportDiagnostic(lane, "socket_close", { closeCode: code })
      const suppressed = this.getSuppressNextCloseEvent(lane)
      this.setSuppressNextCloseEvent(lane, false)
      if (this.handleRelayTokenRefusal(closeMessage)) return
      this.rejectPending(closeMessage, lane, socket)
      this.setWebSocket(lane, null)
      this.setRelayDaemonPublicKey(lane, null)
      this.clearKernelHeartbeat(lane)
      if (!suppressed) {
        this.emitSyntheticEvent({ event: "transport_closed", message: closeMessage })
        if (lane === "event") this.scheduleReconnect()
      }
    })
    socket.on("error", (error: unknown) => {
      const message = formatTransportError(error, this.socketPath)
      if (lane === "control" && this.drainingControlSockets.delete(socket)) {
        this.pendingRequests.rejectForSocket(socket, message)
        return
      }
      if (this.getWebSocket(lane) !== socket) return
      this.reportTransportDiagnostic(lane, "socket_error")
      const suppressed = this.getSuppressNextCloseEvent(lane)
      this.setSuppressNextCloseEvent(lane, false)
      this.rejectPending(message, lane, socket)
      this.setWebSocket(lane, null)
      this.setRelayDaemonPublicKey(lane, null)
      this.clearKernelHeartbeat(lane)
      if (!suppressed) {
        this.emitSyntheticEvent({ event: "transport_closed", message })
        if (lane === "event") this.scheduleReconnect()
      }
    })
    const bufferedMessages = detachStandby?.() ?? []
    for (const buffered of bufferedMessages) {
      if (this.getWebSocket(lane) !== socket || socket.readyState !== WebSocket.OPEN) break
      handleRuntimeMessage(buffered.data, buffered.isBinary)
    }
    if (lane === "control") {
      this.rotatedControlSockets.add(previousSocket)
    }
    if (lane === "control" && this.pendingRequests.hasPendingForSocket(previousSocket) && previousSocket.readyState === WebSocket.OPEN) {
      // Keep the retiring carrier open ONLY to receive replies for requests
      // already written to it; all new commands go to the adopted replacement.
      this.drainingControlSockets.add(previousSocket)
    } else {
      if (lane === "event") {
        // Retire any in-flight event subscribe bind on previousSocket with
        // `event_carrier_rotated` so sendRelaySubscribeOnce seamlessly rebinds
        // on the live replacement socket and resolves the public caller promise.
        this.pendingRequests.rejectForSocket(previousSocket, "event carrier rotated", "event_carrier_rotated")
        const activeSub = this.activeKernelSubscription
        if (activeSub && this.relaySubscriptionSockets.get(activeSub) === previousSocket) {
          activeSub.relayDecryptEvent = null
          activeSub.relayPublicKey = null
          this.relaySubscriptionSockets.delete(activeSub)
        }
      } else {
        this.pendingRequests.rejectForSocket(previousSocket, "control carrier rotated")
      }
      this.retireSocketGracefully(previousSocket)
    }
    if (!this.terminalLocalDirect?.isLocal(socket)) {
      this.startRelayAuthorizationRenewal()
    }
  }

  /** Remote id-addressed kernels (not alias-only) automatically upgrade to WebRTC direct in the background when faster than the relay. */
  protected remoteDirectEligible(target: RelayTarget): boolean {
    return Boolean(target.daemon_id && !target.daemon_id.startsWith("slice:"))
  }

  isLocalDirectTransport(): boolean {
    return this.terminalLocalDirect?.isLocal(this.controlWebsocket) === true
  }

  supportsKernelEvents() {
    return isWebSocketEndpoint(this.socketPath)
  }

  isRelayTransport() {
    return this.isRelayMode()
  }

  getRelayClientIdentity(): RelayClientIdentity | null {
    return this.relayIdentity
  }

  private isRelayMode() {
    return this.relayAuthToken != null
  }

  /** Requests written to the kernel by kind (no payloads); drills read it as "requests on open". */
  requestStats(): { count: number; kinds: Record<string, number>; timeline: Array<[string, number]> } {
    const kinds = Object.fromEntries(this.requestKinds)
    return { count: [...this.requestKinds.values()].reduce((sum, n) => sum + n, 0), kinds, timeline: [...this.requestTimeline] }
  }

  private countRequest(request: unknown): void {
    const kind = typeof request === "string" ? request
      : request && typeof request === "object" ? Object.keys(request)[0] ?? "unknown" : "unknown"
    this.requestKinds.set(kind, (this.requestKinds.get(kind) ?? 0) + 1)
    // [kind, ms since process start], bounded: enough to order the requests of an open.
    if (this.requestTimeline.length < 64) this.requestTimeline.push([kind, Math.round(process.uptime() * 1000)])
  }

  private canRecheckCapabilityOnReplacement(admittedSocket: WebSocket | undefined, rotations: number): boolean {
    const activeSocket = this.getWebSocket("control")
    return admittedSocket !== undefined
      && activeSocket !== null
      && activeSocket !== admittedSocket
      && activeSocket.readyState === WebSocket.OPEN
      && this.rotatedControlSockets.has(admittedSocket)
      && !this.relayAuthorizationFailure
      && rotations < 4
  }

  async send<TResponse>(request: unknown): Promise<TResponse> {
    request = captureKernelCatalogRead(request)
    for (let rotations = 0; ; rotations++) {
      let admittedSocket: WebSocket | undefined
      let capabilityQueryTransportError: unknown = null
      try {
        await requireKernelControlCapability(async query => {
          admittedSocket = await this.ensureWebSocket("control")
          try {
            return await this.sendWebSocket(query, "control", admittedSocket, { kernel: this.requestRoute.kernel })
          } catch (error) {
            capabilityQueryTransportError = error
            throw error
          }
        }, request)
      } catch (error) {
        // If the retiring rotated carrier closed/expired while the read-only
        // capability probe was draining (before the command itself was ever
        // written), recheck capability on the live replacement.
        if (
          error === capabilityQueryTransportError
          && error instanceof LocalIpcError
          && (error.retryable || error.operation === "admit kernel control")
          && this.canRecheckCapabilityOnReplacement(admittedSocket, rotations)
        ) {
          continue
        }
        throw error
      }
      if (!admittedSocket) {
        return this.catalogReads.run(request, this.socketPath, () => this.sendUnchecked<TResponse>(request))
      }
      // If a voluntary carrier promotion/rotation swapped the control socket
      // while the read-only capability query was in flight, recheck capability
      // on the live replacement before writing the command once.
      if (this.canRecheckCapabilityOnReplacement(admittedSocket, rotations)) {
        continue
      }
      return this.sendWebSocket<TResponse>(request, "control", admittedSocket)
    }
  }

  private sendUnchecked<TResponse>(request: unknown): Promise<TResponse> {
    return this.sendWebSocket(request)
  }

  async getManagedTargetResourceTelemetry(options: {
    kernelRef?: string | null
    machineRef?: string | null
  } = {}): Promise<KernelResourceTelemetryResponse> {
    return this.send<KernelResourceTelemetryResponse>(getKernelResourceTelemetryRequest(options))
  }

  /** `resumeFromEventId` starts a new subscription after that event of the kernel's (or the routed kernel's) stream. */
  async subscribeToKernelEvents(
    sessionId: string,
    attachmentId: string,
    options: { readonly heartbeatIntervalMs?: number; readonly resumeFromEventId?: number | null } = {},
  ): Promise<void> {
    const resumeFromEventId = options.resumeFromEventId ?? null
    if (!this.supportsKernelEvents()) {
      return
    }
    const previous = this.activeKernelSubscription
    if (this.isRelayMode() && previous?.scope === "session"
      && previous.sessionId === sessionId && previous.attachmentId === attachmentId) {
      if (previous.heartbeatIntervalMs === options.heartbeatIntervalMs) {
        await this.sendRelaySubscribe(previous, this.lastReceivedEventId)
        return
      }
      await this.retireRelaySubscription(previous)
    }
    const start = createKernelSessionSubscriptionStart({
      previous: this.activeKernelSubscription,
      lastReceivedEventId: this.lastReceivedEventId,
      sessionId,
      attachmentId,
      relaySubscriptionId: this.isRelayMode() ? randomUUID() : null,
      heartbeatIntervalMs: options.heartbeatIntervalMs,
    })
    const resumeFrom = start.resumeFromEventId ?? resumeFromEventId
    if (start.resetLastReceivedEventId) {
      this.lastReceivedEventId = resumeFromEventId
    }
    this.activeKernelSubscription = start.subscription
    try {
      if (this.isRelayMode()) {
        await this.sendRelaySubscribe(start.subscription, resumeFrom)
      } else {
        await this.sendWebSocket<Record<string, unknown>>(
          buildKernelSubscriptionTransportRequest(start.subscription, resumeFrom),
          "event",
        )
      }
      this.noteLinkResumed()
      this.markKernelEventReceived()
    } catch (error) {
      if (kernelRejectedSubscriptionPair(error)) {
        if (this.activeKernelSubscription === start.subscription) {
          this.activeKernelSubscription = null
        }
        this.clearReconnectState()
      } else {
        this.scheduleReconnect()
      }
      throw error
    }
  }

  async subscribeToRoomList(options: { readonly heartbeatIntervalMs?: number } = {}): Promise<void> {
    if (!this.supportsKernelEvents()) {
      return
    }
    const previous = this.activeKernelSubscription
    if (this.isRelayMode() && previous?.scope === "room_list") {
      if (previous.heartbeatIntervalMs === options.heartbeatIntervalMs) {
        await this.sendRelaySubscribe(previous, null)
        return
      }
      await this.retireRelaySubscription(previous)
    }
    const start = createRoomListSubscriptionStart({
      previous: this.activeKernelSubscription,
      lastReceivedEventId: this.lastReceivedEventId,
      relaySubscriptionId: this.isRelayMode() ? randomUUID() : null,
      heartbeatIntervalMs: options.heartbeatIntervalMs,
    })
    if (start.resetLastReceivedEventId) {
      this.lastReceivedEventId = null
    }
    this.activeKernelSubscription = start.subscription
    try {
      if (this.isRelayMode()) {
        await this.sendRelaySubscribe(
          start.subscription,
          start.resumeFromEventId,
        )
      } else {
        await this.sendWebSocket<Record<string, unknown>>(
          buildKernelSubscriptionTransportRequest(start.subscription, start.resumeFromEventId),
          "event",
        )
      }
      this.noteLinkResumed()
      this.markKernelEventReceived()
    } catch (error) {
      if (kernelRejectedSubscriptionPair(error)) {
        if (this.activeKernelSubscription === start.subscription) {
          this.activeKernelSubscription = null
        }
        this.clearReconnectState()
      } else {
        this.scheduleReconnect()
      }
      throw error
    }
  }

  async unsubscribeFromKernelEvents(): Promise<void> {
    if (!this.supportsKernelEvents()) {
      return
    }
    const subscription = this.activeKernelSubscription
    this.activeKernelSubscription = null
    this.clearReconnectState()
    this.clearKernelEventWatchdog()
    const socket = this.getWebSocket("event")
    if (!socket || socket.readyState !== WebSocket.OPEN) {
      return
    }
    if (this.isRelayMode()) {
      if (!subscription?.relaySubscriptionId || !subscription.relayPublicKey) {
        return
      }
      if (!subscription.relayDecryptEvent) return
      await this.sendRelayUnsubscribe(
        subscription.relaySubscriptionId,
        subscription.relayPublicKey,
        subscription.relayDecryptEvent,
      )
    } else {
      await this.sendWebSocket<Record<string, unknown>>({
        __kernel_transport: {
          type: "unsubscribe",
        },
      }, "event")
    }
  }

  async restartKernelEventStream(): Promise<void> {
    if (!this.supportsKernelEvents() || !this.activeKernelSubscription) {
      return
    }
    this.clearReconnectState()
    this.clearKernelEventWatchdog()
    // MP-08 / MP-10 OWNER-25: retiring the carrier must settle its pending
    // subscribe too; its close callback is deliberately stale after restart.
    this.destroyWebSocket("event", "kernel event stream restarted")
    this.scheduleReconnect(25)
  }

  onRelaySubscriptionDiagnostic(handler: (diagnostic: RelaySubscriptionDiagnostic) => void) {
    return this.relaySubscriptionDiagnostics.subscribe(handler)
  }

  onKernelEvent(handler: KernelEventHandler) {
    this.eventHandlers.add(handler)
    return () => {
      this.eventHandlers.delete(handler)
    }
  }

  retainForRelayRenewal(): () => void {
    this.renewalRetainers++
    let released = false
    return () => {
      if (released) return
      released = true
      this.renewalRetainers--
      if (!this.renewalRetainers && this.renewalCloseRequested) void this.close()
    }
  }

  startRelayAuthRenewal(expiresAtMs: number, issue: RelayGrantProvider, release?: () => void): void {
    if (!this.isRelayMode()) throw new Error("relay renewal requires relay transport")
    this.relayAuthRenewal?.stop()
    this.relayRenewal?.stop()
    this.relayRenewal = null
    this.relayAuthRenewal = new RelayAuthRenewal(expiresAtMs, issue,
      grant => this.applyRenewedRelayAuthorization(grant.token),
      () => this.retireRelayAuthorization(), release)
  }

  invalidateRelayAuthorization(error: unknown): void {
    this.relayAuthRenewal?.invalidate(error)
    this.retireRelayAuthorization()
  }

  async close(): Promise<void> {
    this.catalogReads.clear()
    this.terminalLocalDirect?.close()
    if (this.renewalRetainers) {
      this.renewalCloseRequested = true
      await this.unsubscribeFromKernelEvents()
      this.eventHandlers.clear()
      this.destroyWebSocket("event")
      return
    }
    this.relayAuthRenewal?.stop()
    this.clearRuntimeTransportState("kernel client closed")
    let timedOut = false
    let timeout: ReturnType<typeof setTimeout> | undefined
    await Promise.race([
      Promise.all([
        this.relayIssuer?.close(),
        this.closeWebSocket("control"),
        this.closeWebSocket("event"),
      ]).then(() => undefined),
      new Promise<void>((resolve) => {
        timeout = setTimeout(() => {
          timedOut = true
          resolve()
        }, IPC_CLIENT_CLOSE_TIMEOUT_MS)
      }),
    ])
    if (timeout) {
      clearTimeout(timeout)
    }
    if (timedOut) {
      this.destroy()
    }
  }

  destroy(): void {
    this.terminalLocalDirect?.close()
    this.relayAuthRenewal?.stop()
    this.relayIssuer?.destroy()
    this.clearRuntimeTransportState("kernel client destroyed")
    this.destroyWebSocket("control")
    this.destroyWebSocket("event")
  }

  private clearRuntimeTransportState(pendingMessage: string): void {
    this.relayRenewal?.stop()
    this.relayRenewal = null
    this.requestLifetime.retire(pendingMessage)
    this.activeKernelSubscription = null
    this.clearReconnectState()
    this.clearKernelEventWatchdog()
    this.clearKernelHeartbeat("control")
    this.clearKernelHeartbeat("event")
    this.controlRelayDaemonPublicKey = null
    this.eventRelayDaemonPublicKey = null
    for (const draining of this.drainingControlSockets) {
      this.retireSocketGracefully(draining)
    }
    this.drainingControlSockets.clear()
    this.rejectPending(pendingMessage)
  }

  private async sendWebSocket<TResponse>(request: unknown, lane: KernelSocketLane = "control", admittedSocket?: WebSocket, route: KernelRequestRoute = this.requestRoute): Promise<TResponse> {
    const lifetime = this.requestLifetime.capture()
    let requestId = randomUUID()
    const waitsForAuthorization = waitsForKernelAuthorization(request)
    let retryUntilMs = lane === "control" && !waitsForAuthorization
      ? Date.now() + this.controlRequestRetryDeadlineMs
      : Date.now()
    let duplicateAnswerSettled = false
    const replayAfterWrite = !runsAgainOnReplay(request)
    let retryDelayMs = KERNEL_RECONNECT_BASE_DELAY_MS
    let rotatedRetries = 0
    let lastAttemptSocket: WebSocket | null = null
    const relayBinding: { socket: WebSocket | null; request: ReturnType<typeof normalizeRelayRequest> | null } = { socket: null, request: null }

    for (;;) {
      lifetime.throwIfAborted()
      let socket: WebSocket
      try {
        socket = admittedSocket ?? await this.ensureWebSocket(lane)
        if (admittedSocket && (this.getWebSocket(lane) !== admittedSocket || admittedSocket.readyState !== WebSocket.OPEN)) {
          throw new LocalIpcError("admit kernel control", "Kernel connection changed after capability admission; reconcile before retrying")
        }
      } catch (error) {
        if (this.relayAuthorizationFailure) throw this.relayAuthorizationFailure
        lifetime.throwIfAborted()
        if (admittedSocket || !this.shouldReplayWebSocketRequest(error, lane, retryUntilMs)) {
          throw error
        }
        this.destroyWebSocket(lane, "kernel websocket reset", "request_replay")
        retryDelayMs = await this.waitBeforeWebSocketRequestReplay(retryDelayMs, retryUntilMs, lifetime)
        continue
      }

      lifetime.throwIfAborted()
      // A browser observation that retries on a different socket (including after
      // promotion during responsive-timeout backoff) must carry a fresh receipt ID.
      if (lastAttemptSocket !== null && lastAttemptSocket !== socket && isBrowserObservation(request)) {
        requestId = randomUUID()
      }
      lastAttemptSocket = socket
      const pending = this.pendingRequests.register<TResponse>(
        requestId,
        lane,
        waitsForAuthorization ? 0 : replayAfterWrite ? this.requestAttemptTimeoutMs(lane, retryUntilMs, request) : IPC_TIMEOUT_MS,
        IPC_TIMEOUT_MS,
        socket,
      )

      try {
        const daemonPublicKey = this.isRelayMode()
          ? this.relayDaemonPublicKeyForSocket(lane, socket)
          : null
        // MP-08/MP-11: a delayed reply from this carrier can settle the replay.
        // Keep its ephemeral response key bound to the request until the socket changes.
        if (this.isRelayMode() && relayBinding.socket !== socket) {
          relayBinding.request = normalizeRelayRequest(
            requestId, request, this.relayTarget, daemonPublicKey, this.relayIdentity,
          )
          relayBinding.socket = socket
        }
        const relayRequest = this.isRelayMode() ? relayBinding.request : null
        if (relayRequest) {
          pending.setRelayDecryptResponse((payload) => {
            if (this.getWebSocket(lane) !== socket && !(lane === "control" && this.drainingControlSockets.has(socket))) {
              throw new Error("relay response belongs to a stale connection")
            }
            return relayRequest.decryptResponse(payload)
          })
        }
        const payload = relayRequest
          ? relayRequest.frame
          : normalizeWebSocketRequest(requestId, request, route)
        socket.send(JSON.stringify(payload))
        this.countRequest(request)
      } catch (error) {
        pending.reject(new LocalIpcError("write kernel request", error instanceof Error ? error.message : String(error), "write_failed", true))
      }

      try {
        return await pending.promise
      } catch (error) {
        if (lane === "control" && this.drainingControlSockets.has(socket) && !this.pendingRequests.hasPendingForSocket(socket)) {
          this.finishDrainingControlSocket(socket)
        }
        if (this.relayAuthorizationFailure) throw this.relayAuthorizationFailure
        lifetime.throwIfAborted()
        if (!replayAfterWrite && error instanceof LocalIpcError
          && (error.code === "connection_closed" || error.code === "request_timeout" || error.code === "write_failed")) {
          // MP-11 A07: a send error can follow a partial write. Protected input
          // and other unreceipted effects must never retry that uncertain write.
          const lost = error.code === "request_timeout" ? "no answer in time"
            : error.code === "write_failed" ? "the write outcome was not confirmed"
              : "the connection closed before the answer"
          throw new LocalIpcError("handle kernel response", `${lost}; the kernel may have run the request`, "outcome_unknown")
        }
        const resultWindowClosed = error instanceof LocalIpcError && error.code === "duplicate_command_unavailable"
        if (resultWindowClosed && lane === "control" && !duplicateAnswerSettled) {
          duplicateAnswerSettled = true
          retryUntilMs = Math.max(retryUntilMs, Date.now() + this.duplicateAnswerRetryMs)
        }
        const rotatedToLiveReplacement = !admittedSocket
          && lane === "control"
          && replayAfterWrite
          && !waitsForAuthorization
          && !isSkillsV2Request(request)
          && error instanceof LocalIpcError
          && error.retryable
          && (error.code === "connection_closed" || error.code === "write_failed" || error.code === "request_timeout" || error.code === "target_not_connected")
          && this.canRecheckCapabilityOnReplacement(socket, rotatedRetries)
        if (!rotatedToLiveReplacement && (admittedSocket || !this.shouldReplayWebSocketRequest(error, lane, retryUntilMs))) {
          throw error
        }
        // A fresh caller binding needs a fresh observation receipt; a responsive
        // carrier keeps the same request and cannot retire a newer lane.
        const current = this.getWebSocket(lane)
        const responsiveTimeout = current === socket && socket.readyState === WebSocket.OPEN
          && (resultWindowClosed || (error instanceof LocalIpcError && error.code === "request_timeout"
            && this.socketResponsiveness.isResponsive(socket, this.kernelPingIntervalMs * this.kernelMaxMissedPongs)))
        if (!responsiveTimeout && isBrowserObservation(request)) requestId = randomUUID()
        if (rotatedToLiveReplacement) {
          rotatedRetries++
          continue
        }
        if (current === socket && !responsiveTimeout) {
          this.destroyWebSocket(lane, "kernel websocket reset", "request_replay", {
            code: error instanceof LocalIpcError ? error.code : null,
          })
        } else if (responsiveTimeout) {
          this.reportTransportDiagnostic(lane, "request_replay", { code: resultWindowClosed ? "duplicate_command_unavailable" : "request_timeout", operation: "retry responsive socket" })
        }
        retryDelayMs = await this.waitBeforeWebSocketRequestReplay(retryDelayMs, retryUntilMs, lifetime)
      }
    }
  }

  private shouldReplayWebSocketRequest(error: unknown, lane: KernelSocketLane, retryUntilMs: number): boolean {
    return lane === "control"
      && Date.now() < retryUntilMs
      && error instanceof LocalIpcError
      && error.retryable
      // target_not_connected: the kernel or relay refused before starting it.
      && (error.code === "connection_closed" || error.code === "write_failed" || error.code === "request_timeout" || error.code === "target_not_connected" || error.code === "duplicate_command_unavailable")
  }

  private requestAttemptTimeoutMs(lane: KernelSocketLane, retryUntilMs: number, request: unknown): number {
    // Skills requests fetch repositories and cannot be replayed on their admitted socket, so a quiet
    // moment is not a stall: the kernel answers or fails them, and a lost link is caught by the heartbeat.
    if (lane !== "control" || isSkillsV2Request(request)) {
      return IPC_TIMEOUT_MS
    }
    const remainingRetryMs = retryUntilMs - Date.now()
    if (remainingRetryMs <= this.controlResponseStallMs) {
      return IPC_TIMEOUT_MS
    }
    return this.controlResponseStallMs
  }

  private async waitBeforeWebSocketRequestReplay(delayMs: number, retryUntilMs: number, lifetime: AbortSignal): Promise<number> {
    lifetime.throwIfAborted()
    const remainingMs = retryUntilMs - Date.now()
    if (remainingMs <= 0) {
      return delayMs
    }
    const waitMs = Math.min(this.reconnectDelayWithJitter(delayMs), remainingMs)
    if (waitMs > 0) {
      await waitForKernelRequestReplay(waitMs, lifetime)
    }
    return this.nextReconnectDelayMs(delayMs)
  }

  private sendRelaySubscribe(subscription: KernelSubscriptionState, resumeFromEventId: number | null): Promise<void> {
    const pending = this.pendingRelaySubscribes.get(subscription)
    if (pending) return pending
    const attempt = this.sendRelaySubscribeOnce(subscription, resumeFromEventId).finally(() => {
      if (this.pendingRelaySubscribes.get(subscription) === attempt) this.pendingRelaySubscribes.delete(subscription)
    })
    this.pendingRelaySubscribes.set(subscription, attempt)
    return attempt
  }

  private async retireRelaySubscription(subscription: KernelSubscriptionState): Promise<void> {
    // Finish an in-flight bind before retiring it, so the kernel cannot install it afterwards.
    await this.pendingRelaySubscribes.get(subscription)
    if (subscription.relaySubscriptionId && subscription.relayPublicKey && subscription.relayDecryptEvent) {
      await this.sendRelayUnsubscribe(subscription.relaySubscriptionId, subscription.relayPublicKey, subscription.relayDecryptEvent)
    }
  }

  private async sendRelaySubscribeOnce(
    subscription: KernelSubscriptionState,
    resumeFromEventId: number | null,
  ): Promise<void> {
    const lane: KernelSocketLane = "event"
    for (let rotations = 0; ; rotations++) {
      const socket = await this.ensureWebSocket(lane)
      const daemonPublicKey = this.relayDaemonPublicKeyForSocket(lane, socket)
      if (subscription.relayDecryptEvent && this.relaySubscriptionSockets.get(subscription) === socket) return
      const requestId = randomUUID()
      if (this.activeKernelSubscription !== subscription) {
        throw new LocalIpcError("write relay subscribe", "relay subscription state is missing")
      }
      const subscriptionId = randomUUID()
      subscription.relaySubscriptionId = subscriptionId
      const { sessionId, attachmentId } = subscription
      const subscriptionScope = kernelSubscriptionScopeValue(subscription)
      const keypair = this.relayIdentity ? null : createRelayKeypair()
      const identity = this.relayIdentity
      const clientPublicKey = this.relayIdentity?.publicKeyBase64
        ?? keypair!.publicKeyBase64
      const decryptEvent = (payload: EncryptedRelayPayload) => {
        if (this.getWebSocket(lane) !== socket) {
          throw new Error("relay event belongs to a stale connection")
        }
        return identity
          ? identity.decrypt(payload, daemonPublicKey)
          : decryptRelayPayloadFromExpectedSender(keypair!.privateKey, payload, daemonPublicKey)
      }
      subscription.relayPublicKey = clientPublicKey
      subscription.relayDecryptEvent = decryptEvent
      this.relaySubscriptionSockets.set(subscription, socket)

      const pending = this.pendingRequests.register<void>(requestId, lane, IPC_TIMEOUT_MS, IPC_TIMEOUT_MS, socket)
      pending.setRelayDecryptResponse(decryptEvent)

      try {
        const frame = buildRelaySubscribeFrame({
          requestId,
          subscriptionId,
          target: this.relayTarget,
          sessionId,
          attachmentId,
          clientPublicKey,
          resumeFromEventId,
          subscriptionScope,
          heartbeatIntervalMs: subscription.heartbeatIntervalMs,
        })
        socket.send(JSON.stringify(frame))
        this.countRequest("RelaySubscribe")
        this.relaySubscriptionDiagnostics.emit("binding_sent", subscriptionId)
      } catch (error) {
        pending.reject(new LocalIpcError("write relay subscribe", error instanceof Error ? error.message : String(error), "write_failed", true))
      }

      try {
        await pending.promise
        return
      } catch (error) {
        if (subscription.relayDecryptEvent === decryptEvent) {
          subscription.relayDecryptEvent = null
          subscription.relayPublicKey = null
        }
        if (
          error instanceof LocalIpcError
          && error.code === "event_carrier_rotated"
          && this.activeKernelSubscription === subscription
          && rotations < 4
        ) {
          continue
        }
        // The kernel may have installed a stream before its ACK was rejected.
        // Retire that connection so peer cleanup removes the old binding/task.
        if (this.getWebSocket(lane) === socket) await this.closeWebSocket(lane)
        throw error
      }
    }
  }

  private async sendRelayUnsubscribe(
    subscriptionId: string,
    clientPublicKey: string,
    decryptResponse: (payload: EncryptedRelayPayload) => string,
  ): Promise<void> {
    const lane: KernelSocketLane = "event"
    const socket = await this.ensureWebSocket(lane)
    const requestId = randomUUID()

    const pending = this.pendingRequests.register<void>(requestId, lane, IPC_TIMEOUT_MS, IPC_TIMEOUT_MS, socket)
    pending.setRelayDecryptResponse(decryptResponse)

    try {
      const frame = buildRelayUnsubscribeFrame(requestId, subscriptionId, clientPublicKey)
      socket.send(JSON.stringify(frame))
    } catch (error) {
      pending.reject(new LocalIpcError("write relay unsubscribe", error instanceof Error ? error.message : String(error), "write_failed", true))
    }

    await pending.promise
  }

  private openKernelWebSocket(): WebSocket {
    if (this.socketPath.startsWith("ws+unix://")) {
      const socket = this.socketPath.slice("ws+unix://".length)
      if (!socket.startsWith("/") || socket.includes(":") || socket.includes("?")) {
        throw new Error("ws+unix endpoint must name an absolute Unix socket path")
      }
      return this.accessJobToken
        ? new WebSocket(`ws+unix:${socket}:/kernel`, { headers: { "x-chariox-access-job": this.accessJobToken } })
        : new WebSocket(`ws+unix:${socket}:/kernel`)
    }
    if (this.isRelayMode()) {
      return new WebSocket(relayTransportUrl(this.socketPath), ["chariox-relay-binary-v98"])
    }
    if (this.localAuthToken && this.localAuthEndpoint) {
      return new WebSocket(this.localAuthEndpoint, {
        headers: { authorization: `Bearer ${this.localAuthToken}` },
        handshakeTimeout: this.localHandshakeTimeoutMs,
      })
    }
    // A laptop kernel writes a new token at each start, so read it for every
    // connection: a reconnect after a kernel restart presents the new one.
    // A missing or stale token receives a non-retryable authentication error.
    const laptopKernelToken = readLocalKernelAuthToken(this.socketPath, this.localAuthEnvironment)
    const handshakeTimeout = this.localHandshakeTimeoutMs
    return laptopKernelToken
      ? new WebSocket(this.socketPath, { headers: { authorization: `Bearer ${laptopKernelToken}` }, handshakeTimeout })
      : new WebSocket(this.socketPath, { handshakeTimeout })
  }

  private async ensureWebSocket(lane: KernelSocketLane = "control"): Promise<WebSocket> {
    this.relayAuthRenewal?.checkAuthorization()
    if (this.relayAuthorizationFailure) throw this.relayAuthorizationFailure
    const existing = this.getWebSocket(lane)
    if (existing?.readyState === WebSocket.OPEN) {
      return existing
    }
    await this.relayAuthRenewal?.ensureFresh()
    const connectPromise = this.getWebSocketConnectPromise(lane)
    if (connectPromise) {
      return connectPromise
    }

    const nextConnectPromise = new Promise<WebSocket>((resolve, reject) => {
      let socket = this.openKernelWebSocket()
      const relayFrames = new RelayFrameReceiver(socket)
      const bufferedRelayFrames: Array<{ data: WebSocket.RawData; isBinary: boolean }> = []
      const bufferStandbyRelayMessage = (data: WebSocket.RawData, isBinary: boolean) => {
        bufferedRelayFrames.push({ data, isBinary })
      }
      let settled = false
      this.setConnectingWebSocket(lane, socket)

      const fail = (operation: string, error: unknown, code: string | null = null, retryable = false) => {
        if (settled) {
          return
        }
        settled = true
        socket.off("message", bufferStandbyRelayMessage)
        bufferedRelayFrames.length = 0
        if (this.getConnectingWebSocket(lane) === socket) {
          this.setConnectingWebSocket(lane, null)
        }
        this.setWebSocketConnectPromise(lane, null)
        reject(new LocalIpcError(operation, formatTransportError(error, this.socketPath), code, retryable))
        if (socket.readyState !== WebSocket.CLOSED) {
          socket.terminate()
        }
      }

      const handleConnectError = (error: unknown) => {
        const authenticationFailed = /Unexpected server response: (?:401|403)/i.test(String(error))
        fail(
          "connect kernel websocket",
          error,
          authenticationFailed ? "authentication_failed" : "connection_closed",
          !authenticationFailed,
        )
      }
      const handleUnexpectedResponse = kernelUpgradeRejectionHandler(socket, (message, authenticationFailed) => {
        fail("connect kernel websocket", message, authenticationFailed ? "authentication_failed" : "connection_closed", !authenticationFailed)
      })
      const handleConnectClose = (code: number, reason: Buffer) => {
        const closeMessage = reason.length > 0
          ? reason.toString("utf8")
          : `kernel websocket closed before opening${code ? ` (${code})` : ""}`
        fail("connect kernel websocket", closeMessage, "connection_closed", true)
      }
      const clearConnectListeners = () => {
        socket.off("error", handleConnectError)
        socket.off("close", handleConnectClose)
        socket.off("unexpected-response", handleUnexpectedResponse)
        socket.off("message", bufferStandbyRelayMessage)
      }

      socket.once("open", () => {
        const finalizeOpen = () => {
          if (settled || this.getConnectingWebSocket(lane) !== socket) {
            return
          }
          settled = true
          clearConnectListeners()
          if (this.getConnectingWebSocket(lane) === socket) {
            this.setConnectingWebSocket(lane, null)
          }
          this.setWebSocket(lane, socket)
          this.setWebSocketConnectPromise(lane, null)
          this.setSuppressNextCloseEvent(lane, false)
          this.startKernelHeartbeat(socket, lane)
          const handleRuntimeMessage = (data: WebSocket.RawData, isBinary: boolean) => {
            const isActive = this.getWebSocket(lane) === socket
            const isDraining = lane === "control" && this.drainingControlSockets.has(socket)
            if (!isActive && !isDraining) {
              return
            }
            try {
              if (!this.isRelayMode()) {
                const bytes = Buffer.isBuffer(data) ? data : Buffer.concat(Array.isArray(data) ? data : [Buffer.from(data)])
                this.handleWebSocketMessage(bytes, lane, socket)
                if (isDraining && !this.pendingRequests.hasPendingForSocket(socket)) {
                  this.finishDrainingControlSocket(socket)
                }
                return
              }
              if (isBinary) {
                const raw = Buffer.isBuffer(data) ? data : Buffer.concat(Array.isArray(data) ? data : [Buffer.from(data)])
                const bytes = relayFrames.receiveBinary(Uint8Array.from(raw).buffer, frame => {
                  this.pendingRequests.noteTransportProgress(lane, socket)
                  socket.send(frame)
                })
                if (bytes === null) return
                const wire = new Uint8Array(bytes)
                const frame = wire[3] === 50 ? decodeBinaryRelayResponse(wire) : decodeBinaryRelayEvent(wire)
                // Keep the native correlation/decryption path shared with JSON envelopes.
                const key = frame.kind === "client_response" ? "encrypted_response" : "encrypted_event"
                const payload = frame.kind === "client_response" ? frame.encrypted_response : frame.encrypted_event
                this.handleWebSocketMessage(Buffer.from(JSON.stringify({ ...frame,
                  [key]: { ...payload, ciphertext: Buffer.from(payload.ciphertext).toString("base64") },
                })), lane, socket)
                if (isDraining && !this.pendingRequests.hasPendingForSocket(socket)) {
                  this.finishDrainingControlSocket(socket)
                }
                return
              }
              const text = relayFrames.receive(String(data), frame => {
                // A receipt is emitted only after bounded, contiguous chunk validation.
                // This keeps a progressing response alive without extending authority.
                this.pendingRequests.noteTransportProgress(lane, socket)
                socket.send(frame)
              })
              if (text !== null) {
                this.handleWebSocketMessage(Buffer.from(text), lane, socket)
                if (isDraining && !this.pendingRequests.hasPendingForSocket(socket)) {
                  this.finishDrainingControlSocket(socket)
                }
              }
            } catch {
              if (isDraining) {
                this.pendingRequests.rejectForSocket(socket, "invalid relay transport frame")
                this.finishDrainingControlSocket(socket)
              } else {
                this.rejectPending("invalid relay transport frame", lane, socket)
                socket.terminate()
              }
            }
          }
          socket.on("message", handleRuntimeMessage)
          socket.on("pong", () => {
            if (this.getWebSocket(lane) !== socket) return
            this.socketResponsiveness.recordPong(socket)
            this.setMissedKernelPongs(lane, 0)
          })
          socket.once("close", (code: number, reason: Buffer) => {
            const closeMessage = reason.length > 0
              ? reason.toString("utf8")
              : `kernel websocket closed${code ? ` (${code})` : ""}`
            if (lane === "control" && this.drainingControlSockets.delete(socket)) {
              this.pendingRequests.rejectForSocket(socket, closeMessage)
              return
            }
            if (this.getWebSocket(lane) !== socket) {
              return
            }
            this.reportTransportDiagnostic(lane, "socket_close", { closeCode: code })
            const suppressed = this.getSuppressNextCloseEvent(lane)
            this.setSuppressNextCloseEvent(lane, false)
            if (this.handleRelayTokenRefusal(closeMessage)) return
            this.rejectPending(closeMessage, lane, socket)
            this.setWebSocket(lane, null)
            this.setRelayDaemonPublicKey(lane, null)
            this.clearKernelHeartbeat(lane)
            if (!suppressed) {
              this.emitSyntheticEvent({
                event: "transport_closed",
                message: closeMessage,
              })
              if (lane === "event") {
                this.scheduleReconnect()
              }
            }
          })
          socket.on("error", (error: unknown) => {
            const message = formatTransportError(error, this.socketPath)
            if (lane === "control" && this.drainingControlSockets.delete(socket)) {
              this.pendingRequests.rejectForSocket(socket, message)
              return
            }
            if (this.getWebSocket(lane) !== socket) {
              return
            }
            this.reportTransportDiagnostic(lane, "socket_error")
            const suppressed = this.getSuppressNextCloseEvent(lane)
            this.setSuppressNextCloseEvent(lane, false)
            this.rejectPending(message, lane, socket)
            this.setWebSocket(lane, null)
            this.setRelayDaemonPublicKey(lane, null)
            this.clearKernelHeartbeat(lane)
            if (!suppressed) {
              this.emitSyntheticEvent({
                event: "transport_closed",
                message,
              })
              if (lane === "event") {
                this.scheduleReconnect()
              }
            }
          })
          const buffered = bufferedRelayFrames.splice(0, bufferedRelayFrames.length)
          for (const item of buffered) {
            if (this.getWebSocket(lane) !== socket || socket.readyState !== WebSocket.OPEN) break
            handleRuntimeMessage(item.data, item.isBinary)
          }
          resolve(socket)
          this.startRelayAuthorizationRenewal()
        }

        if (!this.isRelayMode()) {
          finalizeOpen()
          return
        }

        const handleRelayHandshakeMessage = (data: WebSocket.RawData) => {
          if (this.getConnectingWebSocket(lane) !== socket) {
            return
          }
          let frame: RelayConnectedFrame | RelayCloseFrame
          try {
            // The relay frames every reply, including this acknowledgement, as chunks-v2.
            const text = relayFrames.receive(String(data), receipt => socket.send(receipt))
            if (text === null) return
            frame = JSON.parse(text) as RelayConnectedFrame | RelayCloseFrame
          } catch (error) {
            fail("connect relay transport", error)
            return
          }
          if (!frame || typeof frame !== "object" || Array.isArray(frame)) {
            fail("connect relay transport", "unexpected relay handshake frame")
            return
          }
          if (frame.kind === "client_connected") {
            if (!relayTargetMatches(frame.target, this.relayTarget)) {
              fail("connect relay transport", "relay connected to a different daemon target")
              return
            }
            if (
              typeof frame.daemon_public_key !== "string"
              || frame.daemon_public_key.trim() === ""
              || frame.daemon_public_key.trim() !== frame.daemon_public_key
            ) {
              fail("connect relay transport", "relay did not provide daemon public key")
              return
            }
            this.setRelayDaemonPublicKey(lane, frame.daemon_public_key)
            this.terminalLocalDirect?.setIceServers((frame as { ice_servers?: unknown }).ice_servers)
            // Buffer incoming relay frames across the async local-direct probe so
            // finalizeOpen() replays them in FIFO order without dropping receipts.
            socket.on("message", bufferStandbyRelayMessage)
            socket.off("message", handleRelayHandshakeMessage)
            const relaySocket = socket
            void (async () => {
              const direct = await this.terminalLocalDirect?.open(frame.daemon_public_key, lane) ?? null
              if (settled || this.getConnectingWebSocket(lane) !== relaySocket) {
                relaySocket.off("message", bufferStandbyRelayMessage)
                bufferedRelayFrames.length = 0
                direct?.terminate()
                return
              }
              if (direct && direct.readyState === WebSocket.OPEN) {
                clearConnectListeners()
                bufferedRelayFrames.length = 0
                socket = direct
                this.setConnectingWebSocket(lane, direct)
                relaySocket.terminate()
              } else {
                this.terminalLocalDirect?.stageRemoteInBackground(lane, frame.daemon_public_key)
              }
              finalizeOpen()
            })().catch(error => fail("connect terminal carrier", error))
            return
          }
          if (frame.kind === "close") {
            const error = relayCloseError(frame.reason)
            // A refused token must not come back on the next reconnect.
            if (!this.handleRelayTokenRefusal(frame.reason) && /relay token has been revoked/i.test(frame.reason)) {
              this.invalidateRelayAuthorization(error)
            }
            fail("connect relay transport", error.message, error.code, error.retryable)
            return
          }
          fail("connect relay transport", "unexpected relay handshake frame")
        }

        socket.on("message", handleRelayHandshakeMessage)
        try {
          socket.send(JSON.stringify(buildRelayConnectFrame(this.relayAuthToken, this.relayTarget)))
        } catch (error) {
          socket.off("message", handleRelayHandshakeMessage)
          fail("write relay connect frame", error, "write_failed", true)
        }
      })

      socket.on("unexpected-response", handleUnexpectedResponse)
      socket.on("error", handleConnectError)
      socket.on("close", handleConnectClose)
    })

    this.setWebSocketConnectPromise(lane, nextConnectPromise)
    return nextConnectPromise
  }

  private startRelayAuthorizationRenewal(): void {
    if (this.relayAuthRenewal || this.relayRenewal || this.relayAuthorizationFailure || !this.relayIdentity) return
    const claims = relayAuthorization(this.relayAuthToken)
    if (!claims?.account_id || !claims.user_id) return // Local/operator transports have no Cloud lifetime.
    if (claims.public_key_thumbprint !== this.relayIdentity.publicKeyThumbprint) return
    const renewal: RelayAuthorizationRenewal = new RelayAuthorizationRenewal(claims.exp * 1000,
      (): Promise<number> => this.renewRelayAuthorization(renewal).catch(error => {
        this.reportTransportDiagnostic("control", "renewal_failed", error instanceof LocalIpcError
          ? { operation: error.operation, code: error.code, retryable: error.retryable } : {})
        throw error
      }), message => this.refuseRelayAuthorization(message), message => {
        this.relayRenewalNotice(message)
      })
    this.relayRenewal = renewal
    // Probe immediately, before the user relies on silent renewal. Capability
    // negotiation also handles kernels on branches with unrelated version bumps.
    void this.requireRelayRenewalSupport().catch(error => {
      if (this.relayRenewal === renewal && error instanceof LocalIpcError && error.code === "relay_renewal_issuer_unavailable") this.relayRenewalNotice(error.message)
      if (this.relayRenewal === renewal && error instanceof LocalIpcError && !error.retryable) this.refuseRelayAuthorization(error.code === "kernel_upgrade_required" ? error.message : undefined)
    })
  }

  private async requireRelayRenewalSupport(): Promise<void> {
    if (this.relayRenewalNegotiated && !this.relayIssuer) return
    const response = await this.sendToRelayIssuer<{RelayStatus: {status: {capabilities?: string[]; daemon_id?: string}}}>({RelayStatus: null})
    if (this.relayIssuer && response.RelayStatus?.status?.daemon_id !== this.relayIssuerDaemonId) throw new LocalIpcError("negotiate relay renewal", "The original relay issuing kernel identity changed", "authorization_denied", false)
    if (!response.RelayStatus?.status?.capabilities?.includes(relayAuthorizationRenewalCapability)) {
      throw new LocalIpcError("negotiate relay renewal", `Hosted terminal renewal requires kernel protocol ${relayAuthorizationRenewalMinimumProtocolVersion} or newer; update the kernel before attaching this terminal.`, "kernel_upgrade_required", false)
    }
    this.relayRenewalNegotiated = true
  }

  private async renewRelayAuthorization(renewal: RelayAuthorizationRenewal): Promise<number> {
    await this.requireRelayRenewalSupport()
    const previous = relayAuthorization(this.relayAuthToken)!
    const target = this.relayTarget?.daemon_id ?? this.relayTarget?.daemon_alias
    if (!target || !this.relayIdentity) throw new LocalIpcError("renew relay authorization", "Relay authorization is invalid", "authorization_denied")
    // The kernel keeps its Cloud authority private and performs the existing
    // control-plane issuance call. Runtime traffic remains encrypted via relay.
    const reply = await this.sendToRelayIssuer<{CloudRelayClientTokenIssued: {token: {relay_url: string; relay_token: string}}}>(
      issueCloudRelayClientTokenRequest(target, previous.sub, previous.session_id, this.relayIdentity.publicKeyThumbprint))
    const grant = reply.CloudRelayClientTokenIssued?.token
    if (!grant || grant.relay_url !== this.socketPath) throw new LocalIpcError("renew relay authorization", "Relay authorization renewal targets an invalid relay", "authorization_denied")
    const next = requireRenewedRelayAuthorization(previous, grant.relay_token, target)
    if (this.relayAuthorizationFailure || this.relayRenewal !== renewal) throw new LocalIpcError("renew relay authorization", "Renewal was cancelled", "client_closed")
    this.relayIssuerNoticeSent = false
    await this.applyRenewedRelayAuthorization(grant.relay_token)
    return next.exp * 1000
  }

  private async applyRenewedRelayAuthorization(token: string): Promise<void> {
    this.relayAuthToken = token
    // A lane opening concurrently must finish its handshake, then receive the
    // same grant as the retained lane. Future reconnects use the new token.
    await Promise.all((["control", "event"] as const).map(async lane => {
      for (let attempts = 0; attempts < 4; attempts++) {
        const connecting = this.getWebSocketConnectPromise(lane)
        if (connecting) await connecting
        const socket = this.getWebSocket(lane)
        // A direct carrier is authorized by its relay-renewed lease, not this grant.
        if (socket?.readyState !== WebSocket.OPEN || this.terminalLocalDirect?.isLocal(socket)) {
          return
        }
        try {
          await reauthenticateRelaySocket(
            socket,
            token,
            this.relayTarget!,
            this.relayDaemonPublicKeyForSocket(lane, socket),
            this.requestLifetime.capture(),
          )
          return
        } catch (error) {
          const isSupersededClose = error instanceof LocalIpcError && (
            error.code === "connection_closed"
            || (error.operation === "relay transport" && /relay token (?:is |has been )?expired/i.test(error.message))
          )
          if (
            attempts < 3
            && this.getWebSocket(lane) !== socket
            && !this.relayAuthorizationFailure
            && isSupersededClose
          ) {
            // The lane promoted to direct or rotated while awaiting the old
            // relay's ACK; re-evaluate the live carrier (explicit revocations
            // still propagate below).
            continue
          }
          throw error
        }
      }
    }))
  }

  private relayRenewalNotice(message: string): void {
    if (this.relayIssuerNoticeSent) return
    this.relayIssuerNoticeSent = true
    this.emitSyntheticEvent({event: "runtime_notices", notices: [{message}]})
  }

  private async sendToRelayIssuer<T>(request: unknown): Promise<T> {
    try { return await (this.relayIssuer ?? this).send<T>(request) }
    catch (error) {
      if (this.relayIssuer && error instanceof LocalIpcError && (error.retryable || error.code === "outcome_unknown" || error.code === "authentication_failed")) {
        const expires = new Date(relayAuthorization(this.relayAuthToken)!.exp * 1000).toISOString()
        throw new LocalIpcError("renew relay authorization", `The original issuing kernel is unavailable. The current connection remains valid until ${expires}; renewal will retry without changing its authority.`, "relay_renewal_issuer_unavailable", true)
      }
      throw error
    }
  }

  /**
   * The relay refused the token as expired or revoked. A client that can renew
   * does so before it connects again; one that cannot ends the connection
   * instead of presenting the same token on every reconnect.
   */
  private handleRelayTokenRefusal(reason: string): boolean {
    const refusal = /relay token (?:is |has been )?(expired|revoked)/i.exec(reason)?.[1]?.toLowerCase()
    if (!refusal) return false
    if (!this.relayRenewal && refusal !== "expired") return false
    if (this.relayAuthRenewal) {
      this.relayAuthRenewal.refused()
      return false
    }
    this.refuseRelayAuthorization()
    return true
  }

  private refuseRelayAuthorization(upgradeMessage?: string): void {
    if (this.relayAuthorizationFailure) return
    this.reportTransportDiagnostic("control", "authorization_ended")
    const message = upgradeMessage ?? "Relay authorization renewal was refused or access was revoked. Connection ended; sign in or pair again."
    this.relayAuthorizationFailure = new LocalIpcError("renew relay authorization", message, "authorization_denied", false)
    this.retireRelayAuthorization(message)
  }

  private retireRelayAuthorization(message = "Relay authorization renewal was refused or access was revoked. Connection ended; sign in or pair again."): void {
    if (this.relayAuthorizationClosureEmitted) return
    this.relayAuthorizationClosureEmitted = true
    this.destroy()
    this.emitSyntheticEvent({event: "transport_closed", message})
  }

  private handleWebSocketMessage(data: WebSocket.RawData, lane: KernelSocketLane, sourceSocket?: WebSocket) {
    // MP-08/MP-10: protocol 466 display events arrive as binary messages.
    if (Buffer.isBuffer(data) && data[0] === 0x43) {
      let display: KernelEvent | null = null
      try {
        const value = decodeDisplayEvent(new Uint8Array(data.buffer, data.byteOffset, data.byteLength))
        display = value ? kernelEventFromValue(value) : null
      } catch (error) {
        this.rejectPending(error instanceof Error ? error.message : String(error), lane, sourceSocket)
        return
      }
      if (display) {
        this.markKernelEventReceived()
        for (const handler of this.eventHandlers) handler(display)
        return
      }
    }
    let frame:
      | KernelTransportResponseFrame<unknown>
      | KernelTransportEventFrame<KernelEvent>
      | RelayResponseFrame<unknown>
      | RelayEventFrame
      | RelayCloseFrame
      | RelayConnectedFrame
    try {
      frame = JSON.parse(String(data)) as
        | KernelTransportResponseFrame<unknown>
        | KernelTransportEventFrame<KernelEvent>
        | RelayResponseFrame<unknown>
        | RelayEventFrame
        | RelayCloseFrame
        | RelayConnectedFrame
    } catch (error) {
      this.rejectPending(error instanceof Error ? error.message : String(error), lane, sourceSocket)
      return
    }

    if ("type" in frame && frame.type === "event") {
      let event: KernelEvent
      try {
        event = kernelEventFromValue(frame.event)
      } catch (error) {
        this.rejectPending(error instanceof Error ? error.message : String(error), lane)
        return
      }
      if (event.event !== "kernel_browser_frame") this.lastReceivedEventId = frame.event_id
      this.markKernelEventReceived()
      for (const handler of this.eventHandlers) {
        handler(event, frame)
      }
      return
    }

    if ("kind" in frame && frame.kind === "client_connected") {
      this.terminalLocalDirect?.setIceServers((frame as { ice_servers?: unknown }).ice_servers)
      return // The renewal waiter validates this acknowledgement.
    }

    if ("kind" in frame && frame.kind === "close") {
      if (frame.kernel_reload === true) {
        this.kernelReloadUntilMs = Date.now() + KERNEL_RELOAD_RECONNECT_WINDOW_MS
        this.reconnectDelayMs = KERNEL_RECONNECT_BASE_DELAY_MS
        if (this.reconnectTimeout) {
          clearTimeout(this.reconnectTimeout)
          this.reconnectTimeout = null
          this.scheduleReconnect()
        }
      }
      const authorizationRefused = /^relay token (?:has been )?revoked$/i.test(frame.reason)
        || frame.reason === "client renewal reduced permissions"
        || frame.reason === "client renewal changed identity or key"
        || frame.reason === "relay authorization renewal changed identity or reduced permissions"
      if (this.relayRenewal && authorizationRefused) {
        this.refuseRelayAuthorization()
        return
      }
      // A superseded draining relay socket can close or expire under its old
      // grant after the active session promoted to direct or renewed. Scope
      // non-revocation closes strictly to the draining socket so the healthy
      // replacement stays live.
      if (
        lane === "control"
        && sourceSocket !== undefined
        && this.drainingControlSockets.has(sourceSocket)
        && !authorizationRefused
        && !/relay token (?:is |has been )?revoked/i.test(frame.reason)
      ) {
        this.pendingRequests.rejectForSocket(sourceSocket, frame.reason)
        this.finishDrainingControlSocket(sourceSocket)
        return
      }
      if (this.handleRelayTokenRefusal(frame.reason)) return
      this.rejectPending(frame.reason, lane, sourceSocket)
      if (authorizationRefused) {
        this.invalidateRelayAuthorization(Object.assign(new Error("Relay authorization revoked"), { code: "authorization_denied" }))
      }
      return
    }

    if ("kind" in frame && frame.kind === "client_event") {
      const subscription = this.activeKernelSubscription
      if (!subscription?.relayDecryptEvent || subscription.relaySubscriptionId !== frame.subscription_id) {
        return
      }
      let eventDecoded = false
      try {
        const event = kernelEventFromValue(JSON.parse(subscription.relayDecryptEvent(frame.encrypted_event)))
        this.lastReceivedEventId = frame.event_id
        this.markKernelEventReceived()
        eventDecoded = true
        this.relaySubscriptionDiagnostics.emit("event_decrypted", frame.subscription_id)
        this.emitSyntheticEvent(event)
      } catch (error) {
        if (!eventDecoded) this.relaySubscriptionDiagnostics.emit("event_decrypt_failed", frame.subscription_id)
        this.rejectPending(error instanceof Error ? error.message : String(error), lane)
      }
      return
    }

    const requestId = "type" in frame ? frame.request_id : frame.request_id
    const pending = this.pendingRequests.take(requestId, sourceSocket)
    if (!pending) {
      if (lane === "event" && "type" in frame && frame.error) {
        this.subscriptionEndedObserver?.(new LocalIpcError("handle kernel response", frame.error.message, frame.error.code, frame.error.retryable))
      }
      return
    }

    if (frame.error) {
      pending.reject(new LocalIpcError("handle kernel response", frame.error.message, frame.error.code, frame.error.retryable))
      return
    }
    if ("kind" in frame) {
      if (!pending.relayDecryptResponse) {
        pending.reject(new LocalIpcError("handle kernel response", "missing relay request key"))
        return
      }
      if (frame.encrypted_response == null) {
        pending.reject(new LocalIpcError("handle kernel response", "response envelope was empty"))
        return
      }
      try {
        const decrypted = pending.relayDecryptResponse(frame.encrypted_response)
        pending.resolve(JSON.parse(decrypted) as unknown)
      } catch (error) {
        pending.reject(new LocalIpcError("handle kernel response", error instanceof Error ? error.message : String(error)))
      }
      return
    }
    if (frame.response == null) {
      pending.reject(new LocalIpcError("handle kernel response", "response envelope was empty"))
      return
    }

    pending.resolve(frame.response)
  }

  private rejectPending(message: string, lane?: KernelSocketLane, socket?: WebSocket) {
    this.pendingRequests.rejectMatching(message, lane, socket)
  }

  private emitSyntheticEvent(event: KernelEvent) {
    for (const handler of this.eventHandlers) {
      handler(event)
    }
  }

  /** The link came back; the delay only starts over once it has stayed up (a relay that drops us right after admitting us must not reset the backoff). */
  private noteLinkResumed() {
    this.kernelReloadUntilMs = 0
    if (this.reconnectTimeout) {
      clearTimeout(this.reconnectTimeout)
      this.reconnectTimeout = null
    }
    this.linkResumedAt = Date.now()
  }

  private clearReconnectState() {
    this.kernelReloadUntilMs = 0
    this.linkResumedAt = null
    if (this.reconnectTimeout) {
      clearTimeout(this.reconnectTimeout)
      this.reconnectTimeout = null
    }
    this.reconnectDelayMs = KERNEL_RECONNECT_BASE_DELAY_MS
  }

  private markKernelEventReceived() {
    this.lastKernelEventAtMs = Date.now()
    this.armKernelEventWatchdog()
  }

  private armKernelEventWatchdog() {
    this.clearKernelEventWatchdog()
    if (!this.kernelEventStaleMs || !this.activeKernelSubscription || this.eventHandlers.size === 0) {
      return
    }
    this.kernelEventWatchdog = setTimeout(() => {
      const elapsedMs = Date.now() - this.lastKernelEventAtMs
      if (!this.activeKernelSubscription || this.eventHandlers.size === 0) {
        return
      }
      if (elapsedMs < this.kernelEventStaleMs) {
        this.armKernelEventWatchdog()
        return
      }
      this.emitSyntheticEvent({
        event: "transport_closed",
        message: `kernel event stream stalled for ${elapsedMs}ms; reconnecting`,
      })
      void this.restartKernelEventStream()
    }, this.kernelEventStaleMs)
  }

  private clearKernelEventWatchdog() {
    if (this.kernelEventWatchdog) {
      clearTimeout(this.kernelEventWatchdog)
      this.kernelEventWatchdog = null
    }
  }

  private startKernelHeartbeat(socket: WebSocket, lane: KernelSocketLane) {
    this.clearKernelHeartbeat(lane)
    this.setMissedKernelPongs(lane, 0)
    const heartbeat = setInterval(() => {
      if (socket !== this.getWebSocket(lane) || socket.readyState !== WebSocket.OPEN) {
        clearInterval(heartbeat)
        return
      }
      if (this.getMissedKernelPongs(lane) >= this.kernelMaxMissedPongs) {
        if (lane === "event") {
          this.emitSyntheticEvent({
            event: "transport_closed",
            message: "kernel websocket heartbeat missed; reconnecting",
          })
        }
        this.destroyWebSocket(lane, "kernel websocket heartbeat missed", "heartbeat_missed")
        if (lane === "event") {
          this.scheduleReconnect()
        }
        return
      }
      this.setMissedKernelPongs(lane, this.getMissedKernelPongs(lane) + 1)
      try {
        socket.ping()
      } catch {
        if (lane === "event") {
          this.emitSyntheticEvent({
            event: "transport_closed",
            message: "kernel websocket heartbeat failed; reconnecting",
          })
        }
        this.destroyWebSocket(lane, "kernel websocket heartbeat failed", "heartbeat_failed")
        if (lane === "event") {
          this.scheduleReconnect()
        }
      }
    }, this.kernelPingIntervalMs)
    if (lane === "control") {
      this.controlHeartbeat = heartbeat
    } else {
      this.eventHeartbeat = heartbeat
    }
  }

  private clearKernelHeartbeat(lane: KernelSocketLane) {
    const heartbeat = lane === "control" ? this.controlHeartbeat : this.eventHeartbeat
    if (heartbeat) {
      clearInterval(heartbeat)
      if (lane === "control") {
        this.controlHeartbeat = null
      } else {
        this.eventHeartbeat = null
      }
    }
    this.setMissedKernelPongs(lane, 0)
  }

  private scheduleReconnect(requestedDelayMs?: number) {
    if (!this.activeKernelSubscription || this.eventHandlers.size === 0 || this.reconnectTimeout) {
      return
    }

    if (this.linkResumedAt !== null && Date.now() - this.linkResumedAt >= KERNEL_RECONNECT_STABLE_LINK_MS) {
      this.reconnectDelayMs = KERNEL_RECONNECT_BASE_DELAY_MS
    }
    this.linkResumedAt = null
    const delayMs = requestedDelayMs ?? this.reconnectDelayMs
    this.reconnectTimeout = setTimeout(() => {
      this.reconnectTimeout = null
      void this.resumeKernelSubscription()
    }, this.reconnectDelayWithJitter(delayMs))
    this.reconnectDelayMs = this.nextReconnectDelayMs(delayMs)
  }

  private reconnectDelayWithJitter(delayMs: number): number {
    const reloading = Date.now() < this.kernelReloadUntilMs
    const boundedDelayMs = Math.max(reloading ? Math.min(delayMs, KERNEL_RECONNECT_BASE_DELAY_MS) : delayMs, 0)
    if (boundedDelayMs < KERNEL_RECONNECT_BASE_DELAY_MS || this.reconnectJitterMs === 0) {
      return boundedDelayMs
    }
    const jitterMs = Math.floor(clampRandom(this.reconnectRandom()) * (reloading ? Math.min(this.reconnectJitterMs, KERNEL_RELOAD_RECONNECT_JITTER_MS) : this.reconnectJitterMs))
    return Math.min(boundedDelayMs + jitterMs, KERNEL_RECONNECT_MAX_DELAY_MS + this.reconnectJitterMs)
  }

  private nextReconnectDelayMs(delayMs: number): number {
    if (Date.now() < this.kernelReloadUntilMs) return KERNEL_RECONNECT_BASE_DELAY_MS
    return Math.min(
      Math.max(delayMs * 2, KERNEL_RECONNECT_BASE_DELAY_MS),
      KERNEL_RECONNECT_MAX_DELAY_MS,
    )
  }

  private async resumeKernelSubscription() {
    const subscription = this.activeKernelSubscription
    if (!subscription || this.eventHandlers.size === 0) {
      return
    }

    // Inventory is a baseline/delta stream without replay. Session history
    // keeps its cursor; inventory must start with a fresh baseline.
    const resumeFromEventId = subscription.scope === "room_list" ? null : this.lastReceivedEventId
    try {
      if (this.isRelayMode()) {
        await this.sendRelaySubscribe(
          subscription,
          resumeFromEventId,
        )
      } else {
        await this.sendWebSocket<Record<string, unknown>>(
          buildKernelSubscriptionTransportRequest(subscription, resumeFromEventId),
          "event",
        )
      }
      this.noteLinkResumed()
      this.markKernelEventReceived()
      this.emitSyntheticEvent({
        event: "transport_resumed",
        session_id: subscription.sessionId,
        resumed_from_event_id: resumeFromEventId,
      })
    } catch (error) {
      // The kernel rejected this session/attachment pair: retrying it can
      // never succeed. Hand it to session-unavailable recovery (re-attach).
      const message = error instanceof Error ? error.message : String(error)
      if (subscription.sessionId && kernelRejectedSubscriptionPair(error)) {
        this.activeKernelSubscription = null
        this.clearReconnectState()
        this.emitSyntheticEvent({ event: "session_unavailable", session_id: subscription.sessionId, message })
        return
      }
      this.scheduleReconnect()
    }
  }

  private getWebSocket(lane: KernelSocketLane) {
    return lane === "control" ? this.controlWebsocket : this.eventWebsocket
  }

  /** Connection-local state can reset without becoming an event consumer. */
  protected onControlConnectionChanged(): void {}

  private setWebSocket(lane: KernelSocketLane, socket: WebSocket | null) {
    if (lane === "control") {
      const changed = this.controlWebsocket !== socket
      this.controlWebsocket = socket
      if (changed) {
        this.relayRenewalNegotiated = false
        this.onControlConnectionChanged()
      }
    } else {
      this.eventWebsocket = socket
    }
  }

  private getConnectingWebSocket(lane: KernelSocketLane) {
    return lane === "control" ? this.connectingControlWebsocket : this.connectingEventWebsocket
  }

  private setConnectingWebSocket(lane: KernelSocketLane, socket: WebSocket | null) {
    if (lane === "control") {
      this.connectingControlWebsocket = socket
    } else {
      this.connectingEventWebsocket = socket
    }
  }

  private getWebSocketConnectPromise(lane: KernelSocketLane) {
    return lane === "control" ? this.controlWebsocketConnectPromise : this.eventWebsocketConnectPromise
  }

  private setWebSocketConnectPromise(lane: KernelSocketLane, promise: Promise<WebSocket> | null) {
    if (lane === "control") {
      this.controlWebsocketConnectPromise = promise
    } else {
      this.eventWebsocketConnectPromise = promise
    }
  }

  private getRelayDaemonPublicKey(lane: KernelSocketLane) {
    return lane === "control" ? this.controlRelayDaemonPublicKey : this.eventRelayDaemonPublicKey
  }

  private relayDaemonPublicKeyForSocket(lane: KernelSocketLane, socket: WebSocket): string {
    if (this.getWebSocket(lane) !== socket) {
      throw new LocalIpcError(
        "encrypt relay request",
        "relay connection changed before the request was sent",
        "connection_closed",
        true,
      )
    }
    const publicKey = this.getRelayDaemonPublicKey(lane)
    if (!publicKey) {
      throw new LocalIpcError(
        "encrypt relay request",
        "relay daemon public key is missing for the active connection",
      )
    }
    return publicKey
  }

  private setRelayDaemonPublicKey(lane: KernelSocketLane, publicKey: string | null) {
    if (lane === "control") {
      this.controlRelayDaemonPublicKey = publicKey
    } else {
      this.eventRelayDaemonPublicKey = publicKey
    }
  }

  private getSuppressNextCloseEvent(lane: KernelSocketLane) {
    return lane === "control" ? this.suppressNextControlCloseEvent : this.suppressNextEventCloseEvent
  }

  private setSuppressNextCloseEvent(lane: KernelSocketLane, value: boolean) {
    if (lane === "control") {
      this.suppressNextControlCloseEvent = value
    } else {
      this.suppressNextEventCloseEvent = value
    }
  }

  private getMissedKernelPongs(lane: KernelSocketLane) {
    return lane === "control" ? this.missedControlPongs : this.missedEventPongs
  }

  private setMissedKernelPongs(lane: KernelSocketLane, value: number) {
    if (lane === "control") {
      this.missedControlPongs = value
    } else {
      this.missedEventPongs = value
    }
  }

  private async closeWebSocket(lane: KernelSocketLane): Promise<void> {
    const socket = this.getWebSocket(lane) ?? this.getConnectingWebSocket(lane)
    this.setWebSocket(lane, null)
    this.setConnectingWebSocket(lane, null)
    this.setWebSocketConnectPromise(lane, null)
    this.setRelayDaemonPublicKey(lane, null)
    if (!socket || socket.readyState === WebSocket.CLOSED) {
      return
    }

    await new Promise<void>((resolve) => {
      let settled = false
      let timeout: ReturnType<typeof setTimeout> | undefined
      const finish = () => {
        if (settled) {
          return
        }
        settled = true
        if (timeout) {
          clearTimeout(timeout)
        }
        resolve()
      }
      timeout = setTimeout(() => {
        socket.terminate()
        finish()
      }, IPC_WEBSOCKET_CLOSE_TIMEOUT_MS)
      this.setSuppressNextCloseEvent(lane, true)
      socket.once("close", finish)
      if (socket.readyState === WebSocket.CONNECTING) {
        socket.terminate()
      } else {
        socket.close()
      }
    })
  }

  private reportTransportDiagnostic(lane: KernelSocketLane, cause: KernelTransportDiagnostic["cause"],
    details: Partial<KernelTransportDiagnostic> = {}): void {
    try {
      this.transportObserver?.({ lane, cause, local: this.terminalLocalDirect?.isLocal(this.getWebSocket(lane)) === true,
        missedPongs: this.getMissedKernelPongs(lane), ...details })
    } catch { /* Observers cannot change transport behavior. */ }
  }

  private destroyWebSocket(lane: KernelSocketLane, message = "kernel websocket reset",
    cause: KernelTransportDiagnostic["cause"] = "reset", details: Partial<KernelTransportDiagnostic> = {}): void {
    const socket = this.getWebSocket(lane) ?? this.getConnectingWebSocket(lane)
    if (this.getWebSocket(lane)) this.reportTransportDiagnostic(lane, cause, details)
    // Retiring the active socket makes its asynchronous close/error callbacks stale.
    // Scope pending rejection strictly to `socket` so healthy draining sockets
    // from a prior carrier rotation keep draining independently.
    if (socket) {
      this.rejectPending(message, lane, socket)
    } else if (lane !== "control" || this.drainingControlSockets.size === 0) {
      this.rejectPending(message, lane)
    }
    this.setWebSocket(lane, null)
    this.setConnectingWebSocket(lane, null)
    this.setWebSocketConnectPromise(lane, null)
    this.setRelayDaemonPublicKey(lane, null)
    this.clearKernelHeartbeat(lane)
    if (socket && socket.readyState !== WebSocket.CLOSED) {
      this.setSuppressNextCloseEvent(lane, true)
      socket.terminate()
    }
    // The dropped socket's close handler no longer sees it as the lane's, so
    // its other requests end here without touching unrelated draining sockets.
    if (socket) {
      this.rejectPending("kernel websocket dropped", lane, socket)
    } else if (lane !== "control" || this.drainingControlSockets.size === 0) {
      this.rejectPending("kernel websocket dropped", lane)
    }
  }
}

function isSkillsV2Request(request: unknown): boolean {
  return request !== null && typeof request === "object" && "SkillsV2" in request
}

function runsAgainOnReplay(request: unknown): boolean {
  if (request === null || typeof request !== "object") return false
  if ((request as {GetSliceDisplayEndpoint?:{shared_display?:unknown}}).GetSliceDisplayEndpoint?.shared_display) return true
  if (Object.keys(request).some(kind => KERNEL_REQUESTS_RUN_AGAIN_ON_REPLAY.has(kind))) return true
  // MD-3: reconnect creates another browser actor. Never repeat an uncertain
  // mutation on that connection; observations can be fetched again safely.
  const browser = (request as { KernelBrowser?: { command?: { op?: string } } }).KernelBrowser
  return browser !== undefined && !isBrowserObservation(request)
}

function isBrowserObservation(request: unknown): boolean {
  if (request === null || typeof request !== "object") return false
  const browser = (request as { KernelBrowser?: { command?: { op?: string } } }).KernelBrowser
  return browser !== undefined
    && ["state", "snapshot", "screenshot", "frames"].includes(browser.command?.op ?? "")
}

function kernelEventFromValue(value: unknown): KernelEvent {
  const eventName = value && typeof value === "object" && !Array.isArray(value)
    ? (value as Record<string, unknown>).event
    : null
  if (typeof eventName !== "string" || !eventName.trim()) {
    throw new Error("kernel event envelope must contain a non-empty event name")
  }
  return value as KernelEvent
}

function relayTargetMatches(actual: unknown, expected: RelayTarget | null): boolean {
  if (!expected || !actual || typeof actual !== "object" || Array.isArray(actual)) {
    return false
  }
  const target = actual as Record<string, unknown>
  return (target.daemon_id ?? null) === (expected.daemon_id ?? null)
    && (target.daemon_alias ?? null) === (expected.daemon_alias ?? null)
}

function clampRandom(value: number): number {
  if (!Number.isFinite(value)) {
    return 0
  }
  return Math.min(Math.max(value, 0), 0.999999)
}

const rejectedSubscriptionPairCodes = new Set([
  "attachment_not_found",
  "attachment_not_in_session",
  "session_not_found",
])

function kernelRejectedSubscriptionPair(error: unknown): boolean {
  if (error && typeof error === "object" && "code" in error) {
    const code = (error as { readonly code?: unknown }).code
    if (typeof code === "string" && rejectedSubscriptionPairCodes.has(code)) {
      return true
    }
  }
  const message = error instanceof Error ? error.message : String(error)
  return /does not belong to session|attachment `[^`]+` was not found|session `[^`]+` was not found|\bcode=(?:attachment_not_found|attachment_not_in_session|session_not_found)\b/i.test(message)
}
