// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
import { KernelNeedsUpdate } from "./kernel-protocol-minimum.js"
import type { KernelResourceRefusal, KernelResourceWatch } from "./kernel-resource-types.js"
import { relayRequestProgressGraceMs } from "./browser-relay-frame-transport.js"
import { KernelCatalogReads, isKernelCatalogRead, captureKernelCatalogRead } from './kernel-catalog-reads.js'
import { requireProjectUxProtocol } from "./project-ux-protocol.js"
import { createRelayKeypair, encryptRelayPayloadWithKeypair, type RelayKeypair } from "./relay-crypto.js"
import { requireKernelOwnershipProtocol } from "./kernel-ownership-protocol.js"
import { requireGoalProtocol } from "./goal-protocol.js"
import { waitsForKernelAuthorization } from "./kernel-authorization-request-policy.js"
import { kernelAccessMinimumProtocolVersion, kernelAccessRequestMinimum, requireKernelAccessProtocol } from "./kernel-access-protocol.js"
import { BrowserKernelDisplayEvents } from "./browser-kernel-display-events.js"
import { BrowserKernelDisplayTransport } from "./browser-kernel-display-transport.js"
import type { RoomTerminalTarget } from "@chariox/kernel-client/room-terminal"
import type { RoomTerminalFollow, RoomTerminalStreamHandlers } from "./room-terminal-stream.js"
import { BrowserKernelRoomTerminalStreams, roomTerminalStreamProtocolVersion } from "./browser-kernel-room-terminal-streams.js"
import {
  BrowserKernelBootstrapState,
  BrowserKernelRenewalDeniedError,
  kernelOwnerKey,
  type BrowserKernelBootstrap,
} from "./browser-kernel-bootstrap-state.js"
import {
  subscriptionSocketLane,
  type KernelEventContext,
  type KernelSubscriptionState,
} from "./browser-kernel-subscriptions.js"
import {
  BrowserKernelRequestCorrelation,
  type KernelSocketLane,
  type PendingKernelRequest,
  type RelayRequestError,
  relayRequestErrorMessage,
} from "./browser-kernel-request-correlation.js"
import {
  type RelayTarget,
  type SocketCloseDiagnostic,
} from "./browser-kernel-transport.js"
import {
  BrowserKernelEventDispatcher,
  type KernelEvent,
  type KernelEventOwner,
} from "./browser-kernel-events.js"
import { BrowserKernelRelayResponseHandler } from "./browser-kernel-relay-response-handler.js"
import { isRecoverableControlRequest, isRecoverableRelayTargetError } from "./recoverable-control-request.js"
import { isKernelTargetAwayMessage } from "./kernel-target-away.js"
import { BrowserKernelRelayEventHandler } from "./browser-kernel-relay-event-handler.js"
import { BrowserKernelControlReplaySupervisor } from "./browser-kernel-control-replay-supervisor.js"
import { BrowserKernelControlLiveness, controlLivenessProbeTimeoutMs } from "./browser-kernel-control-liveness.js"
import { KernelTargetPresence } from "./browser-kernel-target-presence.js"
import { KernelTargetPacing, type KernelTargetPace } from "./browser-kernel-target-pacing.js"
import { BrowserKernelReconnectController } from "./browser-kernel-reconnect-controller.js"
import {
  BrowserKernelRequestSender,
  relayCommandEnvelopeMinimumProtocolVersion,
  type BrowserKernelRequestIdentity,
  type BrowserKernelRequestOptions,
} from "./browser-kernel-request-sender.js"
import { BrowserKernelSocketLifecycle, isSupersededBrowserSocketAttempt } from "./browser-kernel-socket-lifecycle.js"
import type { OpenBrowserKernelWebSocketInput } from "./browser-kernel-socket-connector.js"
import {
  directSpeedConfirmDelayMs,
  directSpeedRecheckIntervalMs,
  healthProbeChannelForWebSocket,
  measureEncryptedHealthRpc,
  pathSpeedProbeSamples,
  PathSpeedPolicy,
  relaySpeedSampleFreshnessMs,
} from "./browser-kernel-path-speed.js"
import { BrowserKernelSubscriptionController } from "./browser-kernel-subscription-controller.js"
import { BrowserKernelFrameRouter } from "./browser-kernel-frame-router.js"
import { BrowserKernelHeartbeatWatchdog } from "./browser-kernel-heartbeat-watchdog.js"
import {
  BrowserAuthenticationGenerationFence,
  type BrowserAuthenticationGeneration,
  staleBrowserAuthenticationGenerationMessage,
} from "./browser-authentication-generation.js"
import { BrowserKernelRequestError, transportLogLevel } from "./browser-kernel-errors.js"
import { isCarrierPortableRequest, isParkedBrowserRead, isRecoverableControlRequest as isRecoverableCarrierRequest } from "./browser-kernel-control-recovery.js"
import { BrowserKernelLocalRetry } from "./browser-kernel-local-retry.js"
import { dataChannelMinimumProtocolVersion, type BrowserKernelLocalDirect, type LocalDirectStatus, type OpenLocalSocketInput } from "./browser-kernel-local-direct.js"
import { BrowserKernelRelayRenewal } from "./browser-kernel-relay-renewal.js"
import { BrowserKernelInitialRequest } from "./browser-kernel-initial-request.js"
import { TransportWarningLimiter } from "./kernel-transport-warnings.js"

// The kernel emits one heartbeat every ~5s per connection and lane, whatever number of subscriptions the lane
// carries; treat three missed heartbeats as a silently-dead connection worth force-reconnecting.
// Inventory survives a short peer outage; session watches retain faster recovery.
/** Per-request and per-event trace lines are off unless a developer sets this flag in the browser (`localStorage.setItem("chariox.debug.kernel-transport", "1")`); a busy Room otherwise fills the console with tens of thousands of lines. */
export const kernelTransportTraceStorageKey = "chariox.debug.kernel-transport"
function kernelTransportTraceEnabled(): boolean {
  try { return globalThis.localStorage?.getItem(kernelTransportTraceStorageKey) === "1" } catch { return false }
}

const heartbeatWatchdogTimeoutMs = (lane: KernelSocketLane): number => lane === "inventory_event" ? 30_000 : 15_000
// Returning from a background tab after missing a 5s kernel heartbeat checks the event lane within 1s instead of waiting 15s.
const eventLaneWakeStaleMs = 6_000
const eventLaneWakeCheckMs = 1_000
/**
 * How long a kernel that just connected may take to say which protocol it speaks. This is the proof that it answers, within the link's own ten second budget: a
 * kernel that is busy, or reached through a loaded relay, answers in a second or two, and giving up at 1.25 s closed a link that was about to be ready and opened the next one.
 */
export const protocolDiscoveryTimeoutMs = 4_000
const authenticationRecoveryBootstrapRefreshAttempts = 2
const authenticationRecoveryRetryDelayMs = 1_000
const authenticationRecoveryMaxScheduledRetries = 3
let nextBrowserKernelClientId = 1

export type { KernelEventContext } from "./browser-kernel-subscriptions.js"
export type { BrowserKernelBootstrap } from "./browser-kernel-bootstrap-state.js"
export type { KernelSocketLane } from "./browser-kernel-request-correlation.js"
export type { RelayTarget } from "./browser-kernel-transport.js"
export type { KernelEvent } from "./browser-kernel-events.js"

export class BrowserKernelClient {
  private readonly initialRequest?: BrowserKernelInitialRequest
  private readonly clientId = nextBrowserKernelClientId++
  private readonly catalogReads = new KernelCatalogReads()
  private readonly bootstrapState: BrowserKernelBootstrapState
  private readonly pendingRequests = new BrowserKernelRequestCorrelation({
    receiving: lane => lane === "control" && this.socketLifecycle.isReceivingResponse("control", relayRequestProgressGraceMs),
  })
  private readonly socketLifecycle: BrowserKernelSocketLifecycle
  private readonly frameRouter: BrowserKernelFrameRouter
  private readonly relayResponseHandler: BrowserKernelRelayResponseHandler
  private readonly relayEventHandler: BrowserKernelRelayEventHandler
  private readonly eventDispatcher = new BrowserKernelEventDispatcher()
  private lastKernelEventAtMs: number | undefined
  private lastEventLaneInboundAtMs = 0
  private eventLinkLostAtMs: number | undefined
  private readonly displayEvents = new BrowserKernelDisplayEvents(event => this.emitKernelEvent(event))
  private readonly displayTransport: BrowserKernelDisplayTransport
  private lastInventoryLaneInboundAtMs: number | null = null
  private readonly roomTerminalStreams: BrowserKernelRoomTerminalStreams
  private readonly closeListeners = new Set<() => void>()
  private readonly controlLossListeners = new Set<() => void>()
  private readonly kernelReloadUnsubscribes = new Set<() => void>()
  private readonly controlFrameListeners = new Set<(data: unknown) => void>()
  private readonly subscriptionController: BrowserKernelSubscriptionController
  private readonly requestSender: BrowserKernelRequestSender
  // A resource watch belongs to the channel of its subscription (the inventory lane): a direct carrier admits
  // each lane as its own channel and the kernel answers a watch only where the subscription lives.
  private readonly resourceWatchSender: BrowserKernelRequestSender
  private readonly controlReplaySupervisor: BrowserKernelControlReplaySupervisor
  private readonly controlLiveness: BrowserKernelControlLiveness
  private readonly reconnectController: BrowserKernelReconnectController
  private readonly heartbeatWatchdog: BrowserKernelHeartbeatWatchdog
  private readonly authenticationGeneration: BrowserAuthenticationGenerationFence
  private readonly relayRenewal: BrowserKernelRelayRenewal | null
  private passkeyFeedCapabilityKey: string | null = null
  private commandEnvelopeSupported: boolean
  private commandEnvelopeCapabilityKey: string
  private authenticationRecoveryPromise: Promise<void> | null = null
  private authenticationRecoveryPromiseGeneration: BrowserAuthenticationGeneration | null = null
  private authenticationRecoveryRetryTimer: number | null = null
  private authenticationRecoveryRetryAttempts = 0
  private authenticationRecoveryBlocked = false
  private retiringRelayAuthorization = false
  private relayBootstrapRequired = false
  private readonly authenticationRecoveryEventLanes = new Set<EventLane>()
  private readonly localDirect: BrowserKernelLocalDirect | null
  private readonly localOnlyConnector: { readonly open: (input: OpenLocalSocketInput) => Promise<WebSocket> } | null
  private readonly disposeLocalConsent: () => void
  private disposed = false
  /** A kernel that stays down repeats the same warnings; only the first of each kind is logged in full. */
  private readonly transportWarnings = new TransportWarningLimiter(repeats => console.warn(`[chariox:kernel-transport] repeated client=${this.clientId}`, { relayUrl: this.redactedRelayUrl(), repeats }))
  private carrierSwitch: Promise<void> = Promise.resolve()
  private localReturn: Promise<void> | null = null
  private readonly disposeLocalRetry: () => void
  private readonly localRetry: BrowserKernelLocalRetry
  private readonly targetPace: KernelTargetPace
  private readonly pathSpeed = new PathSpeedPolicy()
  private directSpeedTimer: ReturnType<typeof setInterval> | null = null
  private directSpeedConfirmTimer: ReturnType<typeof setTimeout> | null = null
  private directSpeedCheckInFlight: Promise<void> | null = null
  private readonly onMachineName: ((name: string) => void) | undefined
  private discoveredMachineName: string | null = null
  private readonly resolveRelayKeypair: () => Promise<RelayKeypair>

  constructor(
    bootstrap: BrowserKernelBootstrap,
    options: {
      readonly relayKeypair?: () => Promise<RelayKeypair>
      readonly onMachineName?: (name: string) => void
      readonly refreshBootstrap?: () => Promise<BrowserKernelBootstrap>
      readonly authenticationGeneration?: BrowserAuthenticationGenerationFence
      readonly localDirect?: BrowserKernelLocalDirect
      readonly openSocket?: (input: OpenBrowserKernelWebSocketInput) => Promise<WebSocket>
      /** Row 1398: strictly loopback-only connector for a phone's own kernel (never uses relay, online or offline). */
      readonly localOnlyConnector?: { readonly open: (input: OpenLocalSocketInput) => Promise<WebSocket> }
      readonly initialPeer?: { read(): Promise<string | null>; remember(key: string): void }
      /** What the page asks the Cloud about a kernel that is not answering, shared by all its clients; a client alone paces itself. */
      readonly pacing?: KernelTargetPacing
    } = {},
  ) {
    this.onMachineName = options.onMachineName
    this.resolveRelayKeypair = options.relayKeypair ?? createRelayKeypair
    this.localOnlyConnector = options.localOnlyConnector ?? null
    this.localDirect = this.localOnlyConnector ? null : (options.localDirect ?? null)
    this.disposeLocalConsent = this.localDirect?.onConsentChange((kernelRef, enabled) => {
      this.handleLocalConsentChanged(kernelRef, enabled)
    }) ?? (() => {})
    this.authenticationGeneration = options.authenticationGeneration ?? new BrowserAuthenticationGenerationFence()
    const initialGeneration=this.authenticationGeneration.current()
    if(options.initialPeer && (bootstrap.target.localDaemonProtocolVersion ?? 0)>=534) {
      this.initialRequest=new BrowserKernelInitialRequest(options.initialPeer.read(),()=>{
        if(this.disposed) throw new Error("kernel client closed")
        this.assertCurrentAuthenticationGeneration(initialGeneration)
      })
    }
    const pace = (options.pacing ?? new KernelTargetPacing()).of(kernelOwnerKey(bootstrap) ?? JSON.stringify([bootstrap.target.daemonId, bootstrap.target.kernelRef]))
    this.targetPace = pace
    this.bootstrapState = new BrowserKernelBootstrapState(bootstrap, {
      refreshBootstrap: options.refreshBootstrap,
      logTransport: (level, event, fields) => {
        this.logTransport(level, event, fields)
      },
      authenticationGeneration: this.authenticationGeneration,
      failureRefreshes: pace.failureRefreshes,
    })
    this.commandEnvelopeSupported = (
      (this.bootstrapState.localDaemonProtocolVersion ?? 0)
        >= relayCommandEnvelopeMinimumProtocolVersion
    )
    this.commandEnvelopeCapabilityKey = this.currentCommandEnvelopeCapabilityKey()
    this.relayRenewal = !this.localOnlyConnector && options.refreshBootstrap ? new BrowserKernelRelayRenewal({
      expiresAtMs: () => this.socketLifecycle.admittedExpiryMs(),
      renew: async () => {
        const generation = this.authenticationGeneration.current()
        await this.bootstrapState.refreshForRelayRenewal()
        this.assertCurrentAuthenticationGeneration(generation)
        await this.socketLifecycle.renewAuthorization(this.bootstrapState.relayToken, this.bootstrapState.relayTokenExpiresAtMs)
        this.assertCurrentAuthenticationGeneration(generation)
      },
      onRenewed: () => this.logTransport("info", "relay_authorization_renewed", { target: this.safeRelayTarget() }),
      onRenewalFailed: (error, attempt) => this.logTransport("warn", "relay_authorization_renewal_failed", {
        attempt, message: error instanceof Error ? error.message : String(error), target: this.safeRelayTarget(),
      }),
      onExpired: (reason, error) => {
        const denied = reason === "denied"
        // Binding changes still require authentication recovery; a refused
        // relay grant can reconnect only after obtaining fresh authority.
        this.authenticationRecoveryBlocked = error instanceof BrowserKernelRenewalDeniedError
        this.relayBootstrapRequired = true
        this.retiringRelayAuthorization = true
        this.logTransport("warn", denied ? "relay_authorization_renewal_denied" : "relay_authorization_expired", { target: this.safeRelayTarget() })
        this.rejectPending("relay authorization expired or renewal denied")
        this.reconnectController.clear()
        this.controlReplaySupervisor.clear()
        this.heartbeatWatchdog.stop()
        for (const lane of ["event", "inventory_event"] as const) {
          this.reconnectController.handleEventSocketClosed({ lane, message: "relay authorization expired or renewal denied",
            recoverable: !denied, pendingRequestCount: 0, diagnostic: {} }, { schedule: false })
        }
        void Promise.all((["control", "event", "inventory_event"] as const).map(lane => this.socketLifecycle.close(lane))).then(() => {
          this.retiringRelayAuthorization = false
          if (!this.authenticationRecoveryBlocked) {
            // Explicit retirement fences socket close callbacks. Wake the owning
            // link too, so it reconnects and settles its central status.
            queueMicrotask(() => { for (const listener of this.controlLossListeners) listener() })
            this.reconnectController.schedule()
          }
        })
      },
    }) : null
    this.socketLifecycle = new BrowserKernelSocketLifecycle({
      refreshBootstrap: (authenticationGeneration) => this.refreshBootstrapForSocket(authenticationGeneration),
      refreshBootstrapAfterFailure: this.localOnlyConnector ? undefined : () => this.bootstrapState.refreshAfterFailure(),
      targetPresence: !this.localOnlyConnector && options.refreshBootstrap ? new KernelTargetPresence({ probe: () => this.bootstrapState.refreshNow(), answers: pace.presence, targetRef: () => this.bootstrapState.relayTargetRef() }) : undefined,
      onCarrierChanged: () => {
        this.syncDirectSpeedMonitor()
        this.localDirect?.notifyCarrierChange()
      },
      onTargetReturned: () => this.localDirect?.resetCooldowns(this.localKernelRef() ?? undefined),
      onKernelReload: () => this.targetPace.noteKernelReload(),
      onLocalReady: () => this.localRetry.schedule(false, true),
      onLocalCarrierLost: this.localOnlyConnector ? undefined : (message) => this.leaveLocalCarrier(message),
      relayUrl: () => this.localOnlyConnector ? "" : this.bootstrapState.relayUrl,
      relayUrls: () => this.localOnlyConnector ? [] : this.bootstrapState.relayUrls,
      relayToken: () => this.bootstrapState.relayToken,
      relayTokenExpiresAtMs: () => this.bootstrapState.relayTokenExpiresAtMs,
      requireRelayTarget: () => this.requireRelayTarget(),
      safeRelayTarget: () => this.safeRelayTarget(),
      logTransport: (level, event, fields) => this.logTransport(level, event, fields),
      onActivity: (lane) => this.noteLaneActivity(lane),
      onMessage: (data, lane, receivedAt) => {
        this.noteLaneActivity(lane)
        if (lane === "control" && this.controlFrameListeners.size > 0) {
          for (const listener of this.controlFrameListeners) listener(data)
        }
        void this.frameRouter.handle(data, lane, receivedAt)
      },
      onClosed: (lane, message, diagnostic) => {
        this.handleSocketClosed(lane, message, diagnostic)
      },
      onAdmissionChanged: () => {
        if (this.authenticationRecoveryBlocked || this.retiringRelayAuthorization) this.relayRenewal?.stop()
        else this.relayRenewal?.start()
      },
      onAdmitted: (lane) => {
        this.logTransport("info", "relay_authorization_renewed", { lane, target: this.safeRelayTarget() })
      },
      authenticationGeneration: this.authenticationGeneration,
      ...(this.localOnlyConnector
        ? { openSocket: async () => { throw new Error("local kiosk kernel never uses relay") } }
        : options.openSocket
          ? { openSocket: options.openSocket }
          : {}),
      openLocalSocket: this.localOnlyConnector
        ? async (input) => this.localOnlyConnector!.open(input)
        : this.localDirect
          ? async (input) => this.localConnectionAvailable() ? this.localDirect!.open(input) : null
          : undefined,
      directOnly: () => Boolean(this.localOnlyConnector) || Boolean(this.localKernelRef() && this.localDirect?.directOnly(this.localKernelRef()!)),
      directAllowed: () => Boolean(this.localOnlyConnector) || Boolean(this.localKernelRef() && this.localConnectionAvailable() && this.localDirect?.consented(this.localKernelRef()!)),
      localDaemonProtocolVersion: () => this.bootstrapState.localDaemonProtocolVersion,
      onControlAdmissionSent: socket => this.initialRequest?.admissionSent(socket),
      onControlConnected: (socket,key) => {
        this.initialRequest?.admitted(socket,key)
        options.initialPeer?.remember(key)
      },
    })
    this.relayResponseHandler = new BrowserKernelRelayResponseHandler({
      pendingRequests: this.pendingRequests,
      logTransport: (level, event, fields) => {
        this.logTransport(level, event, fields)
      },
      recoverRelayRequest: (pending, error) => this.recoverRelayRequest(pending, error),
    })
    this.subscriptionController = new BrowserKernelSubscriptionController({
      ...(options.relayKeypair ? {createRelayKeypair:options.relayKeypair} : {}),
      storageKey: `chariox.kernel.transport.${bootstrap.target.daemonId ?? bootstrap.target.kernelRef}`,
      ensureEventSocket: (lane) => this.ensureSocket(lane),
      daemonPublicKey: (lane) => this.socketLifecycle.daemonPublicKey(lane),
      requireRelayTarget: () => this.requireRelayTarget(),
      isEventSocketOpen: (lane) => this.socketLifecycle.isOpen(lane),
      pendingRequests: this.pendingRequests,
      logTransport: (level, event, fields) => this.logTransport(level, event, fields),
      registerEventOwner: (subscription) => this.eventDispatcher.registerOwner(subscription),
      unregisterEventOwner: (subscription) => this.eventDispatcher.unregisterOwner(subscription),
    })
    this.displayTransport = new BrowserKernelDisplayTransport({
      ...(options.relayKeypair ? {createRelayKeypair:options.relayKeypair} : {}),
      ensureSocket:()=>this.socketLifecycle.ensure("control"),
      daemonPublicKey:()=>this.socketLifecycle.daemonPublicKey("control"),
      target:()=>this.requireRelayTarget(),pending:this.pendingRequests,
      handleEvent:(frame,peer,key,isCurrent)=>this.displayEvents.handle(frame,peer,key,this.localDaemonProtocolVersion,isCurrent),
      released:id=>this.displayEvents.retire(id),
    })
    this.roomTerminalStreams = new BrowserKernelRoomTerminalStreams({
      ...(options.relayKeypair ? {createRelayKeypair:options.relayKeypair} : {}),
      ensureSocket:()=>this.socketLifecycle.ensure("control"),
      daemonPublicKey:()=>this.socketLifecycle.daemonPublicKey("control"),
      target:()=>this.requireRelayTarget(),pending:this.pendingRequests,
    })
    const relayEncryption = options.relayKeypair ? {encryptRelayPayload: async (peer: string, text: string) => {
      const keypair = await options.relayKeypair!()
      return {keypair, payload:await encryptRelayPayloadWithKeypair(peer, keypair, text)}
    }} : {}
    this.requestSender = new BrowserKernelRequestSender({
      prepareRequestKeypair:(request,socket,beforeWrite)=>this.displayTransport.keyForRequest(request,socket,beforeWrite),
      requestPrepared: (request,key) => this.displayEvents.prepared(request,key),
      initialBinding: request => this.initialRequest?.claim(request,()=>this.ensureSocket("control")) ?? Promise.resolve(null),
      ...relayEncryption,
      ensureControlSocket: () => this.ensureSocket("control"),
      controlDaemonPublicKey: () => this.socketLifecycle.daemonPublicKey("control"),
      requireRelayTarget: () => this.requireRelayTarget(),
      supportsCommandEnvelope: () => this.supportsCommandEnvelope(),
      localDaemonProtocolVersion: () => this.localDaemonProtocolVersion,
      onRequestWritten: () => this.controlLiveness.noteRequest(),
      pendingRequests: this.pendingRequests,
      logTransport: (level, event, fields) => this.logTransport(level, event, fields),
    })
    this.resourceWatchSender = new BrowserKernelRequestSender({
      lane: "inventory_event",
      ...relayEncryption,
      ensureControlSocket: () => this.ensureSocket("inventory_event"),
      controlDaemonPublicKey: () => this.socketLifecycle.daemonPublicKey("inventory_event"),
      requireRelayTarget: () => this.requireRelayTarget(),
      supportsCommandEnvelope: () => this.supportsCommandEnvelope(),
      localDaemonProtocolVersion: () => this.localDaemonProtocolVersion,
      pendingRequests: this.pendingRequests,
      logTransport: (level, event, fields) => this.logTransport(level, event, fields),
    })
    this.controlReplaySupervisor = new BrowserKernelControlReplaySupervisor({
      pendingControlRequestCount: () => this.pendingCount("control"),
      unreplayedControlRequestCount: ids => this.requestSender.unreplayedControlRequestCount(ids),
      pendingControlRequestIds: () => this.pendingRequests.list("control").map(p => p.commandId ?? p.requestId),
      replayPendingControlRequests: ids => this.requestSender.replayPendingControlRequests(ids),
      safeRelayTarget: () => this.safeRelayTarget(),
      logTransport: (level, event, fields) => this.logTransport(level, event, fields),
    })
    this.controlLiveness = new BrowserKernelControlLiveness({
      // A request that waits for a person (kernel access, sudo) is quiet by design.
      oldestPendingAtMs: () => this.pendingRequests.list("control")
        .filter(pending => pending.timeoutMs > 0 && !isParkedBrowserRead(pending))
        .reduce<number | null>((oldest, pending) => oldest === null ? pending.createdAtMs : Math.min(oldest, pending.createdAtMs), null),
      probe: () => this.requestSender.send({ GetDaemonHealth: null }, { timeoutMs: controlLivenessProbeTimeoutMs }, this.requestSender.createCommandIdentity()),
      lost: reason => { void this.loseControlSocket(reason) },
    })
    this.relayEventHandler = new BrowserKernelRelayEventHandler({
      subscriptionDirectory: this.subscriptionController.directory,
      emitKernelEvent: (event, context, lane, owner) => this.emitKernelEvent(event, context, lane, owner),
      subscriptionEnded: (lane, subscription) => this.handleSubscriptionEnded(lane, subscription),
      rejectPending: (message, lane) => this.rejectPending(message, lane),
      logTransport: (level, event, fields) => this.logTransport(level, event, fields),
    })
    this.frameRouter = new BrowserKernelFrameRouter({
      handleRelayEvent: (frame, lane) => lane === "control"
        ? this.roomTerminalStreams.owns(frame.subscription_id)
          ? this.roomTerminalStreams.handle(frame,this.socketLifecycle.daemonPublicKey("control"))
          : this.displayTransport.handle(frame,this.socketLifecycle.daemonPublicKey("control"))
        : this.relayEventHandler.handle(frame, lane),
      handleRelayResponse: (frame) => this.relayResponseHandler.handle(frame),
      handleRelayConnected: (frame, lane) => this.socketLifecycle.handleRenewalAcknowledgement(frame, lane),
      handleSocketClosed: (lane, message, diagnostic) => {
        this.socketLifecycle.noteRelayClose(message, diagnostic?.kernelReload === true)
        this.handleSocketClosed(lane, message, diagnostic)
      },
      rejectPending: (message, lane) => this.rejectPending(message, lane),
      pendingCount: (lane) => this.pendingCount(lane),
      logTransport: (level, event, fields) => this.logTransport(level, event, fields),
    })
    this.reconnectController = new BrowserKernelReconnectController({
      subscriptionDirectory: this.subscriptionController.directory,
      hasEventHandlers: () => this.eventDispatcher.hasHandlers,
      sendRelaySubscribe: async (subscription, resumeFromEventId) => {
        await this.sendRelaySubscribe(subscription, resumeFromEventId)
        const lane = subscriptionSocketLane(subscription)
        if (lane === "inventory_event") this.lastInventoryLaneInboundAtMs = Date.now()
        this.heartbeatWatchdog.noteActivity(lane)
      },
      emitKernelEvent: (event, context) => this.emitKernelEvent(event, context),
      logTransport: (level, event, fields) => this.logTransport(level, event, fields),
    })
    this.heartbeatWatchdog = new BrowserKernelHeartbeatWatchdog({
      timeoutMs: heartbeatWatchdogTimeoutMs,
      isReceiving: lane => this.socketLifecycle.isReceivingResponse(
        lane, lane === "inventory_event" ? relayRequestProgressGraceMs : undefined,
      ),
      receivingRemainingMs: lane => this.socketLifecycle.receivingResponseRemainingGraceMs(
        lane, lane === "inventory_event" ? relayRequestProgressGraceMs : undefined,
      ),
      isActive: (lane) => this.hasBoundSubscriptionOnLane(lane)
        && this.reconnectController.canRecoverLane(lane),
      onTimeout: (lane, watchKey) => this.handleHeartbeatTimeout(lane, watchKey),
      logTransport: (level, event, fields) => this.logTransport(level, event, fields),
    })
    this.localRetry = new BrowserKernelLocalRetry({
      pendingControlRequestCount: () => this.pendingCount("control"),
      canReplayPendingControlRequests: () => this.requestSender.canReplayCommands()
        && this.pendingRequests.list("control").every(isCarrierPortableRequest),
      log: (event, fields) => this.logTransport("debug", event, fields),
      available: () => {
        const ref = this.localKernelRef()
        return Boolean(ref && this.localConnectionAvailable() && (this.localDaemonProtocolVersion ?? 0) >= dataChannelMinimumProtocolVersion && this.localDirect?.consented(ref)
          && this.localDirect.wantsDirect(ref) && !this.localDirect.blockedReason(ref) && this.localConnectionStatus() !== "local"
          && (["control", "event", "inventory_event"] satisfies KernelSocketLane[]).some((lane) => this.socketLifecycle.carrier(lane) === "relay"))
      },
      cooldownMs: () => this.localDirect?.retryDelayMs(this.localKernelRef() ?? "") ?? 0,
      // Only a client already settled on the relay follows: one still connecting picks its carrier itself.
      kernelDirect: () => this.localDirect?.status(this.localKernelRef() ?? "") === "local",
      retry: () => this.returnToLocalCarrier(),
    })
    globalThis.addEventListener?.("online", this.linkRestored)
    networkConnection()?.addEventListener?.("change", this.networkChanged)
    this.disposeLocalRetry = this.localDirect?.onChange(() => this.localRetry.schedule()) ?? (() => {})
    globalThis.document?.addEventListener?.("visibilitychange", this.pageShown)
  }

  /** A tab shown again takes its direct carrier back in the background; wake throttled reconnects and check event/inventory-lane freshness immediately. */
  private readonly pageShown = (): void => {
    if (globalThis.document?.visibilityState === "visible") {
      this.localRetry.schedule(false, true)
      this.reconnectController.linkRestored()
      this.controlReplaySupervisor.linkRestored()
      if (this.socketLifecycle.isCurrentOpen("control")) this.controlLiveness.probeNow()
      if (this.hasBoundSubscriptionOnLane("event") && this.reconnectController.canRecoverLane("event") && this.socketLifecycle.isCurrentOpen("event") && this.lastEventLaneInboundAtMs > 0) {
        const quietMs = Date.now() - this.lastEventLaneInboundAtMs
        if (quietMs >= heartbeatWatchdogTimeoutMs("event")) this.handleHeartbeatTimeout("event", "event")
        else if (quietMs >= eventLaneWakeStaleMs) this.heartbeatWatchdog.tighten("event", eventLaneWakeCheckMs)
      }
      this.checkInventoryLaneFreshness(false)
    }
  }

  private noteLaneActivity(lane: KernelSocketLane): void {
    if (lane === "control") this.controlLiveness.noteInbound()
    else {
      this.controlLiveness.noteLinkInbound()
    }
  }

  private checkInventoryLaneFreshness(preserveFullInterval: boolean): void {
    if (!this.hasBoundSubscriptionOnLane("inventory_event") || !this.reconnectController.canRecoverLane("inventory_event") || !this.socketLifecycle.isCurrentOpen("inventory_event") || this.lastInventoryLaneInboundAtMs === null) {
      return
    }
    const quietMs = Math.max(0, Date.now() - this.lastInventoryLaneInboundAtMs)
    if (!preserveFullInterval && quietMs >= heartbeatWatchdogTimeoutMs("inventory_event")) {
      const remainingGraceMs = this.socketLifecycle.receivingResponseRemainingGraceMs("inventory_event", relayRequestProgressGraceMs)
      if (remainingGraceMs !== null) {
        // An inventory transfer is still receiving chunks: defer like the normal watchdog,
        // and arm the exact remaining progress grace from the last valid byte so a stall still times out within 15 s.
        this.heartbeatWatchdog.tighten("inventory_event", Math.max(1, Math.ceil(remainingGraceMs)))
      } else {
        this.handleHeartbeatTimeout("inventory_event", "inventory_event")
      }
    } else if (quietMs >= inventoryLaneWakeStaleMs) {
      this.heartbeatWatchdog.tighten("inventory_event", inventoryLaneWakeCheckMs)
    } else {
      // Preserve at least one full 5 s kernel heartbeat + 1 s tolerance from the last inbound event so a healthy lane is never dropped early,
      // while checking a silent lane within the remaining heartbeat grace instead of waiting out the full 30 s watchdog.
      this.heartbeatWatchdog.tighten("inventory_event", Math.max(inventoryLaneWakeCheckMs, inventoryLaneWakeStaleMs - quietMs))
    }
  }

  /** A new network can reach a kernel the old one could not (and the other way round). */
  private readonly networkChanged = (): void => {
    this.localDirect?.resetCooldowns()
    if (this.localConnectionStatus() === "local") {
      void this.checkDirectPathSpeed(true)
    } else {
      this.localRetry.retryNow()
    }
  }

  private readonly linkRestored = (): void => {
    this.networkChanged()
    this.reconnectController.linkRestored()
    this.controlReplaySupervisor.linkRestored()
    if (this.socketLifecycle.isCurrentOpen("control")) this.controlLiveness.probeNow()
    this.checkInventoryLaneFreshness(true)
  }

  // metadata refresh is independent of the admitted control socket.
  get controlTransportConnected(): boolean {
    return this.socketLifecycle.isCurrentOpen("control")
  }

  /** The authenticated kernel and owner of this connection (see `kernelOwnerKey`). */
  get kernelOwnerKey(): string | null {
    return this.bootstrapState.kernelOwnerKey
  }

  /** The key the control connection is encrypted to: the kernel's relay public key. */
  get relayPublicKey(): string | null { return this.socketLifecycle.daemonPublicKey("control") }

  get localDaemonProtocolVersion(): number | undefined {
    return this.bootstrapState.localDaemonProtocolVersion
  }

  /** Row 341: features a protocol number cannot name alone are asked for by the kernel's advertised capability. */
  get localDaemonCapabilities(): readonly string[] {
    return this.bootstrapState.localDaemonCapabilities
  }

  /** A version is only a floor: the current connection must advertise its feed. */
  get passkeyPopupsAvailable(): boolean {
    return this.passkeyFeedCapabilityKey === this.currentCommandEnvelopeCapabilityKey()
      && (this.localDaemonProtocolVersion ?? 0) >= kernelAccessMinimumProtocolVersion
  }

  onKernelEvent(handler: (event: KernelEvent, context?: KernelEventContext) => void): () => void {
    return this.eventDispatcher.add(handler)
  }

  /** When the kernel last sent this client an event; its heartbeats prove it is present. */
  kernelActivityAtMs(): number | undefined {
    return this.lastKernelEventAtMs
  }

  /** Since when the event stream is closed with no kernel event after it; undefined while the stream flows. */
  eventLinkLostSinceMs(): number | undefined {
    return this.eventLinkLostAtMs
  }

  /** Fires whenever any client of this kernel in the page hears a hot-reload close frame. */
  onKernelReload(listener: () => void): () => void {
    if (this.disposed) return () => {}
    let active = true
    const off = this.targetPace.onKernelReload(listener)
    const unsubscribe = () => {
      if (!active) return
      active = false
      this.kernelReloadUnsubscribes.delete(unsubscribe)
      off()
    }
    this.kernelReloadUnsubscribes.add(unsubscribe)
    return unsubscribe
  }

  registerBrowserDisplay(id:string,generation:number,options:{beforeSend?:()=>void;peerPublicKey?:string;requireResumeAfterDisconnect?:boolean;role?:"chrome"|"page"}={}) {
    return this.displayTransport.register(id,generation,options.beforeSend,options)
  }

  /** Protocol 1006: the kernel pushes a Room terminal's output after `fromOffset`, and the Room's terminals, on one subscription. */
  followRoomTerminal(target: RoomTerminalTarget, terminalId: string, fromOffset: number, handlers: RoomTerminalStreamHandlers): RoomTerminalFollow {
    if ((this.localDaemonProtocolVersion ?? 0) < roomTerminalStreamProtocolVersion) {
      return { ended: Promise.reject(new Error(`This kernel is too old to stream Room terminals (protocol ${roomTerminalStreamProtocolVersion}); update it.`)), stop: () => {} }
    }
    return this.roomTerminalStreams.follow(target, terminalId, fromOffset, handlers)
  }

  resumeBrowserDisplay(id:string,generation:number,options:{beforeSend?:()=>void;peerPublicKey?:string}={}) {
    if((this.localDaemonProtocolVersion??0)<535)throw Error("Room delivery recovery requires protocol535")
    return this.displayTransport.resumeRegister(id,generation,options.beforeSend,options)
  }

  /** Runs once when this client is closed for good: unlike a lost socket,
   * a close emits no `transport_closed` event. */
  onClose(listener: () => void): () => void {
    this.closeListeners.add(listener)
    return () => { this.closeListeners.delete(listener) }
  }

  /** Browser-local control lifecycle; DOM mirrors need no Room/video subscription. */
  onControlTransportLost(listener: () => void): () => void {
    this.controlLossListeners.add(listener)
    return () => { this.controlLossListeners.delete(listener) }
  }

  async connect(): Promise<void> {
    await this.ensureSocket("control")
  }

  /** The answering kernel is authoritative; a control-plane heartbeat can be stale or absent. */
  async readProtocol(): Promise<void> {
    const generation = this.authenticationGeneration.current()
    const identity = JSON.stringify([this.bootstrapState.requireRelayTarget(), this.kernelOwnerKey])
    // A Room collaborator is refused the kernel's status; the protocol its grant names is then the one it uses.
    const response = await this.send<{ RelayStatus?: { status?: { local_daemon_protocol_version?: unknown; capabilities?: unknown; machine_alias?: unknown; os_machine_name?: unknown } } }>({ RelayStatus: null }, { timeoutMs: protocolDiscoveryTimeoutMs })
      .then(answer => ({ refused: false as const, answer }), (error: unknown) => {
        if ((error as { kernelRefused?: unknown } | null)?.kernelRefused !== true) throw error
        return { refused: true as const, answer: undefined }
      })
    this.assertCurrentAuthenticationGeneration(generation)
    if (this.disposed || identity !== JSON.stringify([this.bootstrapState.requireRelayTarget(), this.kernelOwnerKey])) throw new Error("Kernel changed during protocol discovery")
    const status = response.answer?.RelayStatus?.status
    const protocol = response.refused ? this.bootstrapState.localDaemonProtocolVersion : status?.local_daemon_protocol_version
    if (typeof protocol !== "number" || !Number.isSafeInteger(protocol) || protocol <= 0) throw new KernelNeedsUpdate(null)
    const name = [status?.machine_alias, status?.os_machine_name].find((value): value is string => typeof value === "string" && !!value.trim())
    if (name) {
      const trimmed = name.trim()
      this.discoveredMachineName = trimmed
      this.onMachineName?.(trimmed)
    }
    const advertised = status?.capabilities
    this.bootstrapState.rememberConnectedProtocol(protocol, Array.isArray(advertised) ? advertised.filter((value): value is string => typeof value === "string") : [])
  }

  /** Machine display name reported by the kernel's latest RelayStatus discovery. */
  get machineName(): string | null {
    return this.discoveredMachineName
  }

  /** A closed client rejects every request; its owner must replace it. */
  isClosed(): boolean {
    return this.disposed
  }

  private async ensureSocket(lane: KernelSocketLane): Promise<WebSocket> {
    if (this.disposed) throw new Error("kernel client closed")
    const generation = this.authenticationGeneration.current()
    let socket: WebSocket
    try {
      socket = await this.socketLifecycle.ensure(lane)
    } catch (error) {
      if (this.disposed) throw new Error("kernel client closed")
      this.assertCurrentAuthenticationGeneration(generation)
      if (!isSupersededBrowserSocketAttempt(error)) throw error
      // No request has been written yet. Join the replacement carrier once,
      // while keeping work from an older signed-in identity fenced out.
      socket = await this.socketLifecycle.ensure(lane)
    }
    if (this.disposed) throw new Error("kernel client closed")
    this.assertCurrentAuthenticationGeneration(generation)
    return socket
  }

  kernelRef(): string | null {
    return this.localKernelRef()
  }

  /** Cloud renews local leases only for the caller's own kernels. */

  localConnectionAvailable(): boolean {
    return this.localOnlyConnector !== null || (this.localDirect !== null && this.bootstrapState.localConnectionAvailable)
  }

  /** Which carrier serves this kernel: the direct channel or the relay. */
  localConnectionStatus(): LocalDirectStatus | null {
    if (this.localOnlyConnector) {
      const carriers = (["control", "event", "inventory_event"] satisfies KernelSocketLane[])
        .map((lane) => this.socketLifecycle.carrier(lane)).filter((carrier) => carrier !== null)
      return carriers.length > 0 && carriers.every((carrier) => carrier === "local") ? "local" : null
    }
    const kernelRef = this.localKernelRef()
    if (!this.localDirect || !kernelRef) return null
    const carriers = (["control", "event", "inventory_event"] satisfies KernelSocketLane[])
      .map((lane) => this.socketLifecycle.carrier(lane)).filter((carrier) => carrier !== null)
    if (carriers.length > 0) return carriers.every((carrier) => carrier === "local") ? "local" : "relay"
    return this.localDirect.blockedReason(kernelRef) ? "blocked" : "relay"
  }

  /**
   * moves every lane to the newly selected carrier through the
   * normal recovery path. Replayable requests are replayed and subscriptions
   * resume from kernel cursors. Only this client's socket epochs change; the
   * authentication fence is shared by other clients and must not advance.
   */
  private async switchCarrier(message = "local carrier switched", rejectUnconfirmed = true): Promise<void> {
    if (this.disposed) return
    this.controlReplaySupervisor.clear()
    const retired = this.retireSubscribedEventLanes(message)
    const closing = Promise.all((["control", "event", "inventory_event"] satisfies KernelSocketLane[])
      .map((lane) => this.socketLifecycle.close(lane)))
    this.markEventLanesClosed(retired, message, true)
    // Settle retired commands and snapshot replayable reads before yielding.
    // Requests admitted on replacement sockets must keep their own responses.
    if (rejectUnconfirmed) this.pendingRequests.rejectWhere(
      pending => pending.lane === "control" && !isCarrierPortableRequest(pending),
      "Connection changed before the kernel confirmed this command. It was not replayed. Check the result before trying again.",
    )
    // A display registration has no command envelope: the display registers again on the new socket.
    else this.displayTransport.disconnected()
    this.roomTerminalStreams.disconnected()
    const replaying = this.pendingCount("control") > 0
      ? this.requestSender.replayPendingControlRequests().catch(() => {
        if (!this.disposed) this.controlReplaySupervisor.schedule(message, this.pendingCount("control"))
      }) : Promise.resolve()
    await Promise.all([closing, replaying])
    if (this.disposed) return
    await this.reconnectController.resumeKernelSubscriptions()
    if (this.disposed) return
    await this.connect()
  }

  /**
   * Make-before-break atomic carrier handoff: commits validated staged
   * replacements into every serving lane BEFORE retiring or closing the old
   * sockets. If any staged socket closed, expired, or lost validity between
   * staging and adoption, returns `false` with zero serving lanes closed.
   */
  private async switchCarrierAtomic(
    target: "local" | "relay",
    expectedLanes: readonly KernelSocketLane[],
    message: string,
    rejectUnconfirmed: boolean,
    validateBeforeCommit: () => boolean,
    onCommitted?: () => void,
  ): Promise<boolean> {
    if (this.disposed || !validateBeforeCommit()) {
      if (target === "relay") this.socketLifecycle.dropStagedRelay()
      else this.socketLifecycle.dropStaged()
      return false
    }
    if (!this.pendingRequests.list("control").every(isCarrierPortableRequest)) {
      if (target === "relay") this.socketLifecycle.dropStagedRelay()
      else this.socketLifecycle.dropStaged()
      return false
    }
    const currentServingLanes = (["control", "event", "inventory_event"] satisfies KernelSocketLane[])
      .filter((lane) => this.socketLifecycle.carrier(lane) === (target === "relay" ? "local" : "relay"))
    const expectedSet = new Set(expectedLanes)
    if (currentServingLanes.length === 0 || !currentServingLanes.every((lane) => expectedSet.has(lane))) {
      if (target === "relay") this.socketLifecycle.dropStagedRelay()
      else this.socketLifecycle.dropStaged()
      return false
    }
    const retiredSockets = target === "relay"
      ? this.socketLifecycle.commitStagedRelay(currentServingLanes)
      : this.socketLifecycle.commitStagedLocal(currentServingLanes)
    if (retiredSockets === null) {
      return false
    }
    // Replacement sockets are now live and serving every lane. Fence old
    // subscriptions, run post-commit hooks, then close the detached old sockets.
    onCommitted?.()
    this.controlReplaySupervisor.clear()
    const retired = this.retireSubscribedEventLanes(message)
    this.markEventLanesClosed(retired, message, true)
    if (rejectUnconfirmed) this.pendingRequests.rejectWhere(
      pending => pending.lane === "control" && !isCarrierPortableRequest(pending),
      "Connection changed before the kernel confirmed this command. It was not replayed. Check the result before trying again.",
    )
    else this.displayTransport.disconnected()
    this.roomTerminalStreams.disconnected()
    const closing = this.socketLifecycle.closeDetachedSockets(retiredSockets)
    const replaying = this.pendingCount("control") > 0
      ? this.requestSender.replayPendingControlRequests().catch(() => {
        if (!this.disposed) this.controlReplaySupervisor.schedule(message, this.pendingCount("control"))
      }) : Promise.resolve()
    await Promise.all([closing, replaying])
    if (this.disposed) return true
    await this.reconnectController.resumeKernelSubscriptions()
    if (this.disposed) return true
    await this.connect()
    return true
  }

  /**
   * the direct path failed. Its lanes move to the relay the way a
   * carrier switch moves them, replaying every command it can, so the open
   * view keeps its state instead of starting over as after a lost kernel.
   */
  private leaveLocalCarrier(message: string): void {
    if (this.disposed) return
    this.carrierSwitch = this.carrierSwitch.then(() => this.switchCarrier(message, false)).catch((error: unknown) => {
      this.logTransport("warn", "local_carrier_switch_failed", {
        message: error instanceof Error ? error.message : String(error),
        target: this.safeRelayTarget(),
      })
    }).finally(() => this.localRetry.schedule(true))
  }

  /** one return at a time; a second trigger joins the running one. */
  private returnToLocalCarrier(): Promise<void> {
    this.localReturn ??= this.proveAndReturnToLocalCarrier().finally(() => { this.localReturn = null })
    return this.localReturn
  }

  /** leave the relay only once direct carries every lane the relay carries now and beats or matches relay speed. */
  private async proveAndReturnToLocalCarrier(): Promise<void> {
    const lanes = (["control", "event", "inventory_event"] satisfies KernelSocketLane[])
      .filter((lane) => this.socketLifecycle.carrier(lane) === "relay")
    if (lanes.length > 0 && !await this.socketLifecycle.stageLocal(lanes)) return
    const capturedStaged = new Map<KernelSocketLane, WebSocket | null>(
      lanes.map((lane) => [lane, this.socketLifecycle.stagedSocket(lane)]),
    )
    const kernelRef = this.localKernelRef()
    const hasRealStagedSockets = lanes.some((lane) => capturedStaged.get(lane) !== null)
    if (lanes.length > 0 && kernelRef && !this.localDirect?.directOnly(kernelRef) && hasRealStagedSockets) {
      const probeLane = this.socketLifecycle.stagedSocket("control")
        ? "control"
        : lanes.find((lane) => this.socketLifecycle.stagedSocket(lane) !== null) ?? null
      const stagedSocket = probeLane ? this.socketLifecycle.stagedSocket(probeLane) : null
      const stagedKey = probeLane ? this.socketLifecycle.stagedDaemonPublicKey(probeLane) : null
      const directRttMs = await this.measureDirectRpcOnSocket(stagedSocket, stagedKey, pathSpeedProbeSamples, true)
      if (directRttMs === null) {
        // Keep the working relay serving when the direct speed probe did not succeed.
        this.socketLifecycle.dropStaged()
        return
      }
      const relayRttMs = await this.measureActiveRelayRttMs(kernelRef)
      if (!this.pathSpeed.evaluatePromotion(directRttMs, relayRttMs)) {
        this.logTransport("debug", "direct_path_slower_than_relay", {
          directRttMs,
          relayRttMs,
          target: this.safeRelayTarget(),
        })
        this.socketLifecycle.dropStaged()
        this.localDirect?.demoteForSpeed(kernelRef)
        return
      }
    }
    // Revalidate carrier choice, staged sockets covering every serving relay lane,
    // and pending commands right before switching so async probes never close live relay lanes.
    const currentRelayLanes = (["control", "event", "inventory_event"] satisfies KernelSocketLane[])
      .filter((lane) => this.socketLifecycle.carrier(lane) === "relay")
    const carrierStillAllowsDirect = () => kernelRef !== null
      && this.localKernelRef() === kernelRef
      && this.localDirect?.consented(kernelRef) === true
    const stagedLanes = new Set(lanes)
    const stagedStillValid = () => currentRelayLanes.every((lane) => {
      if (!stagedLanes.has(lane)) return false
      const captured = capturedStaged.get(lane) ?? null
      if (!captured) return true
      const current = this.socketLifecycle.stagedSocket(lane)
      return current === captured && current.readyState === WebSocket.OPEN
    })
    if (
      this.disposed
      || !carrierStillAllowsDirect()
      || !stagedStillValid()
      || !this.pendingRequests.list("control").every(isCarrierPortableRequest)
    ) {
      this.socketLifecycle.dropStaged()
      return
    }
    if (hasRealStagedSockets && currentRelayLanes.length > 0) {
      this.carrierSwitch = this.carrierSwitch
        .then(async () => {
          await this.switchCarrierAtomic(
            "local",
            lanes,
            "local carrier switched",
            true,
            () => carrierStillAllowsDirect() && stagedStillValid(),
            () => {
              this.pathSpeed.reset()
              if (kernelRef) this.localDirect?.noteDirectFast(kernelRef)
            },
          )
        })
        .catch((error: unknown) => {
          this.logTransport("warn", "local_carrier_switch_failed", {
            message: error instanceof Error ? error.message : String(error),
            target: this.safeRelayTarget(),
          })
        })
        .finally(() => {
          this.socketLifecycle.dropStaged()
          this.localRetry.schedule(true)
        })
      await this.carrierSwitch
      return
    }
    this.pathSpeed.reset()
    this.handleLocalConsentChanged(kernelRef!, true)
    await this.carrierSwitch
    this.socketLifecycle.dropStaged()
  }

  private async measureDirectRpcOnSocket(
    socket: WebSocket | null,
    daemonPublicKey: string | null,
    samples = pathSpeedProbeSamples,
    warmup = false,
    useDecodedControlFrames = false,
  ): Promise<number | null> {
    if (!socket || socket.readyState !== WebSocket.OPEN || !daemonPublicKey) return null
    try {
      const keypair = await this.resolveRelayKeypair()
      const target = this.requireRelayTarget()
      const channel = useDecodedControlFrames
        ? {
          isOpen: () => socket.readyState === WebSocket.OPEN && this.socketLifecycle.activeSocket("control") === socket,
          send: (frame: string) => socket.send(frame),
          subscribe: (onFrame: (data: unknown) => void, onClosed: () => void) => {
            this.controlFrameListeners.add(onFrame)
            socket.addEventListener("close", onClosed, { once: true })
            socket.addEventListener("error", onClosed, { once: true })
            return () => {
              this.controlFrameListeners.delete(onFrame)
              socket.removeEventListener("close", onClosed)
              socket.removeEventListener("error", onClosed)
            }
          },
        }
        : healthProbeChannelForWebSocket(socket)
      return await measureEncryptedHealthRpc({
        channel,
        daemonPublicKey,
        keypair,
        target,
        samples,
        settleMs: warmup ? 250 : 0,
        warmupProbe: warmup,
      })
    } catch {
      return null
    }
  }

  private async measureActiveRelayRttMs(kernelRef: string): Promise<number | null> {
    if (this.socketLifecycle.carrier("control") === "relay") {
      const socket = this.socketLifecycle.activeSocket("control")
      const daemonPublicKey = this.socketLifecycle.daemonPublicKey("control")
      const rttMs = await this.measureDirectRpcOnSocket(socket, daemonPublicKey, pathSpeedProbeSamples, false, true)
      if (rttMs !== null) {
        this.localDirect?.recordRelayRtt(kernelRef, rttMs)
        return rttMs
      }
    }
    const cached = this.localDirect?.relayRttSample(kernelRef)
    if (cached && Date.now() - cached.atMs <= relaySpeedSampleFreshnessMs) {
      return cached.rttMs
    }
    return null
  }

  private syncDirectSpeedMonitor(): void {
    const kernelRef = this.localKernelRef()
    const shouldMonitor = !this.disposed
      && this.localDirect !== null
      && kernelRef !== null
      && !this.localDirect.directOnly(kernelRef)
      && this.localConnectionStatus() === "local"
    if (!shouldMonitor) {
      this.stopDirectSpeedMonitor()
      this.pathSpeed.reset()
      return
    }
    if (this.directSpeedTimer === null) {
      this.directSpeedTimer = setInterval(() => {
        void this.checkDirectPathSpeed(false)
      }, directSpeedRecheckIntervalMs)
      this.directSpeedTimer.unref?.()
    }
  }

  private stopDirectSpeedMonitor(): void {
    if (this.directSpeedTimer !== null) {
      clearInterval(this.directSpeedTimer)
      this.directSpeedTimer = null
    }
    if (this.directSpeedConfirmTimer !== null) {
      clearTimeout(this.directSpeedConfirmTimer)
      this.directSpeedConfirmTimer = null
    }
  }

  private checkDirectPathSpeed(forceRelayProbe: boolean): Promise<void> {
    if (this.directSpeedCheckInFlight) return this.directSpeedCheckInFlight
    this.directSpeedCheckInFlight = this.runDirectPathSpeedCheck(forceRelayProbe).finally(() => {
      this.directSpeedCheckInFlight = null
    })
    return this.directSpeedCheckInFlight
  }

  private async runDirectPathSpeedCheck(forceRelayProbe: boolean): Promise<void> {
    const kernelRef = this.localKernelRef()
    if (
      this.disposed
      || !this.localDirect
      || !kernelRef
      || this.localDirect.directOnly(kernelRef)
      || this.localConnectionStatus() !== "local"
    ) {
      return
    }
    const initialDirectSocket = this.socketLifecycle.activeSocket("control")
      ?? this.socketLifecycle.activeSocket("event")
      ?? this.socketLifecycle.activeSocket("inventory_event")
    if (!initialDirectSocket) return
    const directRttMs = await this.measureActiveDirectRttMs()
    const stillSameDirect = () => !this.disposed
      && this.localKernelRef() === kernelRef
      && this.localDirect !== null
      && !this.localDirect.directOnly(kernelRef)
      && this.localConnectionStatus() === "local"
      && (this.socketLifecycle.activeSocket("control")
        ?? this.socketLifecycle.activeSocket("event")
        ?? this.socketLifecycle.activeSocket("inventory_event")) === initialDirectSocket
    if (directRttMs === null || !stillSameDirect()) return
    const cached = this.localDirect.relayRttSample(kernelRef)
    const relaySampleFresh = cached !== null && Date.now() - cached.atMs <= relaySpeedSampleFreshnessMs
    let relayRttMs: number | null
    if (!forceRelayProbe && relaySampleFresh) {
      relayRttMs = cached.rttMs
    } else {
      try {
        await this.bootstrapState.refreshIfNeeded()
      } catch {
        // Proceed best-effort if bootstrap refresh failed; lease token may still work.
      }
      const probed = await this.localDirect.probeRelayRtt({
        lane: "control",
        relayUrls: this.socketLifecycle.activeRelayUrls(),
        relayToken: this.bootstrapState.relayToken,
        target: this.requireRelayTarget(),
        targetForLogs: this.safeRelayTarget(),
        logTransport: (level, event, fields) => this.logTransport(level, event, fields),
      })
      // Re-check cached sample freshness AFTER the async refresh + probe so a sample
      // that expired while the forced probe ran is never reused on probe failure.
      const freshAfterProbe = cached !== null && Date.now() - cached.atMs <= relaySpeedSampleFreshnessMs
      relayRttMs = probed ?? (freshAfterProbe ? cached.rttMs : null)
    }
    if (!stillSameDirect()) return
    const decision = this.pathSpeed.evaluateActiveDirect(directRttMs, relayRttMs)
    if (decision === "keep" && relayRttMs !== null) {
      this.localDirect?.noteDirectFast(kernelRef)
      return
    }
    if (decision === "confirm") {
      if (this.directSpeedConfirmTimer === null) {
        this.directSpeedConfirmTimer = setTimeout(() => {
          this.directSpeedConfirmTimer = null
          void this.checkDirectPathSpeed(true)
        }, directSpeedConfirmDelayMs)
        this.directSpeedConfirmTimer.unref?.()
      }
      return
    }
    if (decision === "demote") {
      await this.demoteLocalToRelay(kernelRef, initialDirectSocket, directRttMs, relayRttMs)
    }
  }

  private async measureActiveDirectRttMs(): Promise<number | null> {
    if (this.socketLifecycle.carrier("control") !== "local") return null
    const socket = this.socketLifecycle.activeSocket("control")
    const daemonPublicKey = this.socketLifecycle.daemonPublicKey("control")
    return this.measureDirectRpcOnSocket(socket, daemonPublicKey, pathSpeedProbeSamples, false, true)
  }

  /**
   * Voluntary speed demotion: admit replacement relay lanes BEFORE retiring
   * working direct lanes, commit them atomically inside `carrierSwitch`, and
   * abort cleanly leaving direct untouched if any replacement fails or closes.
   */
  private async demoteLocalToRelay(
    kernelRef: string,
    initialDirectSocket: WebSocket,
    directRttMs: number,
    relayRttMs: number | null,
  ): Promise<void> {
    const localLanes = (["control", "event", "inventory_event"] satisfies KernelSocketLane[])
      .filter((lane) => this.socketLifecycle.carrier(lane) === "local")
    if (localLanes.length === 0) return
    if (!await this.socketLifecycle.stageRelay(localLanes)) {
      this.logTransport("debug", "direct_speed_demotion_aborted_relay_unavailable", {
        directRttMs,
        relayRttMs,
        target: this.safeRelayTarget(),
      })
      return
    }
    const capturedRelay = new Map<KernelSocketLane, WebSocket | null>(
      localLanes.map((lane) => [lane, this.socketLifecycle.stagedRelaySocket(lane)]),
    )
    const validateReady = () => {
      const currentLocalLanes = (["control", "event", "inventory_event"] satisfies KernelSocketLane[])
        .filter((lane) => this.socketLifecycle.carrier(lane) === "local")
      const currentDirectSocket = this.socketLifecycle.activeSocket("control")
        ?? this.socketLifecycle.activeSocket("event")
        ?? this.socketLifecycle.activeSocket("inventory_event")
      const relayReadyForAll = currentLocalLanes.length > 0 && currentLocalLanes.every((lane) => {
        const staged = this.socketLifecycle.stagedRelaySocket(lane)
        return staged !== null && staged.readyState === WebSocket.OPEN && staged === capturedRelay.get(lane)
      })
      return !this.disposed
        && this.localKernelRef() === kernelRef
        && this.localDirect !== null
        && !this.localDirect.directOnly(kernelRef)
        && currentDirectSocket === initialDirectSocket
        && relayReadyForAll
    }
    if (!validateReady() || !this.pendingRequests.list("control").every(isCarrierPortableRequest)) {
      this.socketLifecycle.dropStagedRelay()
      return
    }
    let committed = false
    this.carrierSwitch = this.carrierSwitch
      .then(async () => {
        committed = await this.switchCarrierAtomic(
          "relay",
          localLanes,
          "direct path slower than relay",
          false,
          validateReady,
          () => {
            this.logTransport("info", "direct_path_demoted_for_speed", {
              directRttMs,
              relayRttMs,
              target: this.safeRelayTarget(),
            })
            this.stopDirectSpeedMonitor()
            this.pathSpeed.reset()
            this.localDirect?.demoteForSpeed(kernelRef)
          },
        )
      })
      .catch((error: unknown) => {
        this.logTransport("warn", "local_carrier_switch_failed", {
          message: error instanceof Error ? error.message : String(error),
          target: this.safeRelayTarget(),
        })
      })
      .finally(() => {
        this.socketLifecycle.dropStagedRelay()
        if (committed) {
          this.localRetry.schedule(true)
        }
      })
    await this.carrierSwitch
  }

  private handleLocalConsentChanged(kernelRef: string, enabled: boolean): void {
    if (this.disposed || kernelRef !== this.localKernelRef()) return
    // Relay only invalidates a return that has proven direct but not switched yet.
    if (!enabled) this.socketLifecycle.dropStaged()
    const local = (["control", "event", "inventory_event"] satisfies KernelSocketLane[])
      .some((lane) => this.socketLifecycle.carrier(lane) === "local")
    if (!enabled && !local) return
    this.carrierSwitch = this.switchCarrier().catch((error: unknown) => {
      this.logTransport("warn", "local_carrier_switch_failed", {
        message: error instanceof Error ? error.message : String(error),
        target: this.safeRelayTarget(),
      })
    }).finally(() => this.localRetry.schedule(true))
  }

  /**
   * Fences the subscribed event lanes before their sockets close: a subscribe
   * acknowledgement or request for the old socket must never settle a
   * replacement binding.
   */
  private retireSubscribedEventLanes(message: string): Map<EventLane, number> {
    const retired = new Map<EventLane, number>()
    for (const lane of ["event", "inventory_event"] satisfies EventLane[]) {
      if (!this.subscriptionController.directory.values().some((subscription) => subscriptionSocketLane(subscription) === lane)) {
        continue
      }
      this.heartbeatWatchdog.stopLane(lane)
      retired.set(lane, this.pendingCount(lane))
      this.subscriptionController.fencePendingSubscribes(lane)
      this.rejectPending(message, lane)
    }
    return retired
  }

  /** Clears the retired lanes' bindings so the next resume rebinds them from cursors. */
  /** Row 264: a carrier switch closes the lanes on purpose and resumes them from their cursors, so no reader is told events were lost. */
  private markEventLanesClosed(retired: ReadonlyMap<EventLane, number>, message: string, carrierSwitch = false): void {
    for (const [lane, pendingRequestCount] of retired) {
      this.reconnectController.handleEventSocketClosed({
        lane,
        message,
        recoverable: true,
        pendingRequestCount,
        diagnostic: { code: 1000, reason: message, wasClean: true, readyState: WebSocket.CLOSED },
      }, { schedule: false, carrierSwitch })
    }
  }

  private localKernelRef(): string | null {
    const target = this.safeRelayTarget()
    return target.daemon_id ?? null
  }

  prioritizeInteractiveDisplay(): () => void { return this.catalogReads.hold() }

  /** A session start goes first: background catalog reads wait (bounded) until it settles. */
  holdCatalogReads(): () => void { return this.catalogReads.hold() }

  isReceivingKernelResponse(): boolean { return this.socketLifecycle.isReceivingResponse() }

  async send<TResponse>(request: unknown, options: BrowserKernelRequestOptions = {}): Promise<TResponse> {
    request = captureKernelCatalogRead(request)
    // Explicit caller admission/cancellation owns its own request. The internal
    // protocol checks still run for every caller before joining a catalog read.
    const separate = options.commandIdentity || options.beforeSend || options.onWritten || options.signal || options.orderingKey
    options = this.goalOptions(request, this.ownershipOptions(request, this.kernelAccessOptions(request, options)))
    if (separate || !isKernelCatalogRead(request)) return this.sendCommand<TResponse>(request, options)
    const generation = this.authenticationGeneration.current()
    const scope = JSON.stringify([generation, this.bootstrapState.safeRelayTarget(), this.localDaemonProtocolVersion, options.timeoutMs, options.retryOnTimeout])
    const response = await this.catalogReads.run(request, scope, () => {
      this.assertCurrentAuthenticationGeneration(generation)
      const currentScope = JSON.stringify([generation, this.bootstrapState.safeRelayTarget(), this.localDaemonProtocolVersion, options.timeoutMs, options.retryOnTimeout])
      if (currentScope !== scope) throw new Error("Kernel catalog target changed before dispatch")
      return this.sendCommand<TResponse>(request, options)
    })
    this.assertCurrentAuthenticationGeneration(generation)
    return response
  }

  private async sendCommand<TResponse>(request: unknown, options: BrowserKernelRequestOptions): Promise<TResponse> {
    const commandIdentity = options.commandIdentity ?? this.requestSender.createCommandIdentity()
    const commandEnvelopeAttempt = this.commandEnvelopeAttempt()
    try {
      return await this.requestSender.send<TResponse>(request, options, commandIdentity)
    } catch (error) {
      if (waitsForKernelAuthorization(request)) throw error
      if (this.downgradeUnsupportedCommandEnvelope(error, commandEnvelopeAttempt)) {
        return this.requestSender.send<TResponse>(request, {
          ...options,
          retryOnTimeout: false,
        }, commandIdentity)
      }
      if (!this.requestSender.canReplayCommands() || !options.retryOnTimeout || !isKernelRequestTimeout(error)) {
        throw error
      }
      await this.loseControlSocket("kernel request timed out")
      return this.requestSender.send<TResponse>(request, {
        ...options,
        retryOnTimeout: false,
      }, commandIdentity)
    }
  }

  /**
   * Sends a control request and resolves with the response plus the exact relay
   * target that served it, covering control-lane replay/rebind. Callers that must
   * bind a result to a specific daemon (e.g. shared-session invites) use this
   * instead of sampling the client's target before `send()`.
   */
  async sendWithRelayTarget<TResponse>(
    request: unknown,
    options: BrowserKernelRequestOptions = {},
  ): Promise<{ readonly response: TResponse; readonly relayTarget: RelayTarget }> {
    options = this.goalOptions(request, this.ownershipOptions(request, this.kernelAccessOptions(request, options)))
    const commandIdentity = options.commandIdentity ?? this.requestSender.createCommandIdentity()
    const commandEnvelopeAttempt = this.commandEnvelopeAttempt()
    try {
      return await this.trackRelayTarget<TResponse>(request, options, commandIdentity)
    } catch (error) {
      if (waitsForKernelAuthorization(request)) throw error
      if (this.downgradeUnsupportedCommandEnvelope(error, commandEnvelopeAttempt)) {
        return this.trackRelayTarget<TResponse>(request, {
          ...options,
          retryOnTimeout: false,
        }, commandIdentity)
      }
      if (!this.requestSender.canReplayCommands() || !options.retryOnTimeout || !isKernelRequestTimeout(error)) {
        throw error
      }
      await this.loseControlSocket("kernel request timed out")
      return this.trackRelayTarget<TResponse>(request, {
        ...options,
        retryOnTimeout: false,
      }, commandIdentity)
    }
  }

  private ownershipOptions(request: unknown, options: BrowserKernelRequestOptions): BrowserKernelRequestOptions {
    requireProjectUxProtocol(request, this.localDaemonProtocolVersion)
    requireKernelOwnershipProtocol(request, this.localDaemonProtocolVersion)
    return { ...options, beforeSend: binding => {
      requireProjectUxProtocol(request, this.localDaemonProtocolVersion)
      requireKernelOwnershipProtocol(request, this.localDaemonProtocolVersion)
      options.beforeSend?.(binding)
    } }
  }

  private goalOptions(request: unknown, options: BrowserKernelRequestOptions): BrowserKernelRequestOptions {
    requireGoalProtocol(request, this.localDaemonProtocolVersion)
    return { ...options, beforeSend: binding => {
      requireGoalProtocol(request, this.localDaemonProtocolVersion)
      options.beforeSend?.(binding)
    } }
  }

  private kernelAccessOptions(request: unknown, options: BrowserKernelRequestOptions): BrowserKernelRequestOptions {
    const minimum = kernelAccessRequestMinimum(request)
    if (minimum === null) return options
    // The card a reply answers came from this kernel, so the reply needs no feed. A locked device screen gets a ringing call's card but no feed.
    const needsFeed = !("RespondToInteraction" in (request as object))
    this.requireKernelAccess(minimum, needsFeed)
    return { ...options, beforeSend: binding => {
      this.requireKernelAccess(minimum, needsFeed)
      options.beforeSend?.(binding)
    } }
  }

  private requireKernelAccess(minimum: number, needsFeed: boolean): void {
    requireKernelAccessProtocol(this.localDaemonProtocolVersion, minimum)
    if (needsFeed && !this.passkeyPopupsAvailable) {
      throw new Error("Kernel access is not available on this connection yet. Wait for the passkey feed after connecting; if the kernel lacks kernel access support, upgrade it and reconnect.")
    }
  }

  private async trackRelayTarget<TResponse>(
    request: unknown,
    options: BrowserKernelRequestOptions,
    identity: BrowserKernelRequestIdentity,
  ): Promise<{ readonly response: TResponse; readonly relayTarget: RelayTarget }> {
    return this.requestSender.sendTracked<TResponse>(request, options, identity)
  }

  private commandEnvelopeAttempt(): CommandEnvelopeAttempt {
    const attempted = this.requestSender.canReplayCommands()
    return {
      capabilityKey: this.commandEnvelopeCapabilityKey,
      attempted,
    }
  }

  private downgradeUnsupportedCommandEnvelope(error: unknown, attempt: CommandEnvelopeAttempt): boolean {
    this.supportsCommandEnvelope()
    if (
      attempt.capabilityKey !== this.commandEnvelopeCapabilityKey
      || !isUnsupportedCommandEnvelopeError(error, attempt.attempted)
    ) {
      return false
    }
    if (this.commandEnvelopeSupported) {
      this.commandEnvelopeSupported = false
      this.logTransport("warn", "relay_command_envelope_downgraded", {
        target: this.safeRelayTarget(),
        message: error.message,
      })
    }
    return true
  }

  private supportsCommandEnvelope(): boolean {
    const capabilityKey = this.currentCommandEnvelopeCapabilityKey()
    if (capabilityKey !== this.commandEnvelopeCapabilityKey) {
      this.commandEnvelopeCapabilityKey = capabilityKey
      this.commandEnvelopeSupported = (
        (this.bootstrapState.localDaemonProtocolVersion ?? 0)
          >= relayCommandEnvelopeMinimumProtocolVersion
      )
    }
    return this.commandEnvelopeSupported
  }

  private currentCommandEnvelopeCapabilityKey(): string {
    const target = this.safeRelayTarget()
    return JSON.stringify([
      target.daemon_id ?? null,
      this.bootstrapState.localDaemonProtocolVersion ?? null,
    ])
  }

  async subscribeToKernelEvents(sessionId: string, attachmentId: string, options?: { readonly terminalOutput?: boolean; readonly processSamples?: boolean }): Promise<void> {
    await this.subscriptionController.subscribeToKernelEvents(sessionId, attachmentId, options)
    // Arm liveness as soon as the relay acknowledges the subscription. If the
    // kernel-side stream dies before its first snapshot/heartbeat, waiting for
    // inbound activity here would leave the browser permanently unaware.
    this.lastEventLaneInboundAtMs = Date.now()
    this.heartbeatWatchdog.noteActivity("event")
    // A new Room does not finish recovery of the other subscriptions, including the passkey feed.
  }

  async unsubscribeFromKernelEvents(sessionId: string, attachmentId: string): Promise<void> {
    await this.subscriptionController.unsubscribeFromKernelEvents(sessionId, attachmentId)
    this.stopEventWatchWithoutSessions()
  }

  async subscribeToRoomList(): Promise<void> {
    // A poll that finds the subscription live heard nothing from the kernel: re-arming here would
    // keep a silent socket alive, since the directory polls as often as the watchdog times out.
    if (await this.subscriptionController.subscribeToRoomList() !== "reused") {
      this.lastInventoryLaneInboundAtMs = Date.now()
      this.heartbeatWatchdog.noteActivity("inventory_event")
    }
  }

  /**
   * Protocol 1006: replaces the watch set of this client's kernel resource subscription, opening it first.
   * The kernel answers each new watch on the subscription and refuses the ones the caller may not read.
   */
  async watchKernelResources(watches: readonly KernelResourceWatch[]): Promise<readonly KernelResourceRefusal[]> {
    const { subscriptionId, reused } = await this.subscriptionController.subscribeToKernelResources()
    if (!reused) {
      this.lastInventoryLaneInboundAtMs = Date.now()
      this.heartbeatWatchdog.noteActivity("inventory_event")
    }
    const response = await this.resourceWatchSender.send<{ readonly KernelResourcesWatched?: { readonly refused?: readonly KernelResourceRefusal[] } }>(
      { WatchKernelResources: { subscription_request_id: subscriptionId, watches } },
    )
    const watched = response.KernelResourcesWatched
    if (!watched) throw new Error("the kernel did not answer the resource watch")
    return watched.refused ?? []
  }

  /** Protocol 1025: opens this tab's UI surface subscription (or finds it live) and returns the id a registration names. */
  async openUiSurface(): Promise<string> {
    const { subscriptionId, reused } = await this.subscriptionController.subscribeToUiSurface()
    if (!reused) {
      this.lastInventoryLaneInboundAtMs = Date.now()
      this.heartbeatWatchdog.noteActivity("inventory_event")
    }
    return subscriptionId
  }

  async resumeRoomList(): Promise<void> {
    return this.subscribeToRoomList()
  }

  /**
   * Rebind existing relay subscriptions after the browser session has been
   * renewed. An open relay socket can continue delivering heartbeats while its
   * Cloud Access authentication binding is stale, so liveness alone cannot
   * decide whether the old subscription is authoritative. Reuse the normal
   * cursor replay path so the kernel remains the source of truth.
   */
  async recoverAfterAuthentication(
    requestedGeneration?: BrowserAuthenticationGeneration,
  ): Promise<void> {
    this.relayRenewal?.stop()
    const recoveryGeneration = requestedGeneration === undefined
      ? this.authenticationRecoveryPromise
        ? this.authenticationGeneration.current()
        : this.authenticationGeneration.advance()
      : this.authenticationGeneration.advanceTo(requestedGeneration)
    this.passkeyFeedCapabilityKey = null
    this.bootstrapState.advanceAuthenticationGeneration(recoveryGeneration)
    this.socketLifecycle.advanceAuthenticationGeneration(recoveryGeneration)
    this.cancelAuthenticationRecoveryRetry()
    if (
      !this.authenticationRecoveryPromise
      || this.authenticationRecoveryPromiseGeneration !== recoveryGeneration
    ) {
      const recovery = this.recoverAfterAuthenticationOnce(recoveryGeneration)
        .then(() => {
          this.assertCurrentAuthenticationGeneration(recoveryGeneration)
          this.authenticationRecoveryRetryAttempts = 0
        })
        .catch((error) => {
          if (recoveryGeneration === this.authenticationGeneration.current()) {
            this.scheduleAuthenticationRecoveryRetry()
          }
          throw error
        })
        .finally(() => {
          if (this.authenticationRecoveryPromise === recovery) {
            this.authenticationRecoveryPromise = null
            this.authenticationRecoveryPromiseGeneration = null
          }
        })
      this.authenticationRecoveryPromise = recovery
      this.authenticationRecoveryPromiseGeneration = recoveryGeneration
    }
    return this.authenticationRecoveryPromise
  }

  suspendRoomList(): void {
    this.lastInventoryLaneInboundAtMs = null
    this.heartbeatWatchdog.stopLane("inventory_event")
    this.subscriptionController.clearRoomListSubscription()
    // a terminal can own the session lane while the Room list
    // is suspended. Its recovery timer and in-flight resume generation survive.
    if (this.reconnectController.canRecoverLane("event")) {
      this.reconnectController.schedule()
    } else {
      this.reconnectController.clear()
    }
    void this.socketLifecycle.close("inventory_event")
  }

  /** The kernel sends one heartbeat per connection and lane, so the watch of the session lane ends with its last subscription. */
  private stopEventWatchWithoutSessions(): void {
    if (!this.subscriptionController.directory.values().some((subscription) => subscription.scope === "session")) {
      this.lastEventLaneInboundAtMs = 0
      this.heartbeatWatchdog.stopLane("event")
    }
  }

  clearSessionSubscriptions(sessionId?: string): void {
    this.subscriptionController.clearSessionSubscriptions(sessionId)
    this.stopEventWatchWithoutSessions()
  }

  async close(): Promise<void> {
    this.catalogReads.clear()
    this.displayTransport.clear()
    this.roomTerminalStreams.disconnected()
    this.displayEvents.clear()
    this.disposed = true
    this.transportWarnings.dispose()
    this.disposeLocalConsent()
    this.disposeLocalRetry()
    globalThis.document?.removeEventListener?.("visibilitychange", this.pageShown)
    this.localRetry.close()
    this.stopDirectSpeedMonitor()
    this.relayRenewal?.stop()
    this.passkeyFeedCapabilityKey = null
    const closeListeners = [...this.closeListeners]
    this.closeListeners.clear()
    this.controlLossListeners.clear()
    for (const unsubscribe of [...this.kernelReloadUnsubscribes]) unsubscribe()
    this.kernelReloadUnsubscribes.clear()
    for (const listener of closeListeners) listener()
    globalThis.removeEventListener?.("online", this.linkRestored)
    networkConnection()?.removeEventListener?.("change", this.networkChanged)
    this.cancelAuthenticationRecoveryRetry()
    this.authenticationRecoveryBlocked = false
    this.authenticationRecoveryEventLanes.clear()
    this.heartbeatWatchdog.stop()
    this.controlLiveness.stop()
    this.subscriptionController.clearAll()
    this.reconnectController.clear()
    this.controlReplaySupervisor.clear()
    this.rejectPending("kernel client closed")
    this.socketLifecycle.dropStaged()
    await Promise.all([
      this.socketLifecycle.close("control"),
      this.socketLifecycle.close("event"),
      this.socketLifecycle.close("inventory_event"),
    ])
  }

  private async sendRelaySubscribe(
    subscription: KernelSubscriptionState,
    resumeFromEventId: number | null,
  ): Promise<void> {
    await this.subscriptionController.sendRelaySubscribe(subscription, resumeFromEventId)
  }

  private async recoverAfterAuthenticationOnce(
    authenticationGeneration: BrowserAuthenticationGeneration,
  ): Promise<void> {
    this.assertCurrentAuthenticationGeneration(authenticationGeneration)
    this.logTransport("info", "relay_authentication_recovery_started", {
      subscriptionCount: this.subscriptionController.directory.size,
      target: this.safeRelayTarget(),
    })
    this.authenticationRecoveryBlocked = true
    // Also supersede an in-flight replay/resubscribe from an earlier identity.
    // Retaining its promise would let the new recovery join stale work.
    this.reconnectController.clear()
    this.controlReplaySupervisor.clear()

    const retired = this.retireSubscribedEventLanes("browser authentication recovered")

    // Relay authentication is attached during client_connect, so no lane can
    // remain usable while the browser identity is being renewed. Replayable
    // control requests stay pending for the new handshake; mutations and
    // other non-replayable requests are rejected explicitly.
    this.displayTransport.disconnected()
    this.roomTerminalStreams.disconnected()
    this.rejectNonReplayableControlRequests("browser authentication recovered")
    await Promise.all(([
      "control",
      "event",
      "inventory_event",
    ] satisfies KernelSocketLane[]).map((lane) => this.socketLifecycle.close(lane)))
    this.assertCurrentAuthenticationGeneration(authenticationGeneration)

    for (const lane of retired.keys()) this.authenticationRecoveryEventLanes.add(lane)
    this.markEventLanesClosed(retired, "browser authentication recovered")

    // Refresh only after all old-identity sockets have been retired. A denied
    // refresh therefore leaves the client disconnected and unable to open an
    // old-identity replacement; the bounded authentication retry owns the
    // next attempt.
    await this.refreshBootstrapForAuthenticationRecovery(authenticationGeneration)
    this.assertCurrentAuthenticationGeneration(authenticationGeneration)
    this.authenticationRecoveryBlocked = false

    const pendingControlRequestCount = this.pendingCount("control")
    if (pendingControlRequestCount > 0) {
      try {
        const replayed = await this.requestSender.replayPendingControlRequests()
        this.assertCurrentAuthenticationGeneration(authenticationGeneration)
        this.logTransport("info", "relay_authentication_recovery_control_replayed", {
          replayed,
          pendingRequestCount: pendingControlRequestCount,
          remainingPendingRequestCount: this.pendingCount("control"),
          target: this.safeRelayTarget(),
        })
      } catch (error) {
        this.assertCurrentAuthenticationGeneration(authenticationGeneration)
        const message = error instanceof Error ? error.message : String(error)
        this.logTransport("warn", "relay_authentication_recovery_control_replay_failed", {
          message,
          pendingRequestCount: this.pendingCount("control"),
          target: this.safeRelayTarget(),
        })
        this.controlReplaySupervisor.schedule(message, this.pendingCount("control"))
      }
    }

    if (this.authenticationRecoveryEventLanes.size > 0) {
      // The old event lanes were invalidated before refresh and deliberately
      // not scheduled. Resume them now that every new socket will handshake
      // with the renewed browser identity.
      await this.reconnectController.resumeKernelSubscriptions()
      this.assertCurrentAuthenticationGeneration(authenticationGeneration)
      this.authenticationRecoveryEventLanes.clear()
    }
    this.logTransport("info", "relay_authentication_recovery_completed", {
      subscriptionCount: this.subscriptionController.directory.size,
      target: this.safeRelayTarget(),
    })
  }

  private rejectNonReplayableControlRequests(message: string): void {
    this.pendingRequests.rejectWhere(
      (pending) => pending.lane === "control" && (
        !this.requestSender.canReplayCommands() || !isRecoverableCarrierRequest(pending)
      ),
      message,
      (pending) => {
        this.logTransport("warn", "relay_authentication_recovery_rejected_nonreplayable", {
          lane: pending.lane,
          requestId: pending.requestId,
          commandId: pending.commandId ?? null,
          requestKind: pending.requestKind,
          ageMs: Date.now() - pending.createdAtMs,
          message,
          target: this.safeRelayTarget(),
        })
      },
    )
  }

  private async refreshBootstrapForSocket(
    authenticationGeneration = this.authenticationGeneration.current(),
  ): Promise<void> {
    this.assertCurrentAuthenticationGeneration(authenticationGeneration)
    if (this.authenticationRecoveryBlocked) {
      throw new Error("browser authentication recovery is pending")
    }
    if (this.relayBootstrapRequired) {
      await this.bootstrapState.refreshNow()
      this.assertCurrentAuthenticationGeneration(authenticationGeneration)
      this.relayBootstrapRequired = false
    } else await this.bootstrapState.refreshIfNeeded()
    this.assertCurrentAuthenticationGeneration(authenticationGeneration)
  }

  private async refreshBootstrapForAuthenticationRecovery(
    authenticationGeneration: BrowserAuthenticationGeneration,
  ): Promise<void> {
    let lastError: unknown = new Error("browser authentication bootstrap refresh failed")
    for (let attempt = 1; attempt <= authenticationRecoveryBootstrapRefreshAttempts; attempt += 1) {
      try {
        this.assertCurrentAuthenticationGeneration(authenticationGeneration)
        await this.bootstrapState.refreshNowAfterAuthenticationChange()
        this.assertCurrentAuthenticationGeneration(authenticationGeneration)
        return
      } catch (error) {
        lastError = error
        this.logTransport("warn", "relay_authentication_recovery_refresh_failed", {
          attempt,
          maxAttempts: authenticationRecoveryBootstrapRefreshAttempts,
          message: error instanceof Error ? error.message : String(error),
          target: this.safeRelayTarget(),
        })
      }
    }
    throw lastError instanceof Error ? lastError : new Error(String(lastError))
  }

  private scheduleAuthenticationRecoveryRetry(): void {
    if (
      this.authenticationRecoveryRetryTimer !== null
        || this.authenticationRecoveryRetryAttempts >= authenticationRecoveryMaxScheduledRetries
    ) {
      return
    }
    this.authenticationRecoveryRetryAttempts += 1
    const attempt = this.authenticationRecoveryRetryAttempts
    this.authenticationRecoveryRetryTimer = window.setTimeout(() => {
      this.authenticationRecoveryRetryTimer = null
      void this.recoverAfterAuthentication(this.authenticationGeneration.current()).catch(() => undefined)
    }, authenticationRecoveryRetryDelayMs)
    this.logTransport("warn", "relay_authentication_recovery_retry_scheduled", {
      attempt,
      maxAttempts: authenticationRecoveryMaxScheduledRetries,
      delayMs: authenticationRecoveryRetryDelayMs,
      target: this.safeRelayTarget(),
    })
  }

  private cancelAuthenticationRecoveryRetry(): void {
    if (this.authenticationRecoveryRetryTimer !== null) {
      window.clearTimeout(this.authenticationRecoveryRetryTimer)
      this.authenticationRecoveryRetryTimer = null
    }
  }

  private handleSocketClosed(lane: KernelSocketLane, message: string, diagnostic: SocketCloseDiagnostic = {}): void {
    const displayDisconnected = lane === "control" && this.displayTransport.disconnected()
    if (lane === "control") this.roomTerminalStreams.disconnected()
    if (lane === "event" || lane === "inventory_event") {
      // A real socket close already starts the reconnect flow. Disarm the
      // liveness timer until a new subscription binding is acknowledged;
      // otherwise a delayed watchdog callback reports duplicate closes while
      // that same lane is already disconnected.
      this.heartbeatWatchdog.stopLane(lane)
    }
    const pendingRequestCount = this.pendingCount(lane)
    const recoverable = (lane === "event" || lane === "inventory_event") && this.reconnectController.canRecover()
    this.logTransport("warn", "relay_websocket_closed", {
      lane,
      message,
      recoverable,
      pendingRequestCount,
      hasEventHandlers: this.eventDispatcher.hasHandlers,
      subscriptionCount: this.subscriptionController.directory.size,
      laneSubscriptionCount: this.subscriptionController.directory.values()
        .filter((subscription) => subscriptionSocketLane(subscription) === lane).length,
      target: this.safeRelayTarget(),
      ...diagnostic,
    })
    this.socketLifecycle.clear(lane)
    // Retire/reject the old requests before a listener sends its recovery command.
    if (lane === "control") {
      this.checkInventoryLaneFreshness(true)
      queueMicrotask(() => {
        for (const listener of this.controlLossListeners) listener()
      })
    } else if (isKernelTargetAwayMessage(message)) {
      // Relay closes only subscribed lanes (event/inventory_event) when the target daemon leaves;
      // control stays open to the relay even though the kernel is gone. Drop control at once so
      // listeners mark the kernel reconnecting immediately instead of waiting for a liveness timeout.
      if (this.socketLifecycle.isOpen("control")) {
        void this.socketLifecycle.close("control")
        this.handleSocketClosed("control", message, diagnostic)
      } else {
        queueMicrotask(() => {
          for (const listener of this.controlLossListeners) listener()
        })
      }
    }
    // display delivery uses control without a session cursor.
    // Wake shared resumption immediately, after retiring the old socket. A
    // display-only event: the session event lane is intact (review c#368 P2-1).
    if (displayDisconnected) this.emitKernelEvent({ event: "display_transport_lost", message })
    if (lane === "control" && pendingRequestCount > 0 && this.requestSender.canReplayCommands()) {
      this.controlReplaySupervisor.schedule(message, pendingRequestCount)
      return
    }
    this.rejectPending(message, lane)
    if (lane === "event" || lane === "inventory_event") {
      this.reconnectController.handleEventSocketClosed({
        lane,
        message,
        recoverable,
        pendingRequestCount,
        diagnostic,
      })
    }
  }

  /**
   * The control socket is gone even though the browser never saw it close (a
   * timed-out request, a silent half-open socket). Closing it alone would leave
   * every other request written to it waiting for its own timeout: handle it as
   * a lost socket, which replays or rejects all of them.
   */
  private loseControlSocket(reason: string): Promise<void> {
    const closed = this.socketLifecycle.close("control")
    this.handleSocketClosed("control", reason, { code: 4000, reason, wasClean: false })
    if (this.reconnectController.canRecoverLane("event") && this.socketLifecycle.isCurrentOpen("event") && this.lastEventLaneInboundAtMs > 0) {
      const quietMs = Math.max(0, Date.now() - this.lastEventLaneInboundAtMs)
      // Preserve at least one full 5 s kernel heartbeat + 1 s tolerance from the last inbound event so a control-only failure never drops a healthy event lane before its next heartbeat is due.
      const deadlineMs = quietMs >= eventLaneWakeStaleMs ? eventLaneWakeCheckMs : Math.max(eventLaneWakeCheckMs, eventLaneWakeStaleMs - quietMs)
      this.heartbeatWatchdog.tighten("event", deadlineMs)
    }
    return closed
  }

  private rejectPending(message: string, lane?: KernelSocketLane): void {
    this.pendingRequests.rejectAll(message, lane, (pending) => {
      this.logTransport("warn", "relay_request_rejected", {
        lane: pending.lane,
        requestId: pending.requestId,
        commandId: pending.commandId ?? null,
        requestKind: pending.requestKind,
        ageMs: Date.now() - pending.createdAtMs,
        message,
      })
    })
  }

  private async recoverRelayRequest(
    pending: PendingKernelRequest,
    error: RelayRequestError,
  ): Promise<boolean> {
    if (
      !this.requestSender.canReplayCommands()
      || !isRecoverableRelayTargetError(error)
      || !isRecoverableControlRequest(pending)
    ) {
      if (
        !this.disposed
        && pending.lane === "control"
        && (error.code === "target_not_connected" || error.code === "target_disconnected" || isKernelTargetAwayMessage(error.message))
      ) {
        this.socketLifecycle.noteRelayClose(error.message, false)
        if (this.socketLifecycle.isOpen("control")) {
          void this.socketLifecycle.close("control")
          this.handleSocketClosed("control", error.message, {})
        } else {
          queueMicrotask(() => {
            if (this.disposed) return
            for (const listener of this.controlLossListeners) listener()
          })
        }
      }
      return false
    }
    this.restorePendingRequest(pending)
    const rejectionMessage = relayRequestErrorMessage(error)
    const rejected = this.pendingRequests.rejectWhere(
      (candidate) => candidate.lane === "control" && !isRecoverableControlRequest(candidate),
      rejectionMessage,
      (candidate) => {
        this.logTransport("warn", "relay_request_recovery_rejected_nonreplayable", {
          lane: candidate.lane,
          requestId: candidate.requestId,
          commandId: candidate.commandId ?? null,
          requestKind: candidate.requestKind,
          ageMs: Date.now() - candidate.createdAtMs,
          message: rejectionMessage,
          target: this.safeRelayTarget(),
        })
      },
    )
    try {
      this.logTransport("info", "relay_request_recovery_started", {
        lane: pending.lane,
        requestId: pending.requestId,
        commandId: pending.commandId ?? null,
        requestKind: pending.requestKind,
        pendingControlRequestCount: this.pendingCount("control"),
        rejectedNonreplayableCount: rejected,
        code: error.code ?? null,
        retryable: error.retryable === true,
        target: this.safeRelayTarget(),
      })
      await this.bootstrapState.refreshNow()
      await this.socketLifecycle.close("control")
      const replayed = await this.requestSender.replayPendingControlRequests()
      this.logTransport("info", "relay_request_recovery_replayed", {
        lane: pending.lane,
        requestId: pending.requestId,
        commandId: pending.commandId ?? null,
        requestKind: pending.requestKind,
        replayed,
        target: this.safeRelayTarget(),
      })
      return true
    } catch (recoveryError) {
      const message = recoveryError instanceof Error
        ? recoveryError.message
        : String(recoveryError)
      this.logTransport("warn", "relay_request_recovery_failed", {
        lane: pending.lane,
        requestId: pending.requestId,
        commandId: pending.commandId ?? null,
        requestKind: pending.requestKind,
        message,
        target: this.safeRelayTarget(),
      })
      this.pendingRequests.take(pending.requestId)?.reject(
        recoveryError instanceof Error ? recoveryError : new Error(message),
      )
      this.rejectPending(message, "control")
      return true
    }
  }

  private restorePendingRequest(pending: PendingKernelRequest): void {
    const elapsedMs = Math.max(0, Date.now() - pending.createdAtMs)
    this.pendingRequests.register({
      lane: pending.lane,
      requestId: pending.requestId,
      commandId: pending.commandId,
      request: pending.request,
      requestKind: pending.requestKind,
      createdAtMs: pending.createdAtMs,
      timeoutMs: Math.max(1, pending.timeoutMs - elapsedMs),
      timeoutMessage: pending.timeoutMessage,
      ...(pending.expectedFailure ? { expectedFailure: pending.expectedFailure } : {}),
      resolve: pending.resolve,
      reject: pending.reject,
      relayPrivateKey: pending.relayPrivateKey,
      relayDaemonPublicKey: pending.relayDaemonPublicKey,
    })
  }

  private emitKernelEvent(
    event: KernelEvent,
    context?: KernelEventContext,
    lane?: Extract<KernelSocketLane, "event" | "inventory_event">,
    owner?: KernelEventOwner,
  ): void {
    // Transport notes and the browser's own display-loss note are not packets from the kernel.
    const fromKernel = !event.event.startsWith("transport_") && event.event !== "display_transport_lost"
    if (fromKernel) {
      this.lastKernelEventAtMs = Date.now()
      if (lane === "inventory_event") this.lastInventoryLaneInboundAtMs = this.lastKernelEventAtMs
    }
    if (event.event === "transport_closed" && event.recoverable === true) this.eventLinkLostAtMs ??= Date.now()
    else if (event.event === "transport_resumed" || fromKernel) this.eventLinkLostAtMs = undefined
    if (event.event === "passkey_prompts_changed") this.passkeyFeedCapabilityKey = this.currentCommandEnvelopeCapabilityKey()
    const deviceLock = deviceLockStateFromResourceEvent(event)
    if (deviceLock === "unlocked") this.reconnectController.noteDeviceUnlocked()
    else if (deviceLock === "locked_enforced") this.reconnectController.noteDeviceLocked()
    // Any inbound event (heartbeat included) proves the stream is alive.
    if (lane && context) {
      if (lane === "event" && fromKernel) this.lastEventLaneInboundAtMs = Date.now()
      this.heartbeatWatchdog.noteActivity(lane)
    }
    this.eventDispatcher.emit(event, context, owner)
  }

  private handleHeartbeatTimeout(
    lane: Extract<KernelSocketLane, "event" | "inventory_event">,
    watchKey: string,
  ): void {
    if (!this.reconnectController.canRecoverLane(lane)) {
      this.heartbeatWatchdog.stop(watchKey)
      return
    }
    this.recoverEventLane(lane, "kernel heartbeat timeout", `relay_${lane}_heartbeat_timeout`, {
      timeoutMs: heartbeatWatchdogTimeoutMs(lane),
      watchKey,
    })
  }

  /**
   * The lane's heartbeat is shared by its subscriptions, so one subscription whose kernel task ended alone
   * leaves the lane looking alive: recover only that subscription on the open socket so live siblings
   * (such as `kernel_resources` while the device screen is locked) stay uninterrupted.
   */
  private handleSubscriptionEnded(
    lane: Extract<KernelSocketLane, "event" | "inventory_event">,
    subscription: KernelSubscriptionState,
  ): void {
    if (!this.socketLifecycle.isOpen(lane) || !this.reconnectController.canRecoverLane(lane)) return
    this.logTransport("warn", "relay_event_subscription_ended", {
      sessionId: subscription.sessionId,
      attachmentId: subscription.attachmentId,
      scope: subscription.scope,
      lane,
      target: this.safeRelayTarget(),
    })
    this.reconnectController.handleSubscriptionEnded({
      lane,
      subscription,
      message: "kernel subscription ended",
      recoverable: true,
      diagnostic: { code: 4000, reason: "kernel subscription ended", wasClean: false },
    })
    if (!this.hasBoundSubscriptionOnLane(lane)) {
      this.heartbeatWatchdog.stopLane(lane)
    }
  }

  private hasBoundSubscriptionOnLane(lane: EventLane): boolean {
    const values = this.subscriptionController.directory.values()
    for (let i = 0; i < values.length; i++) {
      const subscription = values[i]!
      if (subscriptionSocketLane(subscription) === lane && subscription.relayKeypair !== null) return true
    }
    return false
  }

  private recoverEventLane(
    lane: Extract<KernelSocketLane, "event" | "inventory_event">,
    message: string,
    logEvent: string,
    fields: Record<string, unknown>,
    subscriptionEnded = false,
  ): void {
    this.heartbeatWatchdog.stopLane(lane)
    // A normal socket close may race a watchdog callback. The close handler
    // has already entered reconnect in that case, so do not synthesize a
    // second transport_closed transition for the same disconnected lane.
    if (!this.socketLifecycle.isOpen(lane)) {
      return
    }
    this.logTransport("warn", logEvent, { ...fields, lane, target: this.safeRelayTarget() })
    // Drop the (likely half-open) event socket and drive the standard
    // close -> reconnect -> resume flow. close() pre-clears the connection
    // generation so its own onclose does not re-enter, so schedule the
    // reconnect explicitly here.
    void this.socketLifecycle.close(lane)
    // Its requests were written to the dead socket: they end now, as on any close.
    this.rejectPending(message, lane)
    this.reconnectController.handleEventSocketClosed({
      lane,
      message,
      recoverable: true,
      pendingRequestCount: this.pendingCount(lane),
      diagnostic: { code: 4000, reason: message, wasClean: false },
    }, { subscriptionEnded })
  }

  private requireRelayTarget(): RelayTarget {
    return this.bootstrapState.requireRelayTarget()
  }

  private pendingCount(lane?: KernelSocketLane): number {
    return this.pendingRequests.count(lane)
  }

  private safeRelayTarget(): RelayTarget {
    return this.bootstrapState.safeRelayTarget()
  }

  private assertCurrentAuthenticationGeneration(
    generation: BrowserAuthenticationGeneration,
  ): void {
    if (generation !== this.authenticationGeneration.current()) {
      throw new Error(staleBrowserAuthenticationGenerationMessage)
    }
  }

  private logTransport(requestedLevel: "debug" | "info" | "warn", event: string, fields: Record<string, unknown>): void {
    const level = transportLogLevel(requestedLevel, fields)
    if (level === "debug" && !kernelTransportTraceEnabled()) return
    if (level === "warn" && !this.transportWarnings.admit(event)) return
    const logger = console[level] ?? console.log
    logger.call(console, `[chariox:kernel-transport] ${event} client=${this.clientId}`, {
      relayUrl: this.redactedRelayUrl(),
      ...fields,
    })
  }

  private redactedRelayUrl(): string {
    return this.bootstrapState.redactedRelayUrl()
  }

}

// Returning from a background tab or network blip after missing a 5 s kernel heartbeat checks the inventory lane within 1 s instead of waiting 30 s.
const inventoryLaneWakeStaleMs = 6_000
const inventoryLaneWakeCheckMs = 1_000

/** The Network Information API (Chrome); its `change` event fires when the connection type or quality changes. */
function networkConnection(): Pick<EventTarget, "addEventListener" | "removeEventListener"> | undefined {
  return (globalThis.navigator as { connection?: EventTarget } | undefined)?.connection
}

function isKernelRequestTimeout(error: unknown): boolean {
  return error instanceof Error && error.message === "kernel request timed out"
}

function deviceLockStateFromResourceEvent(event: KernelEvent): "locked_enforced" | "unlocked" | null {
  if (event.event !== "kernel_resource_changed" || event.resource !== "device_area") return null
  const body = event.body as {
    readonly snapshot?: {
      readonly data?: {
        readonly result?: {
          readonly op?: unknown
          readonly lock?: { readonly locked?: unknown; readonly enforced_for_client?: unknown }
        }
      }
    }
  } | undefined
  const result = body?.snapshot?.data?.result
  if (result?.op !== "lock" || typeof result.lock?.locked !== "boolean") return null
  if (!result.lock.locked) return "unlocked"
  return result.lock.enforced_for_client === true ? "locked_enforced" : null
}

function isUnsupportedCommandEnvelopeError(
  error: unknown,
  commandEnvelopeAttempted: boolean,
): error is BrowserKernelRequestError {
  return commandEnvelopeAttempted
    && error instanceof BrowserKernelRequestError
    && error.code === "invalid_request"
    && (
      /^invalid relay request payload:\s*unknown variant [`'"]command_id[`'"], expected one of\b/i.test(error.message)
      || /^invalid relay request payload:\s*invalid type: map, expected (?:a )?local daemon request variant\b/i.test(error.message)
    )
}

type EventLane = Extract<KernelSocketLane, "event" | "inventory_event">

type CommandEnvelopeAttempt = {
  readonly attempted: boolean
  readonly capabilityKey: string
}
