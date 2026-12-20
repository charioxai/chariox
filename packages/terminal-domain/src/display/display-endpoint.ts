// SPDX-License-Identifier: AGPL-3.0-only
// How the web reads a kernel display endpoint: its shape, whether it can be embedded, and the checks on what the kernel returned.
import { validateSliceResponseTarget } from "../requests/slice-response-validation.js"

export type RoomSharedDisplayBinding = {
  generation:number; subscription_id:string; codec:string; bitrate:number; device_scale_factor:1|2
  source:{kind:"desktop";surface_id:string;generation:string;width:number;height:number}; resumed?:boolean
}

export type ViewSliceDisplayEndpoint = {
  readonly slice_id?: string | null
  readonly kind?: "novnc" | "chariox_viewer" | "external" | string | null
  readonly url?: string | null
  readonly access?: "local" | "tunnel" | "public" | string | null
  readonly expires_at_ms?: number | null
  readonly capabilities?: readonly string[] | null
  readonly stream_protocol?: string | null
  readonly stream_id?: string | null
  readonly peer_public_key?: string | null
  readonly shared_display?: RoomSharedDisplayBinding | null
}


export type ViewDisplayState = {
  readonly status: "idle" | "loading" | "ready" | "unavailable" | "error"
  readonly message: string
  readonly endpoint: ViewSliceDisplayEndpoint | null
  readonly embeddable: boolean
  readonly retryAtMs?: number | null
  readonly expiresAtMs?: number | null
}


export function displayStateForEndpoint(
  endpoint: ViewSliceDisplayEndpoint | null,
  status: ViewDisplayState["status"],
  message = "",
  retryAtMs: number | null = null,
  embeddingSourceUrl: string | null = null,
  allowedOrigins: readonly string[] = [],
): ViewDisplayState {
  const embeddable = Boolean(endpoint?.url && isEmbeddableDisplayEndpoint(endpoint, embeddingSourceUrl, allowedOrigins))
  return {
    status: embeddable ? "ready" : status === "ready" ? "unavailable" : status,
    message: embeddable ? "" : message,
    endpoint,
    embeddable,
    retryAtMs,
    expiresAtMs: endpoint?.expires_at_ms ?? null,
  }
}

export function isEmbeddableDisplayEndpoint(
  endpoint: ViewSliceDisplayEndpoint,
  embeddingSourceUrl: string | null = null,
  allowedOrigins: readonly string[] = [],
): boolean {
  if (!displayCapabilitiesAllowEmbedding(endpoint.capabilities)) {
    return false
  }
  if (endpoint.kind === "shared") return endpoint.stream_protocol === "CXD1" && !!endpoint.shared_display && !!endpoint.peer_public_key
    && typeof endpoint.url === "string" && (endpoint.url.startsWith("wss://") || isLocalWebSocketTunnel(endpoint.url,embeddingSourceUrl))
  if (endpoint.kind === "selkies") {
    if (
      endpoint.stream_protocol !== "chariox-display-v1"
      || !endpoint.stream_id
      || !endpoint.peer_public_key
    ) {
      return false
    }
    if (endpoint.access === "tunnel" || endpoint.access === "public") {
      return typeof endpoint.url === "string" && (
        endpoint.url.startsWith("wss://")
        || (endpoint.access === "tunnel" && isLocalWebSocketTunnel(endpoint.url, embeddingSourceUrl))
      )
    }
    return endpoint.access === "local"
      && loopbackWebSocketUrl(endpoint.url)
      && loopbackHttpUrl(embeddingSourceUrl)
  }
  if (endpoint.access === "tunnel" || endpoint.access === "public") {
    if (typeof endpoint.url !== "string" || !endpoint.url.startsWith("https://")) return false
    return displayOriginAllowed(endpoint.url, embeddingSourceUrl, allowedOrigins)
  }
  return endpoint.access === "local"
    && loopbackHttpUrl(endpoint.url)
    && loopbackHttpUrl(embeddingSourceUrl)
}

export function isLocalWebSocketTunnel(
  endpointUrl: string,
  embeddingSourceUrl: string | null | undefined,
): boolean {
  try {
    const endpoint = new URL(endpointUrl)
    return endpoint.protocol === "ws:"
      && !endpoint.username && !endpoint.password
      && loopbackWebSocketUrl(endpointUrl)
      && loopbackHttpUrl(embeddingSourceUrl)
  } catch {
    return false
  }
}

function loopbackWebSocketUrl(value: string | null | undefined): boolean {
  if (!value) return false
  try {
    const url = new URL(value)
    return (url.protocol === "ws:" || url.protocol === "wss:")
      && (url.hostname === "127.0.0.1" || url.hostname === "localhost" || url.hostname === "[::1]")
  } catch {
    return false
  }
}

function displayOriginAllowed(
  endpointUrl: string,
  embeddingSourceUrl: string | null,
  bootstrapOrigins: readonly string[],
): boolean {
  const endpointOrigin = safeOrigin(endpointUrl)
  if (!endpointOrigin) return false
  if (endpointOrigin === safeOrigin(embeddingSourceUrl)) return false
  const allowed = bootstrapOrigins
    .map(safeOrigin)
    .filter((origin): origin is string => origin !== null)
  return allowed.includes(endpointOrigin)
}

export function displayCapabilitiesAllowEmbedding(capabilities: readonly string[] | null | undefined): boolean {
  if (!capabilities || capabilities.length === 0) {
    return true
  }
  const normalized = new Set(capabilities.map((capability) => capability.toLowerCase()))
  return normalized.has("embed") || normalized.has("iframe") || normalized.has("view") || normalized.has("novnc")
}

function loopbackHttpUrl(value: string | null | undefined): boolean {
  if (!value) return false
  try {
    const url = new URL(value)
    return (url.protocol === "http:" || url.protocol === "https:")
      && (url.hostname === "127.0.0.1"
        || url.hostname === "localhost"
        || url.hostname === "::1"
        || url.hostname === "[::1]")
  } catch {
    return false
  }
}

function safeOrigin(value: string | null | undefined): string | null {
  if (!value) return null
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


export function parseSliceDisplayEndpointResponse(
  response: Record<string, unknown>,
  expectedSliceId?: string,
  embeddingSourceUrl?: string,
): ViewSliceDisplayEndpoint {
  const payload = response.SliceDisplayEndpoint
  if (!payload || typeof payload !== "object") {
    throw new Error("machine did not return a display endpoint")
  }
  if (expectedSliceId) {
    validateSliceResponseTarget(payload as Record<string, unknown>, expectedSliceId, "returned screen for")
  }
  const endpoint = (payload as { readonly endpoint?: unknown }).endpoint
  if (!endpoint || typeof endpoint !== "object") {
    throw new Error("machine did not return a display endpoint")
  }
  const validated = validateDisplayEndpoint(endpoint, embeddingSourceUrl)
  if (expectedSliceId && validated.slice_id && validated.slice_id !== expectedSliceId) {
    throw new Error(`machine returned screen for slice ${validated.slice_id}, expected ${expectedSliceId}`)
  }
  return validated
}

export function validateDisplayEndpoint(value: unknown, embeddingSourceUrl?: string): ViewSliceDisplayEndpoint {
  if (!value || typeof value !== "object") {
    throw new Error("display endpoint payload is malformed")
  }
  const record = value as Record<string, unknown>
  const url = optionalString(record.url)
  const access = optionalString(record.access)
  const kind = optionalString(record.kind)
  const sliceId = optionalString(record.slice_id)
  const expiresAtMs = optionalNumber(record.expires_at_ms)
  const capabilities = optionalStringArray(record.capabilities)
  const streamProtocol = optionalString(record.stream_protocol)
  const streamId = optionalString(record.stream_id)
  const peerPublicKey = optionalString(record.peer_public_key)
  if (!url) {
    throw new Error("display endpoint is missing a URL")
  }
  const parsedUrl = safeUrl(url)
  if (!parsedUrl) {
    throw new Error("display endpoint URL is invalid")
  }
  if (parsedUrl.username || parsedUrl.password) {
    throw new Error("display endpoint URL must not include credentials")
  }
  if (kind === "shared") {
    const binding = record.shared_display as RoomSharedDisplayBinding | undefined
    if (streamProtocol !== "CXD1" || !validP256PublicKey(peerPublicKey) || !binding || streamId !== binding.subscription_id
      || !Number.isSafeInteger(binding.generation) || binding.generation < 1 || ![1,2].includes(binding.device_scale_factor)
      || binding.source?.kind !== "desktop" || typeof binding.source.generation !== "string" || !binding.source.generation
      || typeof binding.source.surface_id !== "string" || !binding.source.surface_id
      || ![binding.source.width,binding.source.height].every(value=>Number.isSafeInteger(value)&&value>=128&&value<=4096)
      || !["avc1.420033","vp8","vp09.00.10.08"].includes(binding.codec)
      || !Number.isSafeInteger(binding.bitrate) || binding.bitrate<500000 || binding.bitrate>20000000
      || (parsedUrl.protocol !== "wss:" && !isLocalWebSocketTunnel(url,embeddingSourceUrl))) throw Error("Room shared display binding is invalid")
  } else if (kind === "selkies") {
    validateSelkiesEndpoint({
      access,
      capabilities,
      parsedUrl,
      peerPublicKey,
      streamId,
      streamProtocol,
      embeddingSourceUrl,
    })
  } else if ((access === "tunnel" || access === "public") && parsedUrl.protocol !== "https:") {
    throw new Error("display endpoint must use HTTPS to embed")
  }
  if (capabilities && !displayCapabilitiesAllowEmbedding(capabilities)) {
    throw new Error("display endpoint does not allow embedding")
  }
  return {
    slice_id: sliceId,
    kind,
    url,
    access,
    expires_at_ms: expiresAtMs,
    capabilities,
    stream_protocol: streamProtocol,
    stream_id: streamId,
    peer_public_key: peerPublicKey,
    ...(kind === "shared" ? {shared_display:record.shared_display as RoomSharedDisplayBinding} : {}),
  }
}

function validateSelkiesEndpoint(input: {
  readonly access: string | undefined
  readonly capabilities: readonly string[] | undefined
  readonly parsedUrl: URL
  readonly peerPublicKey: string | undefined
  readonly streamId: string | undefined
  readonly streamProtocol: string | undefined
  readonly embeddingSourceUrl: string | undefined
}): void {
  if (input.streamProtocol !== "chariox-display-v1") {
    throw new Error("Selkies display protocol is unsupported")
  }
  if (!input.streamId || input.streamId.length > 128) {
    throw new Error("Selkies display stream identity is invalid")
  }
  if (!validP256PublicKey(input.peerPublicKey)) {
    throw new Error("Selkies display peer public key is invalid")
  }
  const capabilities = new Set(input.capabilities?.map((value) => value.toLowerCase()) ?? [])
  if (!["view", "websocket", "h264"].every((value) => capabilities.has(value))) {
    throw new Error("Selkies display endpoint capabilities are incomplete")
  }
  if (input.access === "tunnel" || input.access === "public") {
    if (input.parsedUrl.protocol !== "wss:"
      && !(input.access === "tunnel" && isLocalWebSocketTunnel(input.parsedUrl.href, input.embeddingSourceUrl))) {
      throw new Error("Selkies display endpoint must use WSS")
    }
    return
  }
  if (
    input.access !== "local"
    || (input.parsedUrl.protocol !== "ws:" && input.parsedUrl.protocol !== "wss:")
    || !["127.0.0.1", "localhost", "[::1]"].includes(input.parsedUrl.hostname)
  ) {
    throw new Error("local Selkies display endpoint must use a loopback WebSocket")
  }
}

function validP256PublicKey(value: string | undefined): boolean {
  if (!value || !/^[A-Za-z0-9+/]{87}=$/.test(value)) return false
  try {
    const decoded = atob(value)
    return decoded.length === 65 && decoded.charCodeAt(0) === 4
  } catch {
    return false
  }
}

const endpointExpiryWindowMs = 5_000

export function endpointExpired(endpoint: ViewSliceDisplayEndpoint, nowMs: number): boolean {
  return typeof endpoint.expires_at_ms === "number" && endpoint.expires_at_ms > 0 && endpoint.expires_at_ms <= nowMs + endpointExpiryWindowMs
}

export function displayUnavailableMessage(endpoint: ViewSliceDisplayEndpoint | null): string {
  if (!endpoint?.url) {
    return "display endpoint unavailable"
  }
  if (endpoint.access === "local") {
    return "this screen is local-only; hosted embedding requires a relay display tunnel"
  }
  if (endpoint.kind === "selkies" && !endpoint.url.startsWith("wss://")) {
    return "screen endpoint must use WSS through the hosted relay"
  }
  if (!endpoint.url.startsWith("https://")) {
    return "screen endpoint must use HTTPS to embed in the hosted terminal"
  }
  if (endpoint.capabilities && !displayCapabilitiesAllowEmbedding(endpoint.capabilities)) {
    return "screen endpoint does not allow embedding"
  }
  if (endpoint.access === "tunnel" || endpoint.access === "public") {
    return "screen endpoint origin is not authorized by the active bootstrap"
  }
  return "screen endpoint is not embeddable"
}

function optionalString(value: unknown): string | undefined {
  return typeof value === "string" && value.trim() ? value : undefined
}

function optionalNumber(value: unknown): number | undefined {
  return typeof value === "number" && Number.isFinite(value) ? value : undefined
}

function optionalStringArray(value: unknown): readonly string[] | undefined {
  if (value === undefined || value === null) {
    return undefined
  }
  if (!Array.isArray(value) || value.some((item) => typeof item !== "string")) {
    throw new Error("display endpoint string list is malformed")
  }
  return value
}

function safeUrl(value: string): URL | null {
  try {
    return new URL(value)
  } catch {
    return null
  }
}
