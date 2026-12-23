// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
/**
 * Speed-based path selection between direct (WebRTC / TURN) and WebSocket relay.
 *
 * Direct is adopted only when measured direct RTT is at least as fast as the
 * relay (within a small jitter tolerance), and an active direct carrier is
 * demoted back to the relay via make-before-break if it becomes materially
 * slower than the relay.
 */

import {
  decryptRelayPayload,
  encryptRelayPayloadWithKeypair,
  type DecryptableRelayPayload,
  type RelayKeypair,
} from "./relay-crypto.js"
import { parseFrame, type RelayTarget } from "./browser-kernel-transport.js"
import { receivedOpaqueRelayFrame } from "./browser-relay-frame-transport.js"

export const directPromoteRatio = 1.08
export const directPromoteToleranceMs = 5
export const directDemoteRatio = 1.25
export const directDemoteMarginMs = 15
export const directSevereDemoteRatio = 2
export const directSevereDemoteMarginMs = 50
export const directDemoteConsecutiveChecks = 2
export const directSpeedRecheckIntervalMs = 20_000
export const directSpeedConfirmDelayMs = 1_500
export const directSpeedDemotionCooldownMs = 15_000
export const relaySpeedSampleFreshnessMs = 45_000

export function medianMs(samples: readonly number[]): number | null {
  const valid: number[] = []
  for (let i = 0; i < samples.length; i += 1) {
    const value = samples[i]!
    if (Number.isFinite(value) && value >= 0) valid.push(value)
  }
  const len = valid.length
  if (len === 0) return null
  if (len === 1) return valid[0]!
  if (len === 2) return (valid[0]! + valid[1]!) / 2
  if (len === 3) {
    const a = valid[0]!, b = valid[1]!, c = valid[2]!
    return a <= b ? (b <= c ? b : a <= c ? c : a) : (a <= c ? a : b <= c ? c : b)
  }
  valid.sort((a, b) => a - b)
  const mid = len >> 1
  return len % 2 === 1 ? valid[mid]! : (valid[mid - 1]! + valid[mid]!) / 2
}

/** Direct is promoted only when it is at least as fast as the relay (within jitter tolerance). */
export function shouldAdoptDirectPath(directRttMs: number, relayRttMs: number): boolean {
  if (!Number.isFinite(directRttMs) || !Number.isFinite(relayRttMs)) return true
  return directRttMs <= relayRttMs * directPromoteRatio + directPromoteToleranceMs
}

/** Hysteresis threshold for demoting an already-active direct path back to the relay. */
export function isDirectPathSlower(directRttMs: number, relayRttMs: number): boolean {
  if (!Number.isFinite(directRttMs) || !Number.isFinite(relayRttMs)) return false
  return directRttMs > relayRttMs * directDemoteRatio + directDemoteMarginMs
}

/** Sudden severe degradation demotes without waiting for a second full interval. */
export function isDirectPathSeverelySlower(directRttMs: number, relayRttMs: number): boolean {
  if (!Number.isFinite(directRttMs) || !Number.isFinite(relayRttMs)) return false
  return directRttMs > relayRttMs * directSevereDemoteRatio + directSevereDemoteMarginMs
}

export type ActiveDirectEvaluation = "keep" | "confirm" | "demote"

export class PathSpeedPolicy {
  private consecutiveSlowChecks = 0

  reset(): void {
    this.consecutiveSlowChecks = 0
  }

  evaluatePromotion(directRttMs: number | null, relayRttMs: number | null): boolean {
    if (directRttMs === null || relayRttMs === null) return true
    return shouldAdoptDirectPath(directRttMs, relayRttMs)
  }

  evaluateActiveDirect(directRttMs: number | null, relayRttMs: number | null): ActiveDirectEvaluation {
    if (directRttMs === null || relayRttMs === null) {
      this.consecutiveSlowChecks = 0
      return "keep"
    }
    if (isDirectPathSeverelySlower(directRttMs, relayRttMs)) {
      this.consecutiveSlowChecks = directDemoteConsecutiveChecks
      return "demote"
    }
    if (isDirectPathSlower(directRttMs, relayRttMs)) {
      this.consecutiveSlowChecks += 1
      return this.consecutiveSlowChecks >= directDemoteConsecutiveChecks ? "demote" : "confirm"
    }
    this.consecutiveSlowChecks = 0
    return "keep"
  }
}

export const pathSpeedProbeSamples = 3
const healthRpcRequest = JSON.stringify({ GetDaemonHealth: null })

export type HealthProbeChannel = {
  readonly isOpen: () => boolean
  readonly send: (frame: string) => void
  readonly subscribe: (onFrame: (data: unknown) => void, onClosed: () => void) => () => void
}

export function healthProbeChannelForWebSocket(socket: WebSocket): HealthProbeChannel {
  return {
    isOpen: () => socket.readyState === WebSocket.OPEN,
    send: (frame: string) => socket.send(frame),
    subscribe: (onFrame, onClosed) => {
      const onMessage = (event: MessageEvent) => onFrame(event.data)
      socket.addEventListener("message", onMessage)
      socket.addEventListener("close", onClosed, { once: true })
      socket.addEventListener("error", onClosed, { once: true })
      return () => {
        socket.removeEventListener("message", onMessage)
        socket.removeEventListener("close", onClosed)
        socket.removeEventListener("error", onClosed)
      }
    },
  }
}

/**
 * Measures encrypted `GetDaemonHealth` round-trip latency with identical start
 * (immediately before frame send, after encryption), finish (after decryption
 * and `DaemonHealth` verification), and sample count (`medianMs` of `samples`)
 * across both direct WebRTC/TURN and WebSocket relay carriers.
 */
export async function measureEncryptedHealthRpc(input: {
  readonly channel: HealthProbeChannel
  readonly daemonPublicKey: string
  readonly keypair: RelayKeypair
  readonly target: RelayTarget
  readonly samples?: number
  readonly settleMs?: number
  readonly warmupProbe?: boolean
  readonly timeoutMs?: number
}): Promise<number | null> {
  const {
    channel,
    daemonPublicKey,
    keypair,
    target,
    samples = pathSpeedProbeSamples,
    settleMs = 0,
    warmupProbe = false,
    timeoutMs = 3_000,
  } = input
  if (!channel.isOpen() || !daemonPublicKey) return null
  const runOne = async (): Promise<number | null> => {
    if (!channel.isOpen()) return null
    const requestId = `speed-probe-${Math.random().toString(36).slice(2)}`
    const encrypted = await encryptRelayPayloadWithKeypair(
      daemonPublicKey,
      keypair,
      healthRpcRequest,
    )
    if (!channel.isOpen()) return null
    return await new Promise<number | null>((resolve) => {
      let settled = false
      let startedAt = 0
      const finish = (value: number | null) => {
        if (settled) return
        settled = true
        clearTimeout(timer)
        unsubscribe()
        resolve(value)
      }
      const timer = setTimeout(() => finish(null), timeoutMs)
      const unsubscribe = channel.subscribe(
        (data) => {
          if (typeof data === "string" && !data.includes(requestId)) return
          const opaque = receivedOpaqueRelayFrame(data)
          const frame = (opaque ?? parseFrame<{
            kind?: string
            request_id?: string
            error?: unknown
            encrypted_response?: DecryptableRelayPayload | null
          }>(data)) as {
            kind?: string
            request_id?: string
            error?: unknown
            encrypted_response?: DecryptableRelayPayload | null
          } | null
          if (!frame || frame.kind !== "client_response" || frame.request_id !== requestId) return
          if (frame.error || !frame.encrypted_response || frame.encrypted_response.sender_public_key !== daemonPublicKey) {
            finish(null)
            return
          }
          void decryptRelayPayload(keypair.privateKey, frame.encrypted_response)
            .then((plaintext) => {
              const parsed = JSON.parse(plaintext) as Record<string, unknown>
              finish(parsed && parsed.DaemonHealth !== undefined ? Math.max(0, performance.now() - startedAt) : null)
            })
            .catch(() => finish(null))
        },
        () => finish(null),
      )
      try {
        startedAt = performance.now()
        channel.send(JSON.stringify({
          kind: "client_request",
          request_id: requestId,
          target,
          encrypted_request: encrypted,
        }))
      } catch {
        finish(null)
      }
    })
  }
  try {
    if (settleMs > 0) {
      await new Promise((resolve) => setTimeout(resolve, settleMs))
    }
    if (warmupProbe) {
      if (await runOne() === null) return null
    }
    const count = Math.max(1, Math.floor(samples))
    const rtts: number[] = []
    for (let i = 0; i < count; i += 1) {
      const sample = await runOne()
      if (sample === null) return null
      rtts.push(sample)
    }
    return medianMs(rtts)
  } catch {
    return null
  }
}
