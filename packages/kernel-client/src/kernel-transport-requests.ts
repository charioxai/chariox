export type KernelTransportRequest =
  | {
    type: "request"
    request_id: string
    command_id: string
    request: unknown
    kernel?: KernelTarget
  }
  | {
    type: "subscribe"
    request_id: string
    session_id: string
    attachment_id: string
    subscription_scope: string | null
    resume_from_event_id: number | null
    heartbeat_interval_ms?: number
    kernel?: string
  }
  | {
    type: "unsubscribe"
    request_id: string
  }

export type KernelTransportControlRequest =
  | {
    type: "subscribe"
    session_id: string
    attachment_id: string
    subscription_scope?: string | null
    resume_from_event_id?: number | null
    heartbeat_interval_ms?: number
  }
  | { type: "unsubscribe" }

/** One kernel by name, several by a list of names, or every kernel of the owner as "all"; the last two answer one entry per kernel. */
export type KernelTarget = string | readonly string[]

export type KernelRequestRoute = { kernel?: KernelTarget | undefined; commandId?: string | undefined }

export function normalizeWebSocketRequest(requestId: string, request: unknown, route: KernelRequestRoute = {}): KernelTransportRequest {
  const transportRequest = extractTransportRequest(request)
  if (transportRequest?.type === "subscribe") {
    if (route.kernel !== undefined && typeof route.kernel !== "string") throw new Error("a subscription follows one kernel; name one, not a list")
    return {
      type: "subscribe",
      request_id: requestId,
      session_id: transportRequest.session_id,
      attachment_id: transportRequest.attachment_id,
      subscription_scope: transportRequest.subscription_scope ?? null,
      resume_from_event_id: transportRequest.resume_from_event_id ?? null,
      ...(transportRequest.heartbeat_interval_ms === undefined
        ? {}
        : { heartbeat_interval_ms: transportRequest.heartbeat_interval_ms }),
      ...(route.kernel === undefined ? {} : { kernel: route.kernel }),
    }
  }
  if (transportRequest?.type === "unsubscribe") {
    return {
      type: "unsubscribe",
      request_id: requestId,
    }
  }
  return {
    type: "request",
    request_id: requestId,
    command_id: route.commandId ?? requestId,
    request,
    ...(route.kernel === undefined ? {} : { kernel: route.kernel }),
  }
}

export function extractTransportRequest(request: unknown): KernelTransportControlRequest | null {
  if (!request || typeof request !== "object" || Array.isArray(request) || !Object.hasOwn(request, "__kernel_transport")) {
    return null
  }
  const value = (request as { __kernel_transport?: unknown }).__kernel_transport
  if (!value || typeof value !== "object" || Array.isArray(value)) {
    return null
  }
  const transport = value as Record<string, unknown>
  if (
    transport.type === "subscribe"
    && typeof transport.session_id === "string"
    && typeof transport.attachment_id === "string"
  ) {
    const resumeId = transport.resume_from_event_id
    const heartbeat = transport.heartbeat_interval_ms
    return {
      type: "subscribe",
      session_id: transport.session_id,
      attachment_id: transport.attachment_id,
      subscription_scope: typeof transport.subscription_scope === "string" ? transport.subscription_scope : null,
      resume_from_event_id:
        typeof resumeId === "number" && Number.isSafeInteger(resumeId) && resumeId >= 0 ? resumeId : null,
      ...(typeof heartbeat === "number" && Number.isFinite(heartbeat) && heartbeat > 0
        ? { heartbeat_interval_ms: heartbeat }
        : {}),
    }
  }
  if (transport.type === "unsubscribe") {
    return { type: "unsubscribe" }
  }
  return null
}
