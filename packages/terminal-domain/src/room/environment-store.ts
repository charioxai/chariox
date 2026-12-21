// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import {
  kernelSupportsRoomEnvironmentInputRelease,
  kernelSupportsRoomEnvironmentInputTakeover,
  kernelSupportsRoomEnvironmentKeyboardKey,
  kernelSupportsRoomEnvironmentKeyboardText,
  isValidRoomEnvironmentKeyboardKey,
  kernelSupportsRoomEnvironmentPointerClick,
  kernelSupportsRoomEnvironmentPointerDrag,
  kernelSupportsRoomEnvironmentPointerScroll,
  kernelSupportsRoomEnvironmentEvents,
  kernelSupportsRoomEnvironmentState,
  parseRoomEnvironmentActionSubmittedResponse,
  parseRoomEnvironmentEventsResponse,
  parseRoomEnvironmentReleaseResponse,
  parseRoomEnvironmentTakeoverResponse,
  roomEnvironmentStateMinimumProtocolVersion,
  parseRoomEnvironmentStateResponse,
  validateRoomEnvironmentHumanAction,
  type RoomEnvironmentAction,
  type RoomEnvironmentActor,
  type RoomEnvironmentHumanAction,
  type RoomEnvironmentInputOwnership,
  type RoomEnvironmentInputTarget,
  type RoomEnvironmentMode,
  type RoomEnvironmentSnapshot,
  type RoomEnvironmentTab,
} from "@chariox/kernel-transport/room-environment-requests"

export const roomEnvironmentReplayRefreshIntervalMs = 5_000

export { isValidRoomEnvironmentKeyboardKey }

export type RoomEnvironmentViewStatus = "loading" | "ready" | "unsupported" | "unavailable" | "error"

export type RoomEnvironmentViewState = {
  readonly status: RoomEnvironmentViewStatus
  readonly message: string
  readonly sessionId: string | null
  readonly environment: RoomEnvironmentSnapshot | null
  readonly webAction?: RoomEnvironmentWebAction | null
}

export type RoomEnvironmentWebAction = {
  readonly actionId: string
  readonly actorId: string
  readonly sessionId: string
  readonly environmentId: string
  readonly runtimeGeneration: number
}

export type RoomEnvironmentControlKind = "takeover" | "release" | "action"

export type RoomEnvironmentControlStatus =
  | "idle"
  | "pending"
  | "unsupported"
  | "unavailable"
  | "not_owner"
  | "error"

export type RoomEnvironmentControlViewState = {
  readonly status: RoomEnvironmentControlStatus
  readonly message: string
  readonly sessionId: string | null
  readonly actorId: string | null
  readonly ownerActorId: string | null
  readonly owned: boolean
  readonly pendingKind: RoomEnvironmentControlKind | null
  readonly canTakeover: boolean
  readonly canRelease: boolean
  readonly canSubmitPointerClick: boolean
  readonly canSubmitPointerDrag: boolean
  readonly canSubmitPointerScroll: boolean
  readonly canSubmitKeyboardText: boolean
  readonly canSubmitKeyboardKey: boolean
}

export type RoomEnvironmentLoad = {
  readonly sessionId: string
  readonly sequence: number
  readonly expectedEnvironmentId?: string
  readonly expectedRuntimeGeneration?: number
  readonly expectedViewportRevision?: number
}

export type RoomEnvironmentReplayLoad = RoomEnvironmentLoad & {
  readonly cursor: number
  readonly environmentId: string
  readonly runtimeGeneration: number
}

export type RoomEnvironmentReplayResult =
  | { readonly kind: "complete" }
  | { readonly kind: "refresh"; readonly nextCursor: number }
  | { readonly kind: "snapshot" }

export type RoomEnvironmentControlLoad = RoomEnvironmentLoad & {
  readonly kind: RoomEnvironmentControlKind
  readonly actorId: string
  readonly runtimeGeneration: number
  readonly viewportRevision: number
  readonly idempotencyKey: string | null
}

type RoomEnvironmentRecord = {
  readonly sequence: number
  readonly loading: "snapshot" | "replay" | null
  readonly environment: RoomEnvironmentSnapshot | null
  readonly error: string | null
  readonly controlPending: RoomEnvironmentControlKind | null
  readonly controlError: string | null
}

export class RoomEnvironmentStore {
  private readonly recordsBySessionId = new Map<string, RoomEnvironmentRecord>()
  private readonly webActionsBySessionId = new Map<string, RoomEnvironmentWebAction>()

  stateFor(
    sessionId: string | null,
    protocolVersion: number | null | undefined,
    connected: boolean,
  ): RoomEnvironmentViewState {
    if (!sessionId) {
      return unavailableState(null, "Select a session to inspect its Room Environment.")
    }
    if (!connected) {
      // Retain the last observation for this Room; controlFor still refuses input.
      return {
        ...unavailableState(sessionId, "Room Environment state is unavailable while the machine is disconnected."),
        environment: this.recordsBySessionId.get(sessionId)?.environment ?? null,
      }
    }
    if (typeof protocolVersion !== "number") {
      return unavailableState(sessionId, "Room Environment state is unavailable until the machine protocol is known.")
    }
    if (!kernelSupportsRoomEnvironmentState(protocolVersion)) {
      return {
        status: "unsupported",
        message: `Room Environment state requires machine protocol ${roomEnvironmentStateMinimumProtocolVersion} or newer.`,
        sessionId,
        environment: null,
      }
    }
    const record = this.recordsBySessionId.get(sessionId)
    if (!record) {
      return {
        status: "loading",
        message: "Loading Room Environment state…",
        sessionId,
        environment: null,
      }
    }
    if (record.loading === "snapshot") {
      const webAction = this.webActionFor(sessionId, record.environment)
      return {
        status: "loading",
        message: "Refreshing Room Environment state…",
        sessionId,
        environment: record.environment,
        ...(webAction ? { webAction } : {}),
      }
    }
    if (record.error) {
      const webAction = this.webActionFor(sessionId, record.environment)
      return {
        status: "error",
        message: record.error,
        sessionId,
        environment: record.environment,
        ...(webAction ? { webAction } : {}),
      }
    }
    if (record.environment) {
      const webAction = this.webActionFor(sessionId, record.environment)
      return {
        status: "ready",
        message: "",
        sessionId,
        environment: record.environment,
        ...(webAction ? { webAction } : {}),
      }
    }
    return unavailableState(sessionId, "Room Environment state is unavailable.")
  }

  controlFor(
    sessionId: string | null,
    protocolVersion: number | null | undefined,
    connected: boolean,
    actorId: string | null | undefined,
  ): RoomEnvironmentControlViewState {
    const normalizedActorId = actorId?.trim() || null
    const base = {
      sessionId,
      actorId: normalizedActorId,
      ownerActorId: null as string | null,
      owned: false,
      pendingKind: null as RoomEnvironmentControlKind | null,
      canTakeover: false,
      canRelease: false,
      canSubmitPointerClick: false,
      canSubmitPointerDrag: false,
      canSubmitPointerScroll: false,
      canSubmitKeyboardText: false,
      canSubmitKeyboardKey: false,
    }
    if (!sessionId) {
      return { ...base, status: "unavailable", message: "Select a session to control its desktop." }
    }
    if (!connected) {
      return { ...base, status: "unavailable", message: "Desktop control is unavailable while the machine is disconnected." }
    }
    if (typeof protocolVersion !== "number") {
      return { ...base, status: "unavailable", message: "Desktop control is unavailable until the machine protocol is known." }
    }
    if (!kernelSupportsRoomEnvironmentState(protocolVersion)) {
      return {
        ...base,
        status: "unsupported",
        message: `Desktop control requires Room Environment state protocol ${roomEnvironmentStateMinimumProtocolVersion} or newer.`,
      }
    }
    if (!normalizedActorId) {
      return { ...base, status: "unavailable", message: "Desktop control is unavailable until the authenticated actor is known." }
    }
    const record = this.recordsBySessionId.get(sessionId)
    if (!record?.environment || record.loading === "snapshot") {
      return { ...base, status: "unavailable", message: "Desktop control is unavailable while Room Environment state is loading." }
    }
    if (record.error) {
      return { ...base, status: "error", message: record.error }
    }
    const environment = record.environment
    const owner = environment.input_ownership.find((entry) => entry.target.kind === "desktop")?.actor_id ?? null
    const owned = owner === normalizedActorId
    const takeoverSupported = kernelSupportsRoomEnvironmentInputTakeover(protocolVersion)
    const releaseSupported = kernelSupportsRoomEnvironmentInputRelease(protocolVersion)
    const pointerClickSupported = kernelSupportsRoomEnvironmentPointerClick(protocolVersion)
    const pointerDragSupported = kernelSupportsRoomEnvironmentPointerDrag(protocolVersion)
    const pointerScrollSupported = kernelSupportsRoomEnvironmentPointerScroll(protocolVersion)
    const keyboardTextSupported = kernelSupportsRoomEnvironmentKeyboardText(protocolVersion)
    const keyboardKeySupported = kernelSupportsRoomEnvironmentKeyboardKey(protocolVersion)
    const pendingTakeover = environment.pending_input_takeovers.some((entry) => (
      entry.target.kind === "desktop" && entry.human_actor_id === normalizedActorId
    ))
    const common = {
      ...base,
      ownerActorId: owner,
      owned,
      pendingKind: record.controlPending,
      canTakeover: takeoverSupported && !owned && !record.controlPending && !pendingTakeover,
      canRelease: releaseSupported && owned && !record.controlPending,
      canSubmitPointerClick: pointerClickSupported && owned && !record.controlPending,
      canSubmitPointerDrag: pointerDragSupported && owned && !record.controlPending,
      canSubmitPointerScroll: pointerScrollSupported && owned && !record.controlPending,
      canSubmitKeyboardText: keyboardTextSupported && owned && !record.controlPending,
      canSubmitKeyboardKey: keyboardKeySupported && owned && !record.controlPending,
    }
    if (record.controlPending) {
      return {
        ...common,
        status: "pending",
        message: controlPendingMessage(record.controlPending),
        canTakeover: false,
        canRelease: false,
        canSubmitPointerClick: false,
        canSubmitPointerDrag: false,
        canSubmitPointerScroll: false,
        canSubmitKeyboardText: false,
        canSubmitKeyboardKey: false,
      }
    }
    if (record.controlError) {
      return {
        ...common,
        status: "error",
        message: record.controlError,
        canTakeover: false,
        canRelease: false,
        canSubmitPointerClick: false,
        canSubmitPointerDrag: false,
        canSubmitPointerScroll: false,
        canSubmitKeyboardText: false,
        canSubmitKeyboardKey: false,
      }
    }
    if (pendingTakeover) {
      return {
        ...common,
        status: "pending",
        message: "Desktop control takeover is waiting for the current action to finish.",
        canTakeover: false,
        canRelease: false,
        canSubmitPointerClick: false,
        canSubmitPointerDrag: false,
        canSubmitPointerScroll: false,
        canSubmitKeyboardText: false,
        canSubmitKeyboardKey: false,
      }
    }
    if (owner && !owned) {
      return {
        ...common,
        status: "not_owner",
        message: "Desktop input is owned by another actor. Takeover is required before sending input.",
        canRelease: false,
        canSubmitPointerClick: false,
        canSubmitPointerDrag: false,
        canSubmitKeyboardKey: false,
      }
    }
    if (owned && (!releaseSupported || !pointerClickSupported || !pointerDragSupported || !pointerScrollSupported || !keyboardTextSupported || !keyboardKeySupported)) {
      const missing = [
        !releaseSupported ? `release requires protocol ${273}` : null,
        !pointerClickSupported ? `pointer click requires protocol ${294}` : null,
        !pointerDragSupported ? `pointer drag requires protocol ${302}` : null,
        !pointerScrollSupported ? `pointer scroll requires protocol ${302}` : null,
        !keyboardTextSupported ? `keyboard text requires protocol ${302}` : null,
        !keyboardKeySupported ? `keyboard key requires protocol ${302}` : null,
      ].filter((value): value is string => value !== null)
      return { ...common, status: "idle", message: `Desktop control is active; ${missing.join(", ")}.` }
    }
    return { ...common, status: "idle", message: owned ? "Desktop control is active." : "Desktop input is available to take over." }
  }

  /** A snapshot load or an event replay of the session's Room is in flight. */
  loadInFlight(sessionId: string): boolean {
    return Boolean(this.recordsBySessionId.get(sessionId)?.loading)
  }

  beginLoad(
    sessionId: string,
    protocolVersion: number | null | undefined,
    connected: boolean,
    options: { readonly force?: boolean } = {},
  ): RoomEnvironmentLoad | null {
    if (!sessionId || !connected || !kernelSupportsRoomEnvironmentState(protocolVersion)) {
      return null
    }
    const current = this.recordsBySessionId.get(sessionId)
    if (current?.loading || current?.controlPending) {
      return null
    }
    if (current?.environment && !current.error && !options.force) {
      return null
    }
    const sequence = (current?.sequence ?? 0) + 1
    this.recordsBySessionId.set(sessionId, {
      sequence,
      loading: "snapshot",
      environment: current?.environment ?? null,
      error: null,
      controlPending: null,
      controlError: options.force ? null : current?.controlError ?? null,
    })
    return {
      sessionId,
      sequence,
      expectedEnvironmentId: current?.environment?.environment_id,
      expectedRuntimeGeneration: current?.environment?.runtime_generation,
      expectedViewportRevision: current?.environment?.viewport.revision,
    }
  }

  beginReplay(
    sessionId: string,
    protocolVersion: number | null | undefined,
    connected: boolean,
  ): RoomEnvironmentReplayLoad | null {
    if (!sessionId || !connected || !kernelSupportsRoomEnvironmentEvents(protocolVersion)) {
      return null
    }
    const current = this.recordsBySessionId.get(sessionId)
    if (!current?.environment || current.loading || current.error || current.controlPending) {
      return null
    }
    const sequence = current.sequence + 1
    this.recordsBySessionId.set(sessionId, {
      sequence,
      loading: "replay",
      environment: current.environment,
      error: null,
      controlPending: null,
      controlError: current.controlError,
    })
    return {
      sessionId,
      sequence,
      cursor: current.environment.event_cursor,
      environmentId: current.environment.environment_id,
      runtimeGeneration: current.environment.runtime_generation,
      expectedViewportRevision: current.environment.viewport.revision,
    }
  }

  loadSucceeded(
    sessionId: string,
    load: RoomEnvironmentLoad,
    response: unknown,
  ): boolean {
    const current = this.recordsBySessionId.get(sessionId)
    if (!current || current.sequence !== load.sequence || load.sessionId !== sessionId) {
      return false
    }
    const environment = parseRoomEnvironmentStateResponse(response, sessionId, {
      expectedEnvironmentId: load.expectedEnvironmentId,
      expectedRuntimeGeneration: load.expectedRuntimeGeneration,
      expectedViewportRevision: load.expectedViewportRevision,
    })
    this.recordsBySessionId.set(sessionId, {
      sequence: load.sequence,
      loading: null,
      environment,
      error: null,
      controlPending: current.controlPending,
      controlError: null,
    })
    return true
  }

  /**
   * Applies a snapshot the kernel returned for a change, so the change shows
   * without another state request. A load or replay in flight is superseded;
   * a pending takeover or release, another environment or an older snapshot
   * is left alone, and the caller reloads instead.
   */
  environmentUpdated(sessionId: string, environment: RoomEnvironmentSnapshot, options: { readonly recoverControl?: boolean } = {}): boolean {
    const current = this.recordsBySessionId.get(sessionId)
    if (
      !current?.environment
      || current.controlPending
      || current.environment.environment_id !== environment.environment_id
      || current.environment.event_cursor > environment.event_cursor
    ) {
      return false
    }
    this.recordsBySessionId.set(sessionId, {
      sequence: current.sequence + 1,
      loading: null,
      environment,
      error: null,
      controlPending: null,
      controlError: options.recoverControl ? null : current.controlError,
    })
    return true
  }

  /** The message of the input, takeover or release action that failed last, until a later snapshot recovers the controls. */
  controlErrorOf(sessionId: string): string | null {
    return this.recordsBySessionId.get(sessionId)?.controlError ?? null
  }

  loadFailed(sessionId: string, load: RoomEnvironmentLoad, error: unknown): boolean {
    const current = this.recordsBySessionId.get(sessionId)
    if (!current || current.sequence !== load.sequence || load.sessionId !== sessionId) {
      return false
    }
    this.recordsBySessionId.set(sessionId, {
      sequence: load.sequence,
      loading: null,
      environment: current.environment,
      error: error instanceof Error ? error.message : "Room Environment state request failed",
      controlPending: current.controlPending,
      controlError: current.controlError,
    })
    return true
  }

  replaySucceeded(
    sessionId: string,
    load: RoomEnvironmentReplayLoad,
    response: unknown,
  ): RoomEnvironmentReplayResult {
    const current = this.recordsBySessionId.get(sessionId)
    if (!current || current.sequence !== load.sequence || load.sessionId !== sessionId || !current.environment) {
      return { kind: "complete" }
    }
    const replay = parseRoomEnvironmentEventsResponse(response, sessionId, {
      expectedEnvironmentId: load.environmentId,
      expectedRuntimeGeneration: load.runtimeGeneration,
      expectedViewportRevision: load.expectedViewportRevision,
      expectedCursor: load.cursor,
    })
    if (replay.kind === "snapshot") {
      this.recordsBySessionId.set(sessionId, {
        sequence: load.sequence,
        loading: null,
        environment: replay.snapshot,
        error: null,
        controlPending: current.controlPending,
        controlError: null,
      })
      return { kind: "snapshot" }
    }
    if (replay.events.length === 0) {
      this.recordsBySessionId.set(sessionId, {
        sequence: load.sequence,
        loading: null,
        environment: {
          ...current.environment,
          event_cursor: replay.nextCursor,
        },
        error: null,
        controlPending: current.controlPending,
        controlError: current.controlError,
      })
      return { kind: "complete" }
    }
    this.recordsBySessionId.set(sessionId, {
      sequence: load.sequence,
      loading: null,
      environment: current.environment,
      error: null,
      controlPending: current.controlPending,
      controlError: current.controlError,
    })
    return { kind: "refresh", nextCursor: replay.nextCursor }
  }

  replayFailed(sessionId: string, load: RoomEnvironmentReplayLoad, error: unknown): boolean {
    const current = this.recordsBySessionId.get(sessionId)
    if (!current || current.sequence !== load.sequence || load.sessionId !== sessionId) {
      return false
    }
    this.recordsBySessionId.set(sessionId, {
      sequence: load.sequence,
      loading: null,
      environment: current.environment,
      error: error instanceof Error ? error.message : "Room Environment event replay failed",
      controlPending: current.controlPending,
      controlError: current.controlError,
    })
    return true
  }

  beginTakeover(
    sessionId: string,
    protocolVersion: number | null | undefined,
    connected: boolean,
    actorId: string | null | undefined,
  ): RoomEnvironmentControlLoad | null {
    if (
      !sessionId
      || !connected
      || !kernelSupportsRoomEnvironmentInputTakeover(protocolVersion)
    ) {
      return null
    }
    const normalizedActorId = actorId?.trim()
    const current = this.recordsBySessionId.get(sessionId)
    if (!normalizedActorId || !current?.environment || current.loading === "snapshot" || current.error || current.controlPending) {
      return null
    }
    const owner = current.environment.input_ownership.find((entry) => entry.target.kind === "desktop")?.actor_id
    if (owner === normalizedActorId || current.environment.pending_input_takeovers.some((entry) => (
      entry.target.kind === "desktop" && entry.human_actor_id === normalizedActorId
    ))) {
      return null
    }
    const load = controlLoad(current, sessionId, normalizedActorId, "takeover", null)
    this.setControlPending(sessionId, load, null)
    return load
  }

  beginRelease(
    sessionId: string,
    protocolVersion: number | null | undefined,
    connected: boolean,
    actorId: string | null | undefined,
  ): RoomEnvironmentControlLoad | null {
    if (
      !sessionId
      || !connected
      || !kernelSupportsRoomEnvironmentInputRelease(protocolVersion)
    ) {
      return null
    }
    const normalizedActorId = actorId?.trim()
    const current = this.recordsBySessionId.get(sessionId)
    if (!normalizedActorId || !current?.environment || current.loading === "snapshot" || current.error || current.controlPending) {
      return null
    }
    const owner = current.environment.input_ownership.find((entry) => entry.target.kind === "desktop")?.actor_id
    if (owner !== normalizedActorId) {
      return null
    }
    const load = controlLoad(current, sessionId, normalizedActorId, "release", null)
    this.setControlPending(sessionId, load, null)
    return load
  }

  beginAction(
    sessionId: string,
    protocolVersion: number | null | undefined,
    connected: boolean,
    actorId: string | null | undefined,
    idempotencyKey: string | null,
    action: RoomEnvironmentHumanAction,
  ): RoomEnvironmentControlLoad | null {
    if (!sessionId || !connected || !kernelSupportsRoomEnvironmentState(protocolVersion)) {
      return null
    }
    const normalizedActorId = actorId?.trim()
    const current = this.recordsBySessionId.get(sessionId)
    if (!normalizedActorId || !current?.environment || current.loading === "snapshot" || current.error || current.controlPending) {
      return null
    }
    if (!idempotencyKey?.trim()) {
      this.setControlError(sessionId, "Desktop action could not start because no unique idempotency key was available.")
      return null
    }
    const owner = current.environment.input_ownership.find((entry) => entry.target.kind === "desktop")?.actor_id
    if (owner !== normalizedActorId) {
      return null
    }
    if (!actionSupported(protocolVersion, action)) {
      return null
    }
    try {
      validateStoreAction(current.environment, action)
    } catch {
      this.setControlError(sessionId, "Desktop action was rejected; input was not applied.")
      return null
    }
    const load = controlLoad(current, sessionId, normalizedActorId, "action", idempotencyKey.trim())
    this.webActionsBySessionId.delete(sessionId)
    this.setControlPending(sessionId, load, null)
    return load
  }

  takeoverSucceeded(
    sessionId: string,
    load: RoomEnvironmentControlLoad,
    response: unknown,
  ): boolean {
    const current = this.currentControlRecord(sessionId, load, "takeover")
    if (!current) return false
    const parsed = parseRoomEnvironmentTakeoverResponse(response, sessionId, {
      expectedEnvironmentId: load.expectedEnvironmentId,
      expectedRuntimeGeneration: load.expectedRuntimeGeneration,
      expectedViewportRevision: load.expectedViewportRevision,
    })
    this.recordsBySessionId.set(sessionId, {
      ...current,
      loading: null,
      environment: parsed.environment,
      error: null,
      controlPending: null,
      controlError: null,
    })
    return true
  }

  releaseSucceeded(
    sessionId: string,
    load: RoomEnvironmentControlLoad,
    response: unknown,
  ): boolean {
    const current = this.currentControlRecord(sessionId, load, "release")
    if (!current) return false
    const environment = parseRoomEnvironmentReleaseResponse(response, sessionId, {
      expectedEnvironmentId: load.expectedEnvironmentId,
      expectedRuntimeGeneration: load.expectedRuntimeGeneration,
      expectedViewportRevision: load.expectedViewportRevision,
    })
    this.recordsBySessionId.set(sessionId, {
      ...current,
      loading: null,
      environment,
      error: null,
      controlPending: null,
      controlError: null,
    })
    return true
  }

  actionSucceeded(
    sessionId: string,
    load: RoomEnvironmentControlLoad,
    response: unknown,
  ): boolean {
    const current = this.currentControlRecord(sessionId, load, "action")
    if (!current) return false
    const parsed = parseRoomEnvironmentActionSubmittedResponse(
      response,
      sessionId,
      load.runtimeGeneration,
      load.viewportRevision,
      load.expectedEnvironmentId,
    )
    this.recordsBySessionId.set(sessionId, {
      ...current,
      loading: null,
      environment: parsed.environment,
      error: null,
      controlPending: null,
      controlError: null,
    })
    this.webActionsBySessionId.set(sessionId, {
      actionId: parsed.actionId,
      actorId: load.actorId,
      sessionId,
      environmentId: parsed.environment.environment_id,
      runtimeGeneration: parsed.environment.runtime_generation,
    })
    return true
  }

  controlFailed(sessionId: string, load: RoomEnvironmentControlLoad, error: unknown): boolean {
    const current = this.currentControlRecord(sessionId, load, load.kind)
    if (!current) return false
    const controlError = load.kind === "action"
      ? "Desktop action failed; input was not applied."
      : error instanceof Error ? error.message : "Room Environment control request failed"
    this.recordsBySessionId.set(sessionId, {
      ...current,
      loading: null,
      controlPending: null,
      controlError,
    })
    return true
  }

  private currentControlRecord(
    sessionId: string,
    load: RoomEnvironmentControlLoad,
    kind: RoomEnvironmentControlKind,
  ): RoomEnvironmentRecord | null {
    const current = this.recordsBySessionId.get(sessionId)
    if (
      !current
      || current.sequence !== load.sequence
      || load.sessionId !== sessionId
      || current.controlPending !== kind
    ) {
      return null
    }
    return current
  }

  private setControlPending(
    sessionId: string,
    load: RoomEnvironmentControlLoad,
    controlError: string | null,
  ): void {
    const current = this.recordsBySessionId.get(sessionId)
    if (!current || current.sequence !== load.sequence - 1) return
    this.recordsBySessionId.set(sessionId, {
      ...current,
      sequence: load.sequence,
      loading: null,
      controlPending: load.kind,
      controlError,
    })
  }

  private setControlError(sessionId: string, message: string): void {
    const current = this.recordsBySessionId.get(sessionId)
    if (!current) return
    this.recordsBySessionId.set(sessionId, { ...current, controlPending: null, controlError: message })
  }

  private webActionFor(
    sessionId: string,
    environment: RoomEnvironmentSnapshot | null,
  ): RoomEnvironmentWebAction | null {
    if (!environment) return null
    const action = this.webActionsBySessionId.get(sessionId)
    if (
      !action
      || action.sessionId !== environment.session_id
      || action.environmentId !== environment.environment_id
      || action.runtimeGeneration !== environment.runtime_generation
    ) {
      return null
    }
    return action
  }

  nextRefreshAt(
    sessionId: string | null,
    protocolVersion: number | null | undefined,
    connected: boolean,
    nowMs: number,
  ): number | null {
    if (
      !sessionId
      || !connected
      || !kernelSupportsRoomEnvironmentEvents(protocolVersion)
    ) {
      return null
    }
    const current = this.recordsBySessionId.get(sessionId)
    if (!current?.environment || current.loading || current.error || current.controlPending) {
      return null
    }
    return nowMs + roomEnvironmentReplayRefreshIntervalMs
  }
}

function controlLoad(
  current: RoomEnvironmentRecord,
  sessionId: string,
  actorId: string,
  kind: RoomEnvironmentControlKind,
  idempotencyKey: string | null,
): RoomEnvironmentControlLoad {
  return {
    sessionId,
    sequence: current.sequence + 1,
    kind,
    actorId,
    runtimeGeneration: current.environment?.runtime_generation ?? 0,
    viewportRevision: current.environment?.viewport.revision ?? 0,
    expectedEnvironmentId: current.environment?.environment_id,
    expectedRuntimeGeneration: current.environment?.runtime_generation,
    expectedViewportRevision: current.environment?.viewport.revision,
    idempotencyKey,
  }
}

function actionSupported(
  protocolVersion: number | null | undefined,
  action: RoomEnvironmentHumanAction,
): boolean {
  switch (action.kind) {
    case "pointer_click": return kernelSupportsRoomEnvironmentPointerClick(protocolVersion)
    case "pointer_drag": return kernelSupportsRoomEnvironmentPointerDrag(protocolVersion)
    case "pointer_scroll": return kernelSupportsRoomEnvironmentPointerScroll(protocolVersion)
    case "keyboard_text": return kernelSupportsRoomEnvironmentKeyboardText(protocolVersion)
    case "keyboard_key": return kernelSupportsRoomEnvironmentKeyboardKey(protocolVersion)
  }
}

function validateStoreAction(
  environment: RoomEnvironmentSnapshot,
  action: RoomEnvironmentHumanAction,
): void {
  validateRoomEnvironmentHumanAction(action)
  if (action.kind === "pointer_click") {
    if (
      !Number.isSafeInteger(action.x)
      || action.x < 0
      || action.x >= environment.viewport.desktop_pixel_width
      || !Number.isSafeInteger(action.y)
      || action.y < 0
      || action.y >= environment.viewport.desktop_pixel_height
    ) {
      throw new Error("Room Environment pointer click is outside the authoritative desktop viewport")
    }
    if (action.button !== "left" && action.button !== "middle" && action.button !== "right") {
      throw new Error("Room Environment pointer click has an invalid button")
    }
    if (action.click_count !== 1 && action.click_count !== 2) {
      throw new Error("Room Environment pointer click has an invalid click count")
    }
    return
  }
  if (action.kind === "pointer_drag") {
    if (
      action.from_x < 0
      || action.from_x >= environment.viewport.desktop_pixel_width
      || action.from_y < 0
      || action.from_y >= environment.viewport.desktop_pixel_height
      || action.to_x < 0
      || action.to_x >= environment.viewport.desktop_pixel_width
      || action.to_y < 0
      || action.to_y >= environment.viewport.desktop_pixel_height
    ) {
      throw new Error("Room Environment pointer drag is outside the authoritative desktop viewport")
    }
    return
  }
  if (action.kind === "pointer_scroll") {
    if (
      action.x < 0
      || action.x >= environment.viewport.desktop_pixel_width
      || action.y < 0
      || action.y >= environment.viewport.desktop_pixel_height
    ) {
      throw new Error("Room Environment pointer scroll is outside the authoritative desktop viewport")
    }
    return
  }
  if (action.kind === "keyboard_text") {
    return
  }
  if (!isValidRoomEnvironmentKeyboardKey(action.key)) {
    throw new Error("Room Environment keyboard key requires nonempty ASCII graphic input of at most 128 bytes and may not start with '-'")
  }
  if (!Number.isSafeInteger(action.repeat) || action.repeat < 1 || action.repeat > 32) {
    throw new Error("Room Environment keyboard key repeat must be between 1 and 32")
  }
}

function controlPendingMessage(kind: RoomEnvironmentControlKind): string {
  switch (kind) {
    case "takeover": return "Taking desktop control…"
    case "release": return "Releasing desktop control…"
    case "action": return "Sending desktop input…"
  }
}

export type RoomEnvironmentProjection = {
  readonly lifecycle: RoomEnvironmentSnapshot["lifecycle"]
  readonly mode: RoomEnvironmentMode | "idle" | "mixed"
  readonly focusedTab: RoomEnvironmentTab | null
  readonly actors: readonly RoomEnvironmentActor[]
  readonly inputOwners: readonly RoomEnvironmentInputOwnership[]
  readonly activeActions: readonly RoomEnvironmentAction[]
  readonly completedActions: readonly RoomEnvironmentAction[]
  readonly actorLabelById: ReadonlyMap<string, string>
}

export function projectRoomEnvironment(
  environment: RoomEnvironmentSnapshot,
): RoomEnvironmentProjection {
  const focusedTab = environment.focused_tab_id
    ? environment.tabs.find((tab) => tab.tab_id === environment.focused_tab_id) ?? null
    : environment.tabs.find((tab) => tab.focused) ?? null
  const activeActions = environment.actions.filter((action) => (
    action.state === "queued" || action.state === "running"
  ))
  const completedActions = environment.actions.filter((action) => (
    action.state === "completed" || action.state === "failed" || action.state === "cancelled"
  ))
  const modes = new Set(activeActions.map((action) => action.mode))
  const mode = modes.size === 0
    ? "idle"
    : modes.size === 1
      ? [...modes][0] ?? "idle"
      : "mixed"
  return {
    lifecycle: environment.lifecycle,
    mode,
    focusedTab,
    actors: environment.actors,
    inputOwners: environment.input_ownership,
    activeActions,
    completedActions,
    actorLabelById: new Map(environment.actors.map((actor) => [actor.actor_id, actor.display_label])),
  }
}

export function inputTargetLabel(target: RoomEnvironmentInputTarget): string {
  return target.kind === "desktop" ? "Desktop" : `Browser tab ${target.id}`
}

function unavailableState(sessionId: string | null, message: string): RoomEnvironmentViewState {
  return {
    status: "unavailable",
    message,
    sessionId,
    environment: null,
  }
}
