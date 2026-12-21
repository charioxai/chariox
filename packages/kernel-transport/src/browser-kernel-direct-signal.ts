// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
import { LocalDirectSecurityError } from "./browser-kernel-local-relay-request.js"
import {
  decryptRelayPayload, encryptRelayPayloadWithKeypair,
  type EncryptedRelayPayload, type RelayKeypair,
} from "./relay-crypto.js"

export type DirectSignal = {
  readonly url: string
  readonly publicKey: string
  readonly admission: string
  readonly network: "lan" | "wan"
}

export const screenSignalProtocol = 1045
export type IcePhase = "host" | "stun" | "turn"

export function screenIceAttempts(servers: readonly RTCIceServer[], network: DirectSignal["network"]) {
  const attempts: { phase: IcePhase; servers: RTCIceServer[]; budgetMs: number }[] = [
    { phase: "host", servers: [], budgetMs: network === "lan" ? 400 : 800 },
  ]
  // A single ICE entry can mix STUN and TURN URLs. Separate them before
  // creating a peer so discovery alone cannot allocate a TURN relay.
  const stun: RTCIceServer[] = []
  const turn: RTCIceServer[] = []
  for (const server of servers) {
    for (const url of [server.urls].flat()) {
      if (/^stuns?:/i.test(url)) stun.push({ urls: url })
      if (/^turns?:/i.test(url)) turn.push({ ...server, urls: url })
    }
  }
  if (stun.length) attempts.push({ phase: "stun", servers: stun, budgetMs: turn.length ? 900 : 1_800 })
  if (turn.length) attempts.push({ phase: "turn", servers: turn, budgetMs: stun.length ? 900 : 1_800 })
  return attempts
}

const maxEnvelopeBytes = 16 * 1024

async function readEnvelope(response: Response): Promise<EncryptedRelayPayload> {
  const reader = response.body?.getReader()
  if (!reader) throw new Error("Missing direct answer")
  const bytes = new Uint8Array(maxEnvelopeBytes)
  let length = 0
  for (;;) {
    const { done, value } = await reader.read()
    if (done) break
    if (value.length > bytes.length - length) {
      await reader.cancel()
      throw new LocalDirectSecurityError("Direct answer too large")
    }
    bytes.set(value, length)
    length += value.length
  }
  return JSON.parse(new TextDecoder().decode(bytes.subarray(0, length)))
}

/** Exchange one sealed offer. The browser never sends cookies or a relay token to the advertised address. */
export async function signalScreen(route: DirectSignal, keypair: RelayKeypair, target: string, offer: string, ice: IcePhase, signal?: AbortSignal) {
  const url = new URL(route.url)
  if (url.protocol !== "https:" || url.username || url.password || url.search || url.hash || url.pathname !== "/direct/v1/signal") {
    throw new LocalDirectSecurityError("Invalid direct signalling address")
  }
  const envelope = await encryptRelayPayloadWithKeypair(route.publicKey, keypair,
    JSON.stringify({ kind: "screen_offer_v1", target, admission: route.admission, ice, offer }))
  const body = JSON.stringify(envelope)
  if (body.length > maxEnvelopeBytes) throw new Error("Direct offer too large")
  const timeout = AbortSignal.timeout(1_800)
  const response = await fetch(url.href, {
    method: "POST", credentials: "omit", redirect: "error", cache: "no-store",
    referrerPolicy: "no-referrer", body, signal: signal ? AbortSignal.any([signal, timeout]) : timeout,
  })
  if (!response.ok) {
    await response.body?.cancel()
    throw new Error("Direct signalling unavailable")
  }
  const answer = await readEnvelope(response)
  if (answer.sender_public_key !== route.publicKey) throw new LocalDirectSecurityError("Wrong direct answer key")
  const decoded = JSON.parse(await decryptRelayPayload(keypair.privateKey, answer))
  if (decoded.kind !== "screen_answer_v1" || decoded.offer_nonce !== envelope.nonce) {
    throw new LocalDirectSecurityError("Direct answer does not match the offer")
  }
  return decoded.LocalBrowserConnectIssued as unknown
}
