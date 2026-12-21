import { createRelayKeypair } from "@chariox/kernel-client/browser-relay-crypto"
import {
  getRoomEnvironmentSliceRequest,
  getSliceDisplayEndpointRequest,
  getSliceRequest,
  roomEnvironmentSliceBindingMinimumProtocolVersion,
} from "@chariox/kernel-client/ipc-requests"
import type {
  RoomEnvironmentSliceResponse,
  SliceDisplayEndpoint,
  SliceRecord,
} from "@chariox/kernel-client/kernel-types"

import { KernelProtocolMinimumError, sendWithProtocolMinimum } from "./protocol-minimum-diagnostic.js"
import {
  evaluateSliceViewerAvailability,
  isSliceViewerFailureStaleOrOffline,
  safeSliceViewerDiagnostic,
  validateRoomBoundSliceIdentity,
  type SliceViewerAvailability,
} from "./slice-viewer-availability.js"

type SliceResponse = { Slice: { slice: SliceRecord } }
type SliceDisplayEndpointResponse = { SliceDisplayEndpoint: { endpoint: SliceDisplayEndpoint } }

export type RoomViewerAvailabilityResult = {
  binding: NonNullable<RoomEnvironmentSliceResponse["RoomEnvironmentSlice"]["binding"]> | null
  availability: SliceViewerAvailability
}

export type RoomViewerAvailabilityDeps = {
  attachmentId?: () => string | null
  createViewerPublicKey?: () => Promise<string | null>
  isRelayConnection?: () => boolean
  send: <TResponse>(request: unknown) => Promise<TResponse>
}

function isPlainRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value)
}

function readOwnRecord(value: unknown, key: string): Record<string, unknown> | null {
  if (!isPlainRecord(value) || !Object.prototype.hasOwnProperty.call(value, key)) {
    return null
  }
  const nested = value[key]
  return isPlainRecord(nested) ? nested : null
}

export async function readRoomViewerAvailability(
  deps: RoomViewerAvailabilityDeps,
  sessionId: string,
  retryCommand: "/room status" | "/room view",
  checkEndpoint: boolean,
): Promise<RoomViewerAvailabilityResult> {
  if (typeof sessionId !== "string" || sessionId.trim().length === 0) {
    return {
      binding: null,
      availability: { state: "error", message: "Room viewer check requires a non-empty session id" },
    }
  }
  let bindingResponse: RoomEnvironmentSliceResponse
  try {
    bindingResponse = await sendWithProtocolMinimum<RoomEnvironmentSliceResponse>(
      deps.send,
      getRoomEnvironmentSliceRequest(sessionId),
      {
        capability: "Room slice binding",
        requestVariant: "GetRoomEnvironmentSlice",
        minimumProtocolVersion: roomEnvironmentSliceBindingMinimumProtocolVersion,
      },
    )
  } catch (error) {
    if (error instanceof KernelProtocolMinimumError) {
      throw error
    }
    return {
      binding: null,
      availability: {
        state: "error",
        message: formatRoomViewerReadError("the Room slice binding", error, retryCommand),
      },
    }
  }
  const bindingEnvelope = readOwnRecord(bindingResponse, "RoomEnvironmentSlice")
  if (!bindingEnvelope || !Object.prototype.hasOwnProperty.call(bindingEnvelope, "binding")) {
    return {
      binding: null,
      availability: { state: "error", message: "Room slice binding response is malformed" },
    }
  }
  const rawBinding = bindingEnvelope.binding
  if (rawBinding === null || rawBinding === undefined) {
    return {
      binding: null,
      availability: {
        state: "unavailable",
        message: "Room Environment has no bound slice; bind a headed slice with /room bind <slice-ref>",
      },
    }
  }
  if (!isPlainRecord(rawBinding)) {
    return {
      binding: null,
      availability: { state: "error", message: "Room slice binding response is malformed" },
    }
  }
  const binding = rawBinding as NonNullable<RoomEnvironmentSliceResponse["RoomEnvironmentSlice"]["binding"]>
  if (typeof binding.slice_id !== "string" || binding.slice_id.trim().length === 0) {
    return {
      binding,
      availability: { state: "error", message: "Room slice binding is missing a valid slice id" },
    }
  }
  if (binding.session_id !== sessionId) {
    return {
      binding,
      availability: { state: "error", message: "Room Environment slice binding belongs to a different session" },
    }
  }

  let sliceResponse: SliceResponse
  try {
    sliceResponse = await deps.send<SliceResponse>(getSliceRequest(binding.slice_id))
  } catch (error) {
    return {
      binding,
      availability: {
        state: "error",
        message: formatRoomViewerReadError(`Room-bound slice ${binding.slice_id}`, error, retryCommand),
      },
    }
  }
  const sliceEnvelope = readOwnRecord(sliceResponse, "Slice")
  const rawSlice = sliceEnvelope ? readOwnRecord(sliceEnvelope, "slice") : null
  if (!rawSlice) {
    return {
      binding,
      availability: { state: "error", message: `kernel returned a malformed record for Room slice ${binding.slice_id}` },
    }
  }
  const slice = rawSlice as unknown as SliceRecord
  const identityError = validateRoomBoundSliceIdentity(sessionId, binding, slice)
  if (identityError) {
    return { binding, availability: { state: "error", message: identityError } }
  }

  const preflight = evaluateSliceViewerAvailability(slice)
  if (preflight.state !== "check_required" || !checkEndpoint) {
    return { binding, availability: preflight }
  }
  const rawAttachmentId = deps.attachmentId?.()
  const attachmentId = typeof rawAttachmentId === "string" && rawAttachmentId.trim().length > 0 ? rawAttachmentId : null
  if (!attachmentId) {
    return {
      binding,
      availability: {
        state: "error",
        message: `Room Environment display check for slice ${slice.id} requires an active Room attachment; reconnect and retry`,
      },
    }
  }
  try {
    const rawPairedPublicKey = await deps.createViewerPublicKey?.()
    const pairedPublicKey = typeof rawPairedPublicKey === "string" && rawPairedPublicKey.trim().length > 0
      ? rawPairedPublicKey
      : null
    if (deps.isRelayConnection?.() && !pairedPublicKey) {
      return {
        binding,
        availability: {
          state: "error",
          message: "remote Room viewing requires this CLI's paired key-bound relay identity; issue a bound token with /relay cloud client-token",
        },
      }
    }
    const viewerPublicKey = pairedPublicKey ?? (await createRelayKeypair()).publicKeyBase64
    const endpointResponse = await deps.send<SliceDisplayEndpointResponse>(
      getSliceDisplayEndpointRequest(slice.id, {
        sessionId,
        attachmentId,
        viewerPublicKey,
      }),
    )
    const endpointEnvelope = readOwnRecord(endpointResponse, "SliceDisplayEndpoint")
    const rawEndpoint = endpointEnvelope ? readOwnRecord(endpointEnvelope, "endpoint") : null
    if (!rawEndpoint) {
      return {
        binding,
        availability: {
          state: "error",
          message: `kernel returned a malformed display endpoint for Room slice ${slice.id}`,
        },
      }
    }
    return {
      binding,
      availability: evaluateSliceViewerAvailability(slice, {
        endpoint: rawEndpoint as unknown as SliceDisplayEndpoint,
      }),
    }
  } catch (error) {
    return {
      binding,
      availability: evaluateSliceViewerAvailability(slice, { error }),
    }
  }
}

function formatRoomViewerReadError(
  resource: string,
  error: unknown,
  retryCommand: "/room status" | "/room view",
): string {
  const detail = safeSliceViewerDiagnostic(error)
  const condition = isSliceViewerFailureStaleOrOffline(error) ? "; the kernel or worker connection appears stale or offline" : ""
  return `kernel could not read ${resource}${condition}${detail ? `: ${detail}` : ""}; check the worker and relay, then retry ${retryCommand}`
}
