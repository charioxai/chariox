import type {
  RelayConnectFrame,
  RelayRequestFrame,
  RelaySubscribeFrame,
  RelayTarget,
  RelayUnsubscribeFrame,
} from "./kernel-transport-frames.js"
import { decryptRelayPayload, encryptRelayPayload, type RelayClientIdentity } from "./relay-crypto.js"
import type { EncryptedRelayPayload } from "./kernel-transport-frames.js"

function requireNonEmptyText(value: unknown, label: string): string {
  if (typeof value !== "string" || value.trim() === "") {
    throw new Error(`${label} is required`)
  }
  return value
}

export function buildRelayConnectFrame(authToken: string | null, target: RelayTarget | null): RelayConnectFrame {
  const token = requireNonEmptyText(authToken, "relay auth token")
  return {
    kind: "client_connect",
    auth_token: token,
    target: requireRelayTarget(target),
  }
}

export function normalizeRelayRequest(
  requestId: string,
  request: unknown,
  target: RelayTarget | null,
  daemonPublicKey: string | null,
  identity?: RelayClientIdentity | null,
): { frame: RelayRequestFrame; decryptResponse: (payload: EncryptedRelayPayload) => string } {
  const resolvedRequestId = requireNonEmptyText(requestId, "relay request id")
  const resolvedTarget = requireRelayTarget(target)
  const resolvedDaemonPublicKey = requireNonEmptyText(daemonPublicKey, "relay daemon public key")
  const command = relayCommandEnvelope(request) ?? {
    command_id: resolvedRequestId,
    request,
  }
  const plaintext = Buffer.from(JSON.stringify(command), "utf8")
  const ephemeral = identity ? null : encryptRelayPayload(resolvedDaemonPublicKey, plaintext)
  const payload = identity
    ? identity.encrypt(resolvedDaemonPublicKey, plaintext)
    : ephemeral!.payload
  const decryptResponse = identity
    ? (response: EncryptedRelayPayload) => identity.decrypt(response, resolvedDaemonPublicKey)
    : (response: EncryptedRelayPayload) => decryptRelayPayloadFromExpectedSender(
      ephemeral!.privateKey,
      response,
      resolvedDaemonPublicKey,
    )
  return {
    frame: {
      kind: "client_request",
      request_id: resolvedRequestId,
      target: resolvedTarget,
      encrypted_request: payload,
    },
    decryptResponse,
  }
}

export function decryptRelayPayloadFromExpectedSender(
  privateKey: Buffer,
  payload: EncryptedRelayPayload,
  expectedSenderPublicKey: string,
): string {
  if (
    !payload
    || typeof payload !== "object"
    || typeof expectedSenderPublicKey !== "string"
    || expectedSenderPublicKey.trim() === ""
    || payload.sender_public_key !== expectedSenderPublicKey
  ) {
    throw new Error("relay sender identity mismatch")
  }
  return decryptRelayPayload(privateKey, payload)
}

function relayCommandEnvelope(value: unknown): { command_id: string; request: unknown } | null {
  if (!value || typeof value !== "object" || Array.isArray(value)) {
    return null
  }
  const envelope = value as Record<string, unknown>
  if (
    typeof envelope.command_id !== "string"
    || envelope.command_id.trim() === ""
    || !Object.prototype.hasOwnProperty.call(envelope, "request")
  ) {
    return null
  }
  return {
    command_id: envelope.command_id,
    request: envelope.request,
  }
}

export function buildRelaySubscribeFrame(input: {
  readonly requestId: string
  readonly subscriptionId: string
  readonly target: RelayTarget | null
  readonly sessionId: string
  readonly attachmentId: string
  readonly clientPublicKey: string
  readonly resumeFromEventId: number | null
  readonly subscriptionScope?: string | undefined
  readonly heartbeatIntervalMs?: number | undefined
}): RelaySubscribeFrame {
  const requestId = requireNonEmptyText(input.requestId, "relay request id")
  const subscriptionId = requireNonEmptyText(input.subscriptionId, "relay subscription id")
  const target = requireRelayTarget(input.target)
  const sessionId = requireNonEmptyText(input.sessionId, "relay session id")
  const attachmentId = requireNonEmptyText(input.attachmentId, "relay attachment id")
  const clientPublicKey = requireNonEmptyText(input.clientPublicKey, "relay client public key")
  if (
    input.resumeFromEventId !== null
    && (!Number.isSafeInteger(input.resumeFromEventId) || input.resumeFromEventId < 0)
  ) {
    throw new Error("relay resume event id must be a non-negative integer")
  }
  if (
    input.heartbeatIntervalMs !== undefined
    && (!Number.isSafeInteger(input.heartbeatIntervalMs) || input.heartbeatIntervalMs <= 0)
  ) {
    throw new Error("relay heartbeat interval must be a positive integer")
  }
  const frame: RelaySubscribeFrame = {
    kind: "client_subscribe",
    request_id: requestId,
    subscription_id: subscriptionId,
    target,
    session_id: sessionId,
    attachment_id: attachmentId,
    client_public_key: clientPublicKey,
    resume_from_event_id: input.resumeFromEventId,
  }
  if (input.subscriptionScope) {
    frame.subscription_scope = input.subscriptionScope
  }
  if (input.heartbeatIntervalMs !== undefined) {
    frame.heartbeat_interval_ms = input.heartbeatIntervalMs
  }
  return frame
}

export function buildRelayUnsubscribeFrame(
  requestId: string,
  subscriptionId: string,
  clientPublicKey: string,
): RelayUnsubscribeFrame {
  return {
    kind: "client_unsubscribe",
    request_id: requireNonEmptyText(requestId, "relay request id"),
    subscription_id: requireNonEmptyText(subscriptionId, "relay subscription id"),
    client_public_key: requireNonEmptyText(clientPublicKey, "relay client public key"),
  }
}

export function requireRelayTarget(target: RelayTarget | null): RelayTarget {
  const hasId = typeof target?.daemon_id === "string" && target.daemon_id.trim() !== ""
  const hasAlias = typeof target?.daemon_alias === "string" && target.daemon_alias.trim() !== ""
  if (!target || (!hasId && !hasAlias)) {
    throw new Error("relay target daemon id or alias is required")
  }
  return target
}
