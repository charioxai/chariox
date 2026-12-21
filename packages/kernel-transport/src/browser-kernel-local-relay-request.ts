// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
/** local grants and renewals use the ordinary encrypted relay. */
import { openBrowserKernelWebSocket, type OpenBrowserKernelWebSocketInput } from "./browser-kernel-socket-connector.js"
import { parseFrame, type RelayResponseFrame } from "./browser-kernel-transport.js"
import { receivedOpaqueRelayFrame } from "./browser-relay-frame-transport.js"
import { decryptRelayPayload, encryptRelayPayloadWithKeypair, type RelayKeypair } from "./relay-crypto.js"

export class LocalDirectSecurityError extends Error {}

/**
 * Sends the requests over one short-lived relay lane. A refused request yields
 * null; transport and retryable relay failures reject the whole batch. Each
 * relay attempt builds fresh requests: a relay that dropped after delivering
 * may have let the kernel apply them already.
 */
export async function requestLocalBrowserAuthorization(
  input: Omit<OpenBrowserKernelWebSocketInput, "relayUrl"> & { readonly relayUrls: readonly string[] },
  keypair: RelayKeypair,
  requests: () => readonly unknown[],
  openRelaySocket = openBrowserKernelWebSocket,
): Promise<{ readonly daemonPublicKey: string; readonly bodies: readonly (Record<string, unknown> | null)[]; readonly rpcRttMs: number }> {
  let lastError: unknown
  for (const relayUrl of input.relayUrls) {
    try {
      return await requestOnRelay({ ...input, relayUrl }, keypair, requests(), openRelaySocket)
    } catch (error) {
      if (error instanceof LocalDirectSecurityError) throw error
      lastError = error
    }
  }
  throw lastError ?? new Error("no relay endpoint can authorize the local connection")
}

async function requestOnRelay(
  input: OpenBrowserKernelWebSocketInput,
  keypair: RelayKeypair,
  requests: readonly unknown[],
  openRelaySocket: typeof openBrowserKernelWebSocket,
): Promise<{ readonly daemonPublicKey: string; readonly bodies: readonly (Record<string, unknown> | null)[]; readonly rpcRttMs: number }> {
  const requestIds: string[] = requests.map(() => `local-auth:${crypto.randomUUID()}`)
  const expectedIds = new Set(requestIds)
  const frames = new Map<string, RelayResponseFrame>()
  let resolveResponses!: () => void
  let rejectResponses!: (error: Error) => void
  const responses = new Promise<void>((resolve, reject) => {
    resolveResponses = resolve; rejectResponses = reject
  })
  // Connecting can fail before the responses are awaited.
  void responses.catch(() => undefined)
  let daemonPublicKey: string | null = null
  const socket = await openRelaySocket({
    ...input,
    useEarlySocket: false,
    onConnected: (_socket, key) => { daemonPublicKey = key },
    onClosed: () => { rejectResponses(new Error("relay authorization connection closed")) },
    onMessage: (data) => {
      // Relay v98 answers with binary replies, which the connector hands over already decoded.
      const frame = receivedOpaqueRelayFrame(data) ?? parseFrame<RelayResponseFrame>(data)
      if (frame?.kind !== "client_response" || !expectedIds.has(frame.request_id) || frames.has(frame.request_id)) return
      frames.set(frame.request_id, frame)
      if (frames.size === requestIds.length) resolveResponses()
    },
  })
  let timer: ReturnType<typeof setTimeout> | null = null
  try {
    if (!daemonPublicKey) throw new Error("relay did not report the kernel key")
    const kernelKey: string = daemonPublicKey
    if (requestIds.length === 0) return { daemonPublicKey: kernelKey, bodies: [], rpcRttMs: 0 }
    const rpcStartedAt = performance.now()
    for (const [index, request] of requests.entries()) {
      socket.send(JSON.stringify({
        kind: "client_request", request_id: requestIds[index], target: input.target,
        encrypted_request: await encryptRelayPayloadWithKeypair(kernelKey, keypair, JSON.stringify(request)),
      }))
    }
    timer = setTimeout(() => rejectResponses(new Error("local authorization timed out")), 5_000)
    await responses
    const rpcRttMs = Math.max(0, performance.now() - rpcStartedAt)
    const bodies = await Promise.all(requestIds.map(async (requestId) => {
      const frame = frames.get(requestId)!
      if (frame.error?.retryable) throw new Error(`relay authorization failed: ${frame.error.message}`)
      if (frame.error || !frame.encrypted_response) return null
      if (frame.encrypted_response.sender_public_key !== kernelKey) throw new LocalDirectSecurityError("local authorization kernel key mismatch")
      return JSON.parse(await decryptRelayPayload(keypair.privateKey, frame.encrypted_response)) as Record<string, unknown>
    }))
    return { daemonPublicKey: kernelKey, bodies, rpcRttMs }
  } finally {
    if (timer !== null) clearTimeout(timer)
    try { socket.close() } catch { /* ignore */ }
  }
}
