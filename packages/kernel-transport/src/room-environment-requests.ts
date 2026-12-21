// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
export const roomEnvironmentStateMinimumProtocolVersion = 269
export const roomEnvironmentEventsMinimumProtocolVersion = 275
export const roomEnvironmentInputTakeoverMinimumProtocolVersion = 272
export const roomEnvironmentInputReleaseMinimumProtocolVersion = 273
export const roomEnvironmentPointerClickMinimumProtocolVersion = 294
export const roomEnvironmentPointerDragMinimumProtocolVersion = 302
export const roomEnvironmentPointerScrollMinimumProtocolVersion = 302
export const roomEnvironmentKeyboardTextMinimumProtocolVersion = 302
export const roomEnvironmentKeyboardKeyMinimumProtocolVersion = 302
export const roomEnvironmentSliceBindingMinimumProtocolVersion = 282
export const roomEnvironmentResourceInventoryMinimumProtocolVersion = 330
/** Protocol 379: the Room browser bar (ordinary Tabs fullscreen unless shown). */
export const roomBrowserBarMinimumProtocolVersion = 379
export const appViewPanelChoiceMinimumProtocolVersion = 380

export type RoomEnvironmentLifecycle =
  | "stopped"
  | "starting"
  | "ready"
  | "degraded"
  | "saving"
  | "restoring"
  | "stopping"
  | "failed"

export type RoomEnvironmentComponent = "browser_controller" | "browser" | "desktop" | "streamer"

export type RoomEnvironmentComponentHealthState = "starting" | "ready" | "degraded" | "unavailable"

export type RoomEnvironmentActorKind = "human" | "agent"

export type RoomEnvironmentActorPresence = "present" | "away" | "disconnected"

export type RoomEnvironmentActorColor =
  | "blue"
  | "cyan"
  | "green"
  | "amber"
  | "orange"
  | "rose"
  | "violet"
  | "slate"

export type RoomEnvironmentMode = "browser" | "computer"

export type RoomEnvironmentActionState = "queued" | "running" | "completed" | "failed" | "cancelled"

export type RoomEnvironmentInputTarget =
  | { readonly kind: "desktop" }
  | { readonly kind: "browser_tab"; readonly id: string }

export type RoomEnvironmentPointerButton = "left" | "middle" | "right"

export type RoomEnvironmentPointerClickAction = {
  readonly kind: "pointer_click"
  readonly x: number
  readonly y: number
  readonly button: RoomEnvironmentPointerButton
  readonly click_count: 1 | 2
}

export type RoomEnvironmentPointerDragAction = {
  readonly kind: "pointer_drag"
  readonly from_x: number
  readonly from_y: number
  readonly to_x: number
  readonly to_y: number
  readonly button: RoomEnvironmentPointerButton
}

export type RoomEnvironmentPointerScrollAction = {
  readonly kind: "pointer_scroll"
  readonly x: number
  readonly y: number
  readonly horizontal_steps: number
  readonly vertical_steps: number
}

export type RoomEnvironmentKeyboardTextAction = {
  readonly kind: "keyboard_text"
  readonly text: string
}

export type RoomEnvironmentKeyboardKeyAction = {
  readonly kind: "keyboard_key"
  readonly key: string
  readonly repeat: number
}

export type RoomEnvironmentHumanAction =
  | RoomEnvironmentPointerClickAction
  | RoomEnvironmentPointerDragAction
  | RoomEnvironmentPointerScrollAction
  | RoomEnvironmentKeyboardTextAction
  | RoomEnvironmentKeyboardKeyAction

export type RequestRoomEnvironmentInputTakeoverRequest = {
  readonly RequestRoomEnvironmentInputTakeover: {
    readonly session_id: string
    readonly target: RoomEnvironmentInputTarget
  }
}

export type ReleaseRoomEnvironmentInputRequest = {
  readonly ReleaseRoomEnvironmentInput: {
    readonly session_id: string
    readonly target: RoomEnvironmentInputTarget
  }
}

export type SubmitRoomEnvironmentActionRequest = {
  readonly SubmitRoomEnvironmentAction: {
    readonly session_id: string
    readonly runtime_generation: number
    readonly viewport_revision: number
    readonly idempotency_key: string
    readonly action: RoomEnvironmentHumanAction
  }
}

export type RoomEnvironmentTakeoverOutcome =
  | { readonly state: "granted" }
  | { readonly state: "cancellation_required"; readonly action_ids: readonly string[] }

export type RoomEnvironmentTakeoverUpdatedResponse = {
  readonly RoomEnvironmentTakeoverUpdated: {
    readonly outcome: RoomEnvironmentTakeoverOutcome
    readonly environment: RoomEnvironmentSnapshot
  }
}

export type RoomEnvironmentInputReleasedResponse = {
  readonly RoomEnvironmentInputReleased: {
    readonly environment: RoomEnvironmentSnapshot
  }
}

export type RoomEnvironmentActionSubmittedResponse = {
  readonly RoomEnvironmentActionSubmitted: {
    readonly action_id: string
    readonly environment: RoomEnvironmentSnapshot
  }
}

export type ParsedRoomEnvironmentTakeoverResponse = {
  readonly outcome: RoomEnvironmentTakeoverOutcome
  readonly environment: RoomEnvironmentSnapshot
}

export type ParsedRoomEnvironmentActionSubmittedResponse = {
  readonly actionId: string
  readonly environment: RoomEnvironmentSnapshot
}

export type RoomEnvironmentActionOutcome =
  | { readonly status: "completed" }
  | { readonly status: "failed"; readonly code: "controller_failure" | "process_lost" }
  | {
      readonly status: "cancelled"
      readonly reason: "requested" | "human_takeover" | "controller_cancellation"
    }

export type RoomEnvironmentActionArguments = {
  readonly kind: string
  readonly [key: string]: unknown
}

export type RoomEnvironmentResponseFence = {
  readonly expectedEnvironmentId?: string
  readonly expectedRuntimeGeneration?: number
  readonly expectedViewportRevision?: number
}

export type RoomEnvironmentComponentHealth = {
  readonly component: RoomEnvironmentComponent
  readonly state: RoomEnvironmentComponentHealthState
  readonly diagnostic_code: string | null
}

export type RoomEnvironmentViewport = {
  readonly css_width: number
  readonly css_height: number
  readonly device_scale_factor: number
  readonly desktop_pixel_width: number
  readonly desktop_pixel_height: number
  readonly revision: number
  readonly last_actor_id: string | null
}

export type RoomEnvironmentActor = {
  readonly actor_id: string
  readonly kind: RoomEnvironmentActorKind
  readonly display_label: string
  readonly presence: RoomEnvironmentActorPresence
  readonly presentation_color: RoomEnvironmentActorColor
}

export type RoomEnvironmentPointer = {
  readonly actor_id: string
  readonly x: number
  readonly y: number
  readonly viewport_revision: number
}

export type RoomEnvironmentTab = {
  readonly tab_id: string
  readonly url: string
  readonly title: string
  readonly document_revision: number
  readonly focused: boolean
  /** An App view Tab (protocol 351); absent on every other Tab. */
  readonly app?: RoomEnvironmentTabApp
}

export type AppViewPanelPlacement = "right" | "bottom"

/**
 * Desktop pixels where the terminal draws `agent_id`'s private conversation.
 * Minimized, it is a bar across the bottom of the desktop (protocol 380).
 */
export type RoomEnvironmentAppPanel = {
  readonly x: number
  readonly y: number
  readonly width: number
  readonly height: number
  readonly agent_id: string | null
  readonly placement: AppViewPanelPlacement
  readonly minimized: boolean
}

/** The user's panel choice for one App's views in a session; it wins over the App's. */
export type SetAppViewPanelRequest = {
  readonly SetAppViewPanel: {
    readonly session_id: string
    readonly installation_id: string
    readonly placement?: AppViewPanelPlacement
    readonly minimized?: boolean
  }
}

export type RoomEnvironmentTabApp = {
  readonly installation_id: string
  readonly panel?: RoomEnvironmentAppPanel
}

export type RoomEnvironmentAction = {
  readonly action_id: string
  readonly sequence: number
  readonly idempotency_key: string | null
  readonly actor_id: string
  readonly runtime_generation: number
  readonly mode: RoomEnvironmentMode
  readonly kind: string
  readonly arguments?: RoomEnvironmentActionArguments | null
  readonly targets: readonly RoomEnvironmentInputTarget[]
  readonly state: RoomEnvironmentActionState
  readonly cancellation_requested: boolean
  readonly submitted_at_ms: number
  readonly started_at_ms: number | null
  readonly finished_at_ms: number | null
  readonly outcome: RoomEnvironmentActionOutcome | null
}

export type RoomEnvironmentInputOwnership = {
  readonly target: RoomEnvironmentInputTarget
  readonly actor_id: string
}

export type RoomEnvironmentPendingInputTakeover = {
  readonly target: RoomEnvironmentInputTarget
  readonly human_actor_id: string
  readonly blocking_action_ids: readonly string[]
}

export type RoomEnvironmentSnapshot = {
  readonly session_id: string
  readonly environment_id: string
  readonly runtime_generation: number
  readonly lifecycle: RoomEnvironmentLifecycle
  readonly health: readonly RoomEnvironmentComponentHealth[]
  readonly viewport: RoomEnvironmentViewport
  readonly actors: readonly RoomEnvironmentActor[]
  readonly pointers: readonly RoomEnvironmentPointer[]
  readonly tabs: readonly RoomEnvironmentTab[]
  readonly focused_tab_id: string | null
  readonly actions: readonly RoomEnvironmentAction[]
  readonly input_ownership: readonly RoomEnvironmentInputOwnership[]
  readonly pending_input_takeovers: readonly RoomEnvironmentPendingInputTakeover[]
  /** Protocol 379: ordinary Tabs show Chromium's tab strip and address bar. */
  readonly browser_bar_visible?: boolean
  readonly event_cursor: number
}

export type RoomEnvironmentIdentity = {
  readonly sessionId: string
  readonly environmentId: string
  readonly runtimeGeneration: number
  readonly sliceId: string
  readonly browserIds: readonly string[]
  readonly profileIds: readonly string[]
}

export type RoomEnvironmentEventKind =
  | { readonly LifecycleChanged: { readonly lifecycle: RoomEnvironmentLifecycle } }
  | "RuntimeInvalidated"
  | "HealthChanged"
  | "TabsChanged"
  | { readonly ViewportChanged: { readonly revision: number } }
  | "ActorsChanged"
  | "PointersChanged"
  | "InputOwnershipChanged"
  | {
      readonly ActionChanged: {
        readonly action_id: string
        readonly state: RoomEnvironmentActionState
        readonly cancellation_requested: boolean
        readonly submitted_at_ms: number
        readonly started_at_ms: number | null
        readonly finished_at_ms: number | null
        readonly outcome: RoomEnvironmentActionOutcome | null
      }
    }

export type RoomEnvironmentEvent = {
  readonly event_id: number
  readonly environment_id: string
  readonly runtime_generation: number
  readonly kind: RoomEnvironmentEventKind
}

export type RoomEnvironmentReplay =
  | {
      readonly Events: {
        readonly events: readonly RoomEnvironmentEvent[]
        readonly next_cursor: number
      }
    }
  | {
      readonly SnapshotRequired: {
        readonly snapshot: RoomEnvironmentSnapshot
      }
    }

export type GetRoomEnvironmentEventsRequest = {
  readonly GetRoomEnvironmentEvents: {
    readonly session_id: string
    readonly cursor: number
  }
}

export type RoomEnvironmentEventsResponse = {
  readonly RoomEnvironmentEvents: {
    readonly replay: RoomEnvironmentReplay
  }
}

export type ParsedRoomEnvironmentReplay =
  | {
      readonly kind: "events"
      readonly events: readonly RoomEnvironmentEvent[]
      readonly nextCursor: number
    }
  | {
      readonly kind: "snapshot"
      readonly snapshot: RoomEnvironmentSnapshot
    }

export type GetRoomEnvironmentStateRequest = {
  readonly GetRoomEnvironmentState: {
    readonly session_id: string
  }
}

export type GetRoomEnvironmentSliceRequest = {
  readonly GetRoomEnvironmentSlice: { readonly session_id: string }
}

export type GetRoomEnvironmentResourceInventoryRequest = {
  readonly GetRoomEnvironmentResourceInventory: {
    readonly session_id: string
    readonly slice_id: string
  }
}

export type RoomEnvironmentStateResponse = {
  readonly RoomEnvironmentState: {
    readonly environment: RoomEnvironmentSnapshot
  }
}

export function kernelSupportsRoomEnvironmentEvents(
  protocolVersion: number | null | undefined,
): boolean {
  return typeof protocolVersion === "number"
    && Number.isInteger(protocolVersion)
    && protocolVersion >= roomEnvironmentEventsMinimumProtocolVersion
}

export function kernelSupportsRoomEnvironmentState(
  protocolVersion: number | null | undefined,
): boolean {
  return typeof protocolVersion === "number"
    && Number.isInteger(protocolVersion)
    && protocolVersion >= roomEnvironmentStateMinimumProtocolVersion
}

export function kernelSupportsRoomEnvironmentInputTakeover(
  protocolVersion: number | null | undefined,
): boolean {
  return isProtocolAtLeast(protocolVersion, roomEnvironmentInputTakeoverMinimumProtocolVersion)
}

export function kernelSupportsRoomEnvironmentInputRelease(
  protocolVersion: number | null | undefined,
): boolean {
  return isProtocolAtLeast(protocolVersion, roomEnvironmentInputReleaseMinimumProtocolVersion)
}

export function kernelSupportsRoomEnvironmentPointerClick(
  protocolVersion: number | null | undefined,
): boolean {
  return isProtocolAtLeast(protocolVersion, roomEnvironmentPointerClickMinimumProtocolVersion)
}

export function kernelSupportsRoomEnvironmentPointerDrag(
  protocolVersion: number | null | undefined,
): boolean {
  return isProtocolAtLeast(protocolVersion, roomEnvironmentPointerDragMinimumProtocolVersion)
}

export function kernelSupportsRoomEnvironmentPointerScroll(
  protocolVersion: number | null | undefined,
): boolean {
  return isProtocolAtLeast(protocolVersion, roomEnvironmentPointerScrollMinimumProtocolVersion)
}

export function kernelSupportsRoomEnvironmentKeyboardText(
  protocolVersion: number | null | undefined,
): boolean {
  return isProtocolAtLeast(protocolVersion, roomEnvironmentKeyboardTextMinimumProtocolVersion)
}

export function kernelSupportsRoomEnvironmentKeyboardKey(
  protocolVersion: number | null | undefined,
): boolean {
  return isProtocolAtLeast(protocolVersion, roomEnvironmentKeyboardKeyMinimumProtocolVersion)
}

export function isValidRoomEnvironmentKeyboardKey(value: string): boolean {
  if (typeof value !== "string" || value.length === 0 || value.startsWith("-")) return false
  const bytes = new TextEncoder().encode(value)
  return bytes.length <= 128 && [...bytes].every((byte) => byte >= 0x21 && byte <= 0x7e)
}

export function getRoomEnvironmentStateRequest(
  sessionId: string,
  protocolVersion: number | null | undefined,
): GetRoomEnvironmentStateRequest {
  if (!kernelSupportsRoomEnvironmentState(protocolVersion)) {
    throw new Error(
      `Room Environment state requires machine protocol ${roomEnvironmentStateMinimumProtocolVersion} or newer`,
    )
  }
  const normalizedSessionId = sessionId.trim()
  if (!normalizedSessionId) {
    throw new Error("Room Environment state requires a session id")
  }
  return {
    GetRoomEnvironmentState: {
      session_id: normalizedSessionId,
    },
  }
}

export function getRoomEnvironmentSliceRequest(
  sessionId: string,
  protocolVersion: number | null | undefined,
): GetRoomEnvironmentSliceRequest {
  requireProtocol(
    isProtocolAtLeast(protocolVersion, roomEnvironmentSliceBindingMinimumProtocolVersion),
    roomEnvironmentSliceBindingMinimumProtocolVersion,
    "Room Environment slice binding",
  )
  return { GetRoomEnvironmentSlice: { session_id: normalizedSession(sessionId, "Room Environment slice binding") } }
}

export function getRoomEnvironmentResourceInventoryRequest(
  sessionId: string,
  sliceId: string,
  protocolVersion: number | null | undefined,
): GetRoomEnvironmentResourceInventoryRequest {
  requireProtocol(
    isProtocolAtLeast(protocolVersion, roomEnvironmentResourceInventoryMinimumProtocolVersion),
    roomEnvironmentResourceInventoryMinimumProtocolVersion,
    "Room Environment resource inventory",
  )
  if (!sliceId.trim()) throw new Error("Room Environment resource inventory requires a slice id")
  return {
    GetRoomEnvironmentResourceInventory: {
      session_id: normalizedSession(sessionId, "Room Environment resource inventory"),
      slice_id: sliceId.trim(),
    },
  }
}

export function getRoomEnvironmentEventsRequest(
  sessionId: string,
  cursor: number,
  protocolVersion: number | null | undefined,
): GetRoomEnvironmentEventsRequest {
  if (!kernelSupportsRoomEnvironmentEvents(protocolVersion)) {
    throw new Error(
      `Room Environment event replay requires machine protocol ${roomEnvironmentEventsMinimumProtocolVersion} or newer`,
    )
  }
  const normalizedSessionId = sessionId.trim()
  if (!normalizedSessionId) {
    throw new Error("Room Environment event replay requires a session id")
  }
  if (!Number.isSafeInteger(cursor) || cursor < 0) {
    throw new Error("Room Environment event replay requires a valid cursor")
  }
  return {
    GetRoomEnvironmentEvents: {
      session_id: normalizedSessionId,
      cursor,
    },
  }
}

export function kernelSupportsRoomBrowserBar(protocolVersion: number | null | undefined): boolean {
  return isProtocolAtLeast(protocolVersion, roomBrowserBarMinimumProtocolVersion)
}

/** Shows or hides the Room browser bar for every viewer of the Room. */
export function setRoomBrowserBarRequest(
  sessionId: string,
  visible: boolean,
  protocolVersion: number | null | undefined,
): { readonly SetRoomBrowserBar: { readonly session_id: string; readonly visible: boolean } } {
  requireProtocol(kernelSupportsRoomBrowserBar(protocolVersion), roomBrowserBarMinimumProtocolVersion, "Room browser bar")
  return {
    SetRoomBrowserBar: {
      session_id: normalizedSession(sessionId, "Room browser bar"),
      visible,
    },
  }
}

export function parseRoomEnvironmentUpdatedResponse(
  response: unknown,
  expectedSessionId: string,
): RoomEnvironmentSnapshot {
  const root = asRecord(response, "Room Environment update response")
  const payload = asRecord(root.RoomEnvironmentUpdated, "Room Environment update response")
  const environment = parseSnapshot(payload.environment)
  validateResponseSession(environment, expectedSessionId, "update")
  return environment
}

export const roomEnvironmentLifecycleMinimumProtocolVersion = 270

export type RoomEnvironmentStartViewport = {
  readonly css_width: number
  readonly css_height: number
  readonly device_scale_factor: number
  readonly desktop_pixel_width: number
  readonly desktop_pixel_height: number
}

/** Asks the kernel to create and start the Room's Environment, with its browser. */
export function startRoomEnvironmentRequest(
  sessionId: string,
  viewport: RoomEnvironmentStartViewport,
  protocolVersion: number | null | undefined,
): { readonly StartRoomEnvironment: { readonly session_id: string; readonly viewport: RoomEnvironmentStartViewport } } {
  requireProtocol(isProtocolAtLeast(protocolVersion, roomEnvironmentLifecycleMinimumProtocolVersion), roomEnvironmentLifecycleMinimumProtocolVersion, "Room Environment start")
  return { StartRoomEnvironment: { session_id: normalizedSession(sessionId, "Room Environment start"), viewport } }
}

export function requestRoomEnvironmentInputTakeoverRequest(
  sessionId: string,
  target: RoomEnvironmentInputTarget,
  protocolVersion: number | null | undefined,
): RequestRoomEnvironmentInputTakeoverRequest {
  requireProtocol(
    kernelSupportsRoomEnvironmentInputTakeover(protocolVersion),
    roomEnvironmentInputTakeoverMinimumProtocolVersion,
    "Room Environment input takeover",
  )
  const normalizedSessionId = normalizedSession(sessionId, "Room Environment input takeover")
  validateDesktopTarget(target, "Room Environment input takeover")
  return {
    RequestRoomEnvironmentInputTakeover: {
      session_id: normalizedSessionId,
      target,
    },
  }
}

export function releaseRoomEnvironmentInputRequest(
  sessionId: string,
  target: RoomEnvironmentInputTarget,
  protocolVersion: number | null | undefined,
): ReleaseRoomEnvironmentInputRequest {
  requireProtocol(
    kernelSupportsRoomEnvironmentInputRelease(protocolVersion),
    roomEnvironmentInputReleaseMinimumProtocolVersion,
    "Room Environment input release",
  )
  const normalizedSessionId = normalizedSession(sessionId, "Room Environment input release")
  validateDesktopTarget(target, "Room Environment input release")
  return {
    ReleaseRoomEnvironmentInput: {
      session_id: normalizedSessionId,
      target,
    },
  }
}

export function submitRoomEnvironmentActionRequest(
  sessionId: string,
  runtimeGeneration: number,
  viewportRevision: number,
  idempotencyKey: string,
  action: RoomEnvironmentHumanAction,
  protocolVersion: number | null | undefined,
): SubmitRoomEnvironmentActionRequest {
  const minimumProtocolVersion = action.kind === "pointer_click"
    ? roomEnvironmentPointerClickMinimumProtocolVersion
    : action.kind === "pointer_drag"
      ? roomEnvironmentPointerDragMinimumProtocolVersion
      : action.kind === "pointer_scroll"
        ? roomEnvironmentPointerScrollMinimumProtocolVersion
        : action.kind === "keyboard_text"
          ? roomEnvironmentKeyboardTextMinimumProtocolVersion
          : roomEnvironmentKeyboardKeyMinimumProtocolVersion
  requireProtocol(
    isProtocolAtLeast(protocolVersion, minimumProtocolVersion),
    minimumProtocolVersion,
    `Room Environment ${action.kind}`,
  )
  const normalizedSessionId = normalizedSession(sessionId, "Room Environment human action")
  if (!Number.isSafeInteger(runtimeGeneration) || runtimeGeneration < 0) {
    throw new Error("Room Environment human action requires a valid runtime generation")
  }
  if (!Number.isSafeInteger(viewportRevision) || viewportRevision < 0) {
    throw new Error("Room Environment human action requires a valid viewport revision")
  }
  if (typeof idempotencyKey !== "string" || !idempotencyKey.trim()) {
    throw new Error("Room Environment human action requires an idempotency key")
  }
  validateHumanAction(action)
  return {
    SubmitRoomEnvironmentAction: {
      session_id: normalizedSessionId,
      runtime_generation: runtimeGeneration,
      viewport_revision: viewportRevision,
      idempotency_key: idempotencyKey,
      action,
    },
  }
}

export function kernelSupportsAppViewPanelChoice(protocolVersion: number | null | undefined): boolean {
  return isProtocolAtLeast(protocolVersion, appViewPanelChoiceMinimumProtocolVersion)
}

export function setAppViewPanelRequest(
  sessionId: string,
  installationId: string,
  choice: { readonly placement?: AppViewPanelPlacement; readonly minimized?: boolean },
): SetAppViewPanelRequest {
  if (!installationId.trim()) throw new Error("App view panel choice requires an installation id")
  return {
    SetAppViewPanel: {
      session_id: normalizedSession(sessionId, "App view panel choice"),
      installation_id: installationId.trim(),
      ...(choice.placement === undefined ? {} : { placement: choice.placement }),
      ...(choice.minimized === undefined ? {} : { minimized: choice.minimized }),
    },
  }
}

export function parseRoomEnvironmentStateResponse(
  response: unknown,
  expectedSessionId: string,
  options: RoomEnvironmentResponseFence = {},
): RoomEnvironmentSnapshot {
  const root = asRecord(response, "Room Environment state response")
  const payload = asRecord(root.RoomEnvironmentState, "Room Environment state response")
  const environment = parseSnapshot(payload.environment)
  if (environment.session_id !== expectedSessionId) {
    throw new Error(
      `machine returned Room Environment state for session ${environment.session_id}, expected ${expectedSessionId}`,
    )
  }
  validateResponseFence(environment, options, "state")
  return environment
}

export function parseRoomEnvironmentSliceResponse(response: unknown, expectedSessionId: string): string | null {
  const root = asRecord(response, "Room Environment slice response")
  const payload = asRecord(root.RoomEnvironmentSlice, "Room Environment slice response")
  if (payload.binding === null) return null
  const binding = asRecord(payload.binding, "Room Environment slice binding")
  if (requiredString(binding, "session_id", "Room Environment slice binding") !== expectedSessionId) {
    throw new Error("Room Environment slice binding session does not match the selected Room")
  }
  return requiredString(binding, "slice_id", "Room Environment slice binding")
}

export function parseRoomEnvironmentResourceInventoryResponse(
  response: unknown,
  expectedSessionId: string,
  expectedEnvironmentId: string,
  expectedRuntimeGeneration: number,
  expectedSliceId: string,
): RoomEnvironmentIdentity {
  const root = asRecord(response, "Room Environment resource inventory response")
  const payload = asRecord(root.RoomEnvironmentResourceInventory, "Room Environment resource inventory response")
  const inventory = asRecord(payload.inventory, "Room Environment resource inventory")
  const sessionId = requiredString(inventory, "session_id", "Room Environment resource inventory")
  const environmentId = requiredString(inventory, "environment_id", "Room Environment resource inventory")
  const sliceId = requiredString(inventory, "slice_id", "Room Environment resource inventory")
  if (sessionId !== expectedSessionId || environmentId !== expectedEnvironmentId || sliceId !== expectedSliceId) {
    throw new Error("Room Environment resource inventory identity does not match the selected Room, environment, and slice")
  }
  if (!Number.isSafeInteger(expectedRuntimeGeneration) || expectedRuntimeGeneration < 0) {
    throw new Error("Room Environment resource inventory requires a valid runtime generation")
  }
  return {
    sessionId,
    environmentId,
    runtimeGeneration: expectedRuntimeGeneration,
    sliceId,
    browserIds: requiredStringArray(inventory, "browser_ids", "Room Environment resource inventory"),
    profileIds: requiredStringArray(inventory, "profile_ids", "Room Environment resource inventory"),
  }
}

export function parseRoomEnvironmentTakeoverResponse(
  response: unknown,
  expectedSessionId: string,
  options: RoomEnvironmentResponseFence = {},
): ParsedRoomEnvironmentTakeoverResponse {
  const root = asRecord(response, "Room Environment takeover response")
  const payload = asRecord(root.RoomEnvironmentTakeoverUpdated, "Room Environment takeover response")
  const environment = parseSnapshot(payload.environment)
  validateResponseSession(environment, expectedSessionId, "takeover")
  validateResponseFence(environment, options, "takeover")
  return {
    outcome: parseTakeoverOutcome(payload.outcome),
    environment,
  }
}

export function parseRoomEnvironmentReleaseResponse(
  response: unknown,
  expectedSessionId: string,
  options: RoomEnvironmentResponseFence = {},
): RoomEnvironmentSnapshot {
  const root = asRecord(response, "Room Environment release response")
  const payload = asRecord(root.RoomEnvironmentInputReleased, "Room Environment release response")
  const environment = parseSnapshot(payload.environment)
  validateResponseSession(environment, expectedSessionId, "release")
  validateResponseFence(environment, options, "release")
  return environment
}

export function parseRoomEnvironmentActionSubmittedResponse(
  response: unknown,
  expectedSessionId: string,
  expectedRuntimeGeneration: number,
  expectedViewportRevision: number,
  expectedEnvironmentId?: string,
): ParsedRoomEnvironmentActionSubmittedResponse {
  const root = asRecord(response, "Room Environment action response")
  const payload = asRecord(root.RoomEnvironmentActionSubmitted, "Room Environment action response")
  const actionId = requiredString(payload, "action_id", "Room Environment action response")
  const environment = parseSnapshot(payload.environment)
  validateResponseSession(environment, expectedSessionId, "action")
  validateResponseFence(environment, {
    expectedEnvironmentId,
    expectedRuntimeGeneration,
    expectedViewportRevision,
  }, "action")
  return { actionId, environment }
}

export function parseRoomEnvironmentEventsResponse(
  response: unknown,
  expectedSessionId: string,
  options: {
    readonly expectedEnvironmentId?: string
    readonly expectedRuntimeGeneration?: number
    readonly expectedCursor?: number
    readonly expectedViewportRevision?: number
  } = {},
): ParsedRoomEnvironmentReplay {
  const root = asRecord(response, "Room Environment event response")
  const payload = asRecord(root.RoomEnvironmentEvents, "Room Environment event response")
  const replay = asRecord(payload.replay, "Room Environment replay")
  if (Object.prototype.hasOwnProperty.call(replay, "SnapshotRequired")) {
    const snapshotPayload = asRecord(replay.SnapshotRequired, "Room Environment snapshot fallback")
    const snapshot = parseSnapshot(snapshotPayload.snapshot)
    validateReplaySnapshot(snapshot, expectedSessionId, options)
    return { kind: "snapshot", snapshot }
  }
  if (!Object.prototype.hasOwnProperty.call(replay, "Events")) {
    throw new Error("Room Environment replay has an unknown variant")
  }
  const eventsPayload = asRecord(replay.Events, "Room Environment event batch")
  const expectedCursor = options.expectedCursor ?? 0
  if (!Number.isSafeInteger(expectedCursor) || expectedCursor < 0) {
    throw new Error("Room Environment replay has an invalid expected cursor")
  }
  const events = requiredArray(eventsPayload, "events", parseEvent)
  const nextCursor = requiredInteger(eventsPayload, "next_cursor", "Room Environment event batch")
  if (nextCursor < expectedCursor) {
    throw new Error("Room Environment replay cursor moved backwards")
  }
  let previousEventId = expectedCursor
  for (const event of events) {
    if (event.event_id <= expectedCursor || event.event_id <= previousEventId) {
      throw new Error("Room Environment replay event order is stale or invalid")
    }
    if (event.event_id > nextCursor) {
      throw new Error("Room Environment replay event exceeds its next cursor")
    }
    if (event.environment_id !== options.expectedEnvironmentId && options.expectedEnvironmentId !== undefined) {
      throw new Error("Room Environment replay environment does not match the selected snapshot")
    }
    if (event.runtime_generation !== options.expectedRuntimeGeneration && options.expectedRuntimeGeneration !== undefined) {
      throw new Error("Room Environment replay runtime generation is stale")
    }
    previousEventId = event.event_id
  }
  if (events.length === 0 && nextCursor !== expectedCursor) {
    throw new Error("Room Environment replay advanced without events")
  }
  return { kind: "events", events, nextCursor }
}

function validateReplaySnapshot(
  snapshot: RoomEnvironmentSnapshot,
  expectedSessionId: string,
  options: {
    readonly expectedEnvironmentId?: string
    readonly expectedRuntimeGeneration?: number
    readonly expectedViewportRevision?: number
  },
): void {
  if (snapshot.session_id !== expectedSessionId) {
    throw new Error(
      `machine returned Room Environment state for session ${snapshot.session_id}, expected ${expectedSessionId}`,
    )
  }
  if (
    options.expectedEnvironmentId !== undefined
    && snapshot.environment_id !== options.expectedEnvironmentId
  ) {
    throw new Error("Room Environment replay snapshot does not match the selected environment")
  }
  if (
    options.expectedRuntimeGeneration !== undefined
    && snapshot.runtime_generation < options.expectedRuntimeGeneration
  ) {
    throw new Error("Room Environment replay snapshot is from an older runtime generation")
  }
  validateResponseFence(snapshot, {
    expectedEnvironmentId: options.expectedEnvironmentId,
    expectedRuntimeGeneration: options.expectedRuntimeGeneration,
    expectedViewportRevision: options.expectedViewportRevision,
  }, "replay snapshot")
}

function isProtocolAtLeast(
  protocolVersion: number | null | undefined,
  minimumProtocolVersion: number,
): boolean {
  return typeof protocolVersion === "number"
    && Number.isInteger(protocolVersion)
    && protocolVersion >= minimumProtocolVersion
}

function requireProtocol(
  supported: boolean,
  minimumProtocolVersion: number,
  label: string,
): void {
  if (!supported) {
    throw new Error(`${label} requires machine protocol ${minimumProtocolVersion} or newer`)
  }
}

function normalizedSession(sessionId: string, label: string): string {
  const normalized = sessionId.trim()
  if (!normalized) throw new Error(`${label} requires a session id`)
  return normalized
}

function validateDesktopTarget(target: RoomEnvironmentInputTarget, label: string): void {
  if (target.kind !== "desktop") {
    throw new Error(`${label} currently supports the desktop target only`)
  }
}

function validateHumanAction(action: RoomEnvironmentHumanAction): void {
  if (action.kind === "pointer_click") {
    if (!Number.isSafeInteger(action.x) || action.x < 0) {
      throw new Error("Room Environment pointer click requires a valid x coordinate")
    }
    if (!Number.isSafeInteger(action.y) || action.y < 0) {
      throw new Error("Room Environment pointer click requires a valid y coordinate")
    }
    if (action.button !== "left" && action.button !== "middle" && action.button !== "right") {
      throw new Error("Room Environment pointer click has an invalid button")
    }
    if (action.click_count !== 1 && action.click_count !== 2) {
      throw new Error("Room Environment pointer click has an invalid click count")
    }
    return
  }
  if (action.kind === "pointer_scroll") {
    if (!Number.isSafeInteger(action.x) || action.x < 0) {
      throw new Error("Room Environment pointer scroll requires a valid x coordinate")
    }
    if (!Number.isSafeInteger(action.y) || action.y < 0) {
      throw new Error("Room Environment pointer scroll requires a valid y coordinate")
    }
    if (
      !Number.isSafeInteger(action.horizontal_steps)
      || action.horizontal_steps < -120
      || action.horizontal_steps > 120
      || !Number.isSafeInteger(action.vertical_steps)
      || action.vertical_steps < -120
      || action.vertical_steps > 120
      || (action.horizontal_steps === 0 && action.vertical_steps === 0)
    ) {
      throw new Error("Room Environment pointer scroll requires a nonzero axis bounded to 120 steps")
    }
    return
  }
  if (action.kind === "pointer_drag") {
    if (
      !Number.isSafeInteger(action.from_x) || action.from_x < 0
      || !Number.isSafeInteger(action.from_y) || action.from_y < 0
      || !Number.isSafeInteger(action.to_x) || action.to_x < 0
      || !Number.isSafeInteger(action.to_y) || action.to_y < 0
    ) {
      throw new Error("Room Environment pointer drag requires valid coordinates")
    }
    if (action.button !== "left" && action.button !== "middle" && action.button !== "right") {
      throw new Error("Room Environment pointer drag has an invalid button")
    }
    return
  }
  if (action.kind === "keyboard_text") {
    if (typeof action.text !== "string" || action.text.length === 0) {
      throw new Error("Room Environment keyboard text requires nonempty UTF-8 text")
    }
    if (new TextEncoder().encode(action.text).byteLength > 64 * 1024) {
      throw new Error("Room Environment keyboard text is limited to 64 KiB")
    }
    return
  }
  if (!isValidRoomEnvironmentKeyboardKey(action.key)) {
    throw new Error("Room Environment keyboard key requires nonempty ASCII graphic input of at most 128 bytes and may not start with '-'")
  }
  if (!Number.isSafeInteger(action.repeat) || action.repeat < 1 || action.repeat > 32) {
    throw new Error("Room Environment keyboard key repeat must be between 1 and 32")
  }
}

export { validateHumanAction as validateRoomEnvironmentHumanAction }

function validateResponseSession(
  environment: RoomEnvironmentSnapshot,
  expectedSessionId: string,
  operation: string,
): void {
  if (environment.session_id !== expectedSessionId) {
    throw new Error(
      `machine returned Room Environment ${operation} for session ${environment.session_id}, expected ${expectedSessionId}`,
    )
  }
}

function validateResponseFence(
  environment: RoomEnvironmentSnapshot,
  options: RoomEnvironmentResponseFence,
  operation: string,
): void {
  if (
    options.expectedEnvironmentId !== undefined
    && environment.environment_id !== options.expectedEnvironmentId
  ) {
    throw new Error(`Room Environment ${operation} response does not match the selected environment`)
  }
  if (
    options.expectedRuntimeGeneration !== undefined
    && environment.runtime_generation < options.expectedRuntimeGeneration
  ) {
    throw new Error(`Room Environment ${operation} response is from an older runtime generation`)
  }
  if (
    options.expectedRuntimeGeneration !== undefined
    && options.expectedViewportRevision !== undefined
    && environment.runtime_generation === options.expectedRuntimeGeneration
    && environment.viewport.revision < options.expectedViewportRevision
  ) {
    throw new Error(`Room Environment ${operation} response is from an older viewport revision`)
  }
}

function parseTakeoverOutcome(value: unknown): RoomEnvironmentTakeoverOutcome {
  const record = asRecord(value, "Room Environment takeover outcome")
  const state = requiredString(record, "state", "Room Environment takeover outcome")
  if (state === "granted") return { state }
  if (state === "cancellation_required") {
    return {
      state,
      action_ids: requiredStringArray(record, "action_ids", "Room Environment takeover outcome"),
    }
  }
  throw new Error(`Room Environment takeover outcome has unknown state ${state}`)
}

function parseEvent(value: unknown): RoomEnvironmentEvent {
  const record = asRecord(value, "Room Environment event")
  return {
    event_id: positiveInteger(record, "event_id", "Room Environment event"),
    environment_id: requiredString(record, "environment_id", "Room Environment event"),
    runtime_generation: requiredInteger(record, "runtime_generation", "Room Environment event"),
    kind: parseEventKind(record.kind),
  }
}

function parseEventKind(value: unknown): RoomEnvironmentEventKind {
  if (value === "RuntimeInvalidated" || value === "HealthChanged" || value === "TabsChanged"
    || value === "ActorsChanged" || value === "PointersChanged" || value === "InputOwnershipChanged") {
    return value
  }
  const record = asRecord(value, "Room Environment event kind")
  if (Object.prototype.hasOwnProperty.call(record, "LifecycleChanged")) {
    const payload = asRecord(record.LifecycleChanged, "Room Environment lifecycle event")
    return {
      LifecycleChanged: {
        lifecycle: requiredEnum(payload, "lifecycle", roomEnvironmentLifecycles, "Room Environment lifecycle event"),
      },
    }
  }
  if (Object.prototype.hasOwnProperty.call(record, "ViewportChanged")) {
    const payload = asRecord(record.ViewportChanged, "Room Environment viewport event")
    return {
      ViewportChanged: {
        revision: requiredInteger(payload, "revision", "Room Environment viewport event"),
      },
    }
  }
  if (Object.prototype.hasOwnProperty.call(record, "ActionChanged")) {
    const payload = asRecord(record.ActionChanged, "Room Environment action event")
    return {
      ActionChanged: {
        action_id: requiredString(payload, "action_id", "Room Environment action event"),
        state: requiredEnum(payload, "state", roomEnvironmentActionStates, "Room Environment action event"),
        cancellation_requested: optionalBoolean(payload.cancellation_requested, false),
        submitted_at_ms: optionalInteger(payload.submitted_at_ms, 0),
        started_at_ms: nullableInteger(payload.started_at_ms, "started_at_ms"),
        finished_at_ms: nullableInteger(payload.finished_at_ms, "finished_at_ms"),
        outcome: parseOutcome(payload.outcome),
      },
    }
  }
  throw new Error("Room Environment event kind is unknown")
}

function parseSnapshot(value: unknown): RoomEnvironmentSnapshot {
  const record = asRecord(value, "Room Environment snapshot")
  return {
    session_id: requiredString(record, "session_id", "Room Environment snapshot"),
    environment_id: requiredString(record, "environment_id", "Room Environment snapshot"),
    runtime_generation: requiredInteger(record, "runtime_generation", "Room Environment snapshot"),
    lifecycle: requiredEnum(record, "lifecycle", roomEnvironmentLifecycles, "Room Environment snapshot"),
    health: requiredArray(record, "health", parseHealth),
    viewport: parseViewport(record.viewport),
    actors: requiredArray(record, "actors", parseActor),
    pointers: optionalArray(record.pointers, parsePointer),
    tabs: requiredArray(record, "tabs", parseTab),
    focused_tab_id: nullableString(record.focused_tab_id, "focused_tab_id"),
    actions: requiredArray(record, "actions", parseAction),
    input_ownership: requiredArray(record, "input_ownership", parseInputOwnership),
    pending_input_takeovers: optionalArray(record.pending_input_takeovers, parsePendingTakeover),
    browser_bar_visible: optionalFlag(record.browser_bar_visible, "browser_bar_visible"),
    event_cursor: requiredInteger(record, "event_cursor", "Room Environment snapshot"),
  }
}

function parseHealth(value: unknown): RoomEnvironmentComponentHealth {
  const record = asRecord(value, "Room Environment health")
  return {
    component: requiredEnum(record, "component", roomEnvironmentComponents, "Room Environment health"),
    state: requiredEnum(record, "state", roomEnvironmentHealthStates, "Room Environment health"),
    diagnostic_code: nullableString(record.diagnostic_code, "diagnostic_code"),
  }
}

function parseViewport(value: unknown): RoomEnvironmentViewport {
  const record = asRecord(value, "Room Environment viewport")
  return {
    css_width: requiredInteger(record, "css_width", "Room Environment viewport"),
    css_height: requiredInteger(record, "css_height", "Room Environment viewport"),
    device_scale_factor: requiredInteger(record, "device_scale_factor", "Room Environment viewport"),
    desktop_pixel_width: requiredInteger(record, "desktop_pixel_width", "Room Environment viewport"),
    desktop_pixel_height: requiredInteger(record, "desktop_pixel_height", "Room Environment viewport"),
    revision: requiredInteger(record, "revision", "Room Environment viewport"),
    last_actor_id: nullableString(record.last_actor_id, "last_actor_id"),
  }
}

function parseActor(value: unknown): RoomEnvironmentActor {
  const record = asRecord(value, "Room Environment actor")
  return {
    actor_id: requiredString(record, "actor_id", "Room Environment actor"),
    kind: requiredEnum(record, "kind", roomEnvironmentActorKinds, "Room Environment actor"),
    display_label: requiredString(record, "display_label", "Room Environment actor"),
    presence: requiredEnum(record, "presence", roomEnvironmentActorPresences, "Room Environment actor"),
    presentation_color: optionalEnum(record.presentation_color, roomEnvironmentActorColors, "slate"),
  }
}

function parsePointer(value: unknown): RoomEnvironmentPointer {
  const record = asRecord(value, "Room Environment pointer")
  return {
    actor_id: requiredString(record, "actor_id", "Room Environment pointer"),
    x: requiredInteger(record, "x", "Room Environment pointer"),
    y: requiredInteger(record, "y", "Room Environment pointer"),
    viewport_revision: requiredInteger(record, "viewport_revision", "Room Environment pointer"),
  }
}

function parseTab(value: unknown): RoomEnvironmentTab {
  const record = asRecord(value, "Room Environment tab")
  return {
    tab_id: requiredString(record, "tab_id", "Room Environment tab"),
    // Both empty while a Tab starts or reloads its first document.
    url: stringField(record, "url", "Room Environment tab"),
    title: stringField(record, "title", "Room Environment tab"),
    document_revision: requiredInteger(record, "document_revision", "Room Environment tab"),
    focused: requiredBoolean(record, "focused", "Room Environment tab"),
    ...(record.app === undefined ? {} : { app: parseTabApp(record.app) }),
  }
}

function parseTabApp(value: unknown): RoomEnvironmentTabApp {
  const record = asRecord(value, "Room Environment App tab")
  const installation_id = requiredString(record, "installation_id", "Room Environment App tab")
  if (record.panel === undefined) return { installation_id }
  const panel = asRecord(record.panel, "Room Environment App panel")
  return {
    installation_id,
    panel: {
      x: requiredInteger(panel, "x", "Room Environment App panel"),
      y: requiredInteger(panel, "y", "Room Environment App panel"),
      width: requiredInteger(panel, "width", "Room Environment App panel"),
      height: requiredInteger(panel, "height", "Room Environment App panel"),
      agent_id: nullableString(panel.agent_id, "agent_id"),
      // Kernels before protocol 380 always draw an expanded right panel.
      placement: optionalEnum(panel.placement, appViewPanelPlacements, "right"),
      minimized: optionalBoolean(panel.minimized, false),
    },
  }
}

function parseAction(value: unknown): RoomEnvironmentAction {
  const record = asRecord(value, "Room Environment action")
  const kind = requiredString(record, "kind", "Room Environment action")
  return {
    action_id: requiredString(record, "action_id", "Room Environment action"),
    sequence: requiredInteger(record, "sequence", "Room Environment action"),
    idempotency_key: nullableString(record.idempotency_key, "idempotency_key"),
    actor_id: requiredString(record, "actor_id", "Room Environment action"),
    runtime_generation: requiredInteger(record, "runtime_generation", "Room Environment action"),
    mode: requiredEnum(record, "mode", roomEnvironmentModes, "Room Environment action"),
    kind,
    arguments: optionalArguments(record.arguments, kind),
    targets: requiredArray(record, "targets", parseTarget),
    state: requiredEnum(record, "state", roomEnvironmentActionStates, "Room Environment action"),
    cancellation_requested: optionalBoolean(record.cancellation_requested, false),
    submitted_at_ms: optionalInteger(record.submitted_at_ms, 0),
    started_at_ms: nullableInteger(record.started_at_ms, "started_at_ms"),
    finished_at_ms: nullableInteger(record.finished_at_ms, "finished_at_ms"),
    outcome: parseOutcome(record.outcome),
  }
}

function parseTarget(value: unknown): RoomEnvironmentInputTarget {
  const record = asRecord(value, "Room Environment action target")
  const kind = requiredString(record, "kind", "Room Environment action target")
  if (kind === "desktop") {
    return { kind: "desktop" }
  }
  if (kind === "browser_tab") {
    return { kind: "browser_tab", id: requiredString(record, "id", "Room Environment action target") }
  }
  throw new Error(`Room Environment action target has unknown kind ${kind}`)
}

function parseInputOwnership(value: unknown): RoomEnvironmentInputOwnership {
  const record = asRecord(value, "Room Environment input ownership")
  return {
    target: parseTarget(record.target),
    actor_id: requiredString(record, "actor_id", "Room Environment input ownership"),
  }
}

function parsePendingTakeover(value: unknown): RoomEnvironmentPendingInputTakeover {
  const record = asRecord(value, "Room Environment pending takeover")
  return {
    target: parseTarget(record.target),
    human_actor_id: requiredString(record, "human_actor_id", "Room Environment pending takeover"),
    blocking_action_ids: requiredStringArray(record, "blocking_action_ids", "Room Environment pending takeover"),
  }
}

function optionalArguments(value: unknown, actionKind: string): RoomEnvironmentActionArguments | null | undefined {
  if (value === undefined) return undefined
  if (value === null) return null
  const record = asRecord(value, "Room Environment action arguments")
  const kind = requiredString(record, "kind", "Room Environment action arguments")
  if (kind !== actionKind) {
    throw new Error("Room Environment action arguments kind does not match the action")
  }
  switch (kind) {
    case "pointer_click": {
      const clickCount = requiredInteger(record, "click_count", "Room Environment pointer click arguments")
      if (clickCount !== 1 && clickCount !== 2) {
        throw new Error("Room Environment pointer click arguments have an invalid click count")
      }
      return {
        kind,
        x: requiredInteger(record, "x", "Room Environment pointer click arguments"),
        y: requiredInteger(record, "y", "Room Environment pointer click arguments"),
        button: requiredEnum(record, "button", roomEnvironmentPointerButtons, "Room Environment pointer click arguments"),
        click_count: clickCount,
        viewport_revision: optionalViewportRevision(record.viewport_revision),
      }
    }
    case "pointer_move":
      return {
        kind,
        x: requiredInteger(record, "x", "Room Environment pointer move arguments"),
        y: requiredInteger(record, "y", "Room Environment pointer move arguments"),
        viewport_revision: optionalViewportRevision(record.viewport_revision),
      }
    case "pointer_drag":
      return {
        kind,
        from_x: requiredInteger(record, "from_x", "Room Environment pointer drag arguments"),
        from_y: requiredInteger(record, "from_y", "Room Environment pointer drag arguments"),
        to_x: requiredInteger(record, "to_x", "Room Environment pointer drag arguments"),
        to_y: requiredInteger(record, "to_y", "Room Environment pointer drag arguments"),
        button: requiredEnum(record, "button", roomEnvironmentPointerButtons, "Room Environment pointer drag arguments"),
        viewport_revision: optionalViewportRevision(record.viewport_revision),
      }
    case "pointer_scroll": {
      const horizontalSteps = requiredSignedInteger(record, "horizontal_steps", "Room Environment pointer scroll arguments")
      const verticalSteps = requiredSignedInteger(record, "vertical_steps", "Room Environment pointer scroll arguments")
      if (
        horizontalSteps < -120
        || horizontalSteps > 120
        || verticalSteps < -120
        || verticalSteps > 120
        || (horizontalSteps === 0 && verticalSteps === 0)
      ) {
        throw new Error("Room Environment pointer scroll arguments have invalid steps")
      }
      return {
        kind,
        x: requiredInteger(record, "x", "Room Environment pointer scroll arguments"),
        y: requiredInteger(record, "y", "Room Environment pointer scroll arguments"),
        horizontal_steps: horizontalSteps,
        vertical_steps: verticalSteps,
        viewport_revision: optionalViewportRevision(record.viewport_revision),
      }
    }
    case "keyboard_text":
      return {
        kind,
        utf8_byte_count: boundedCount(record, "utf8_byte_count", "Room Environment keyboard text arguments"),
        character_count: boundedCount(record, "character_count", "Room Environment keyboard text arguments"),
      }
    case "keyboard_key": {
      const repeat = requiredInteger(record, "repeat", "Room Environment keyboard key arguments")
      if (repeat < 1 || repeat > 32) {
        throw new Error("Room Environment keyboard key arguments have invalid repeat")
      }
      return { kind, repeat }
    }
    case "clipboard_write":
      return {
        kind,
        utf8_byte_count: boundedCount(record, "utf8_byte_count", "Room Environment clipboard arguments"),
        character_count: boundedCount(record, "character_count", "Room Environment clipboard arguments"),
      }
    default:
      // Unknown action arguments are intentionally projected without their payload.
      return { kind }
  }
}

function parseOutcome(value: unknown): RoomEnvironmentActionOutcome | null {
  if (value === undefined || value === null) return null
  const record = asRecord(value, "Room Environment action outcome")
  const status = requiredString(record, "status", "Room Environment action outcome")
  if (status === "completed") return { status }
  if (status === "failed") {
    const code = requiredString(record, "code", "Room Environment action outcome")
    if (code !== "controller_failure" && code !== "process_lost") {
      throw new Error(`Room Environment action outcome has unknown failure code ${code}`)
    }
    return { status, code }
  }
  if (status === "cancelled") {
    const reason = requiredString(record, "reason", "Room Environment action outcome")
    if (reason !== "requested" && reason !== "human_takeover" && reason !== "controller_cancellation") {
      throw new Error(`Room Environment action outcome has unknown cancellation reason ${reason}`)
    }
    return { status, reason }
  }
  throw new Error(`Room Environment action outcome has unknown status ${status}`)
}

function asRecord(value: unknown, label: string): Record<string, unknown> {
  if (!value || typeof value !== "object" || Array.isArray(value)) {
    throw new Error(`${label} is malformed`)
  }
  return value as Record<string, unknown>
}

function requiredString(record: Record<string, unknown>, field: string, label: string): string {
  const value = record[field]
  if (typeof value !== "string" || !value.trim()) {
    throw new Error(`${label} is missing ${field}`)
  }
  return value
}

function stringField(record: Record<string, unknown>, field: string, label: string): string {
  const value = record[field]
  if (typeof value !== "string") throw new Error(`${label} is missing ${field}`)
  return value
}

function nullableString(value: unknown, field: string): string | null {
  if (value === undefined || value === null) return null
  if (typeof value !== "string") throw new Error(`Room Environment field ${field} is malformed`)
  return value
}

function requiredInteger(record: Record<string, unknown>, field: string, label: string): number {
  const value = record[field]
  if (typeof value !== "number" || !Number.isSafeInteger(value) || value < 0) {
    throw new Error(`${label} is missing valid ${field}`)
  }
  return value
}

function requiredSignedInteger(record: Record<string, unknown>, field: string, label: string): number {
  const value = record[field]
  if (typeof value !== "number" || !Number.isSafeInteger(value)) {
    throw new Error(`${label} is missing valid ${field}`)
  }
  return value
}

function optionalViewportRevision(value: unknown): number | undefined {
  if (value === undefined || value === null) return undefined
  if (typeof value !== "number" || !Number.isSafeInteger(value) || value < 0) {
    throw new Error("Room Environment action viewport revision is malformed")
  }
  return value
}

function boundedCount(
  record: Record<string, unknown>,
  field: string,
  label: string,
): number {
  const value = requiredInteger(record, field, label)
  if (value > 64 * 1024) {
    throw new Error(`${label} has an excessive ${field}`)
  }
  return value
}

function positiveInteger(record: Record<string, unknown>, field: string, label: string): number {
  const value = requiredInteger(record, field, label)
  if (value === 0) throw new Error(`${label} is missing valid ${field}`)
  return value
}

function nullableInteger(value: unknown, field: string): number | null {
  if (value === undefined || value === null) return null
  if (typeof value !== "number" || !Number.isSafeInteger(value) || value < 0) {
    throw new Error(`Room Environment field ${field} is malformed`)
  }
  return value
}

function optionalInteger(value: unknown, fallback: number): number {
  if (value === undefined || value === null) return fallback
  if (typeof value !== "number" || !Number.isSafeInteger(value) || value < 0) {
    throw new Error("Room Environment action timestamp is malformed")
  }
  return value
}

function requiredBoolean(record: Record<string, unknown>, field: string, label: string): boolean {
  const value = record[field]
  if (typeof value !== "boolean") throw new Error(`${label} is missing valid ${field}`)
  return value
}

function optionalBoolean(value: unknown, fallback: boolean): boolean {
  if (value === undefined || value === null) return fallback
  if (typeof value !== "boolean") throw new Error("Room Environment action flag is malformed")
  return value
}

function requiredStringArray(record: Record<string, unknown>, field: string, label: string): readonly string[] {
  const value = record[field]
  if (!Array.isArray(value) || value.some((item) => typeof item !== "string" || !item.trim())) {
    throw new Error(`${label} is missing valid ${field}`)
  }
  return value
}

function requiredArray<T>(record: Record<string, unknown>, field: string, parse: (value: unknown) => T): readonly T[] {
  const value = record[field]
  if (!Array.isArray(value)) throw new Error(`Room Environment field ${field} is malformed`)
  return value.map(parse)
}

function optionalArray<T>(value: unknown, parse: (value: unknown) => T): readonly T[] {
  if (value === undefined || value === null) return []
  if (!Array.isArray(value)) throw new Error("Room Environment optional array is malformed")
  return value.map(parse)
}

function requiredEnum<T extends string>(
  record: Record<string, unknown>,
  field: string,
  values: readonly T[],
  label: string,
): T {
  const value = record[field]
  if (typeof value !== "string" || !values.includes(value as T)) {
    throw new Error(`${label} has unknown ${field}`)
  }
  return value as T
}

function optionalFlag(value: unknown, field: string): boolean {
  if (value === undefined || value === null) return false
  if (typeof value !== "boolean") throw new Error(`Room Environment ${field} is malformed`)
  return value
}

function optionalEnum<T extends string>(value: unknown, values: readonly T[], fallback: T): T {
  if (value === undefined || value === null) return fallback
  if (typeof value !== "string" || !values.includes(value as T)) {
    throw new Error("Room Environment enum is malformed")
  }
  return value as T
}

const appViewPanelPlacements = ["right", "bottom"] as const satisfies readonly AppViewPanelPlacement[]

const roomEnvironmentLifecycles = [
  "stopped", "starting", "ready", "degraded", "saving", "restoring", "stopping", "failed",
] as const satisfies readonly RoomEnvironmentLifecycle[]

const roomEnvironmentComponents = [
  "browser_controller", "browser", "desktop", "streamer",
] as const satisfies readonly RoomEnvironmentComponent[]

const roomEnvironmentHealthStates = [
  "starting", "ready", "degraded", "unavailable",
] as const satisfies readonly RoomEnvironmentComponentHealthState[]

const roomEnvironmentActorKinds = ["human", "agent"] as const satisfies readonly RoomEnvironmentActorKind[]
const roomEnvironmentActorPresences = ["present", "away", "disconnected"] as const satisfies readonly RoomEnvironmentActorPresence[]
const roomEnvironmentActorColors = [
  "blue", "cyan", "green", "amber", "orange", "rose", "violet", "slate",
] as const satisfies readonly RoomEnvironmentActorColor[]

const roomEnvironmentPointerButtons = ["left", "middle", "right"] as const
const roomEnvironmentModes = ["browser", "computer"] as const satisfies readonly RoomEnvironmentMode[]
const roomEnvironmentActionStates = [
  "queued", "running", "completed", "failed", "cancelled",
] as const satisfies readonly RoomEnvironmentActionState[]
