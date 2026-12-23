import { createHash, randomUUID } from "node:crypto"
import WebSocket from "ws"
import {createRelayKeypair, encryptRelayPayload, decryptRelayPayload, type EncryptedRelayPayload, type RelayKeypair} from "./browser-relay-crypto.js"
import { relayPublicKeyFromPrivateKey } from "./relay-crypto.js"
import { RelayFrameReceiver, relayTransportUrl } from "./relay-frame-transport.js"

export type AgentTriggerRelayBootstrap = { relayUrl: string; relayToken: string; relayTokenExpiresAt: string | Date; target: { daemonId?: string; kernelRef: string } }
type Pending = { resolve(value: unknown): void; reject(error: Error): void; lost(): Error; timer: ReturnType<typeof setTimeout> }

class DeliveryUnconfirmed extends Error {
  readonly statusCode = 502
  constructor() { super("delivery unconfirmed; check agent history before sending again") }
}

function refusal(value: unknown): Error {
  const error = value && typeof value === "object" && !Array.isArray(value) ? value as Record<string, unknown> : {}
  const code = Object.hasOwn(error, "code") && typeof error.code === "string" ? error.code : ""
  const message = Object.hasOwn(error, "message") && typeof error.message === "string" ? error.message : ""
  const reason = `${code} ${message}`
  const statusCode = /authorization_denied|unauthoriz|forbidden|permission|admission|not a member|cannot perform.*owned by/i.test(reason) ? 403
    : /not_found|was not found|no longer exists/i.test(reason) ? 404 : 409
  return Object.assign(Error(statusCode === 403 ? "agent access denied" : statusCode === 404 ? "trigger not found" : "agent request refused"), { statusCode })
}

/** A long-lived relay key (the 32 raw private bytes a paired terminal stores) for an ingress the kernel has paired. */
export async function relayKeypairFromPrivateKey(privateKey: Uint8Array): Promise<RelayKeypair> {
  if (!(privateKey instanceof Uint8Array) || privateKey.byteLength !== 32) {
    throw new Error("relay private key must be 32 bytes")
  }
  const publicKeyBase64 = relayPublicKeyFromPrivateKey(Buffer.from(privateKey))
  const point = Buffer.from(publicKeyBase64, "base64")
  const jwk = { kty: "EC", crv: "P-256", d: Buffer.from(privateKey).toString("base64url"), x: point.subarray(1, 33).toString("base64url"), y: point.subarray(33, 65).toString("base64url") }
  return { privateKey: await crypto.subtle.importKey("jwk", jwk, { name: "ECDH", namedCurve: "P-256" }, false, ["deriveBits"]), publicKeyBase64 }
}

/** A relay is reached over wss://; a relay on this machine (self-hosted, loopback) may use ws://. */
export function isSecureRelayUrl(value: string): boolean {
  if (typeof value !== "string") return false
  try {
    const url = new URL(value)
    if (!url.hostname || url.username || url.password) return false
    if (url.protocol === "wss:") return true
    return url.protocol === "ws:" && ["127.0.0.1", "localhost", "[::1]"].includes(url.hostname)
  } catch {
    return false
  }
}

/** A request is sent once. A lost reply must never replay an HTTP firing. */
export class AgentTriggerIngressClient {
  private readonly pending = new Map<string, Pending>()
  private peer: string | null = null
  private receive: Promise<void> = Promise.resolve()
  private closed = false
  private resolveConnected!: () => void
  private rejectConnected!: (error: Error) => void
  private readonly connected = new Promise<void>((resolve, reject) => { this.resolveConnected = resolve; this.rejectConnected = reject })

  private constructor(private readonly socket: WebSocket, private readonly keypair: RelayKeypair, private readonly kernelId: string) {
    const receiver = new RelayFrameReceiver()
    this.socket.on("message", data => {
      this.receive = this.receive.then(async () => {
        const decoded = receiver.receive(data.toString(), receipt => socket.send(receipt))
        if (decoded) await this.message(typeof decoded === "string" ? JSON.parse(decoded) : decoded)
      }).catch(() => { void this.close() })
    })
    this.socket.on("error", () => { void this.close() })
    this.socket.on("close", () => { void this.close() })
  }

  static async connect(kernelId: string, bootstrap: (thumbprint: string) => Promise<AgentTriggerRelayBootstrap>, origin: string, identity?: RelayKeypair): Promise<AgentTriggerIngressClient> {
    // A kernel that has no control plane admits only keys it paired, so a self-hosted ingress brings its paired key.
    const keypair = identity ?? await createRelayKeypair()
    const thumbprint = createHash("sha256").update(keypair.publicKeyBase64, "utf8").digest("hex")
    const grant = await bootstrap(thumbprint)
    if (!isSecureRelayUrl(grant.relayUrl) || grant.target.daemonId !== kernelId) throw Error("agent relay target unavailable")
    const expiresAt = new Date(grant.relayTokenExpiresAt).getTime()
    if (!Number.isFinite(expiresAt) || expiresAt <= Date.now()) throw Error("agent authorization expired")
    const socket = new WebSocket(relayTransportUrl(grant.relayUrl), { origin, maxPayload: 8 * 1024 * 1024, handshakeTimeout: 10_000 })
    const client = new AgentTriggerIngressClient(socket, keypair, kernelId)
    const timer = setTimeout(() => { void client.close() }, 10_000)
    socket.once("open", () => socket.send(JSON.stringify({ kind: "client_connect", auth_token: grant.relayToken, target: { daemon_id: kernelId } })))
    try {
      await client.connected
      return client
    } catch (error) { await client.close(); throw error }
    finally { clearTimeout(timer) }
  }

  /** An ingress invokes its trigger and reads its options and what one visitor of it may read. */
  async send<T = Record<string, unknown>>(request: unknown): Promise<T> {
    const kind = request && typeof request === "object" && !Array.isArray(request) && Object.keys(request).length === 1 ? Object.keys(request)[0]! : ""
    if (!["InvokeAgentTrigger", "ReadAgentTriggerHttpOptions", "ReadAgentTriggerReply", "ReadAgentTriggerTranscript"].includes(kind)) throw Error("Only HTTP trigger invocation is admitted")
    const id = randomUUID()
    if (!this.peer || this.closed) throw Error("agent offline")
    const encrypted_request = (await encryptRelayPayload(this.peer, JSON.stringify({ command_id: id, request }), this.keypair)).payload
    return this.request<T>(id, { kind: "client_request", request_id: id, target: { daemon_id: this.kernelId }, encrypted_request }, kind === "InvokeAgentTrigger")
  }

  // Only a lost invocation reply is an unconfirmed delivery; a lost read is just an offline agent.
  private request<T>(id: string, frame: unknown, delivers: boolean): Promise<T> {
    const lost = () => delivers ? new DeliveryUnconfirmed() : Error("agent offline")
    return new Promise<T>((resolve, reject) => {
      if (this.closed) { reject(Error("agent offline")); return }
      const timer = setTimeout(() => { this.pending.delete(id); reject(lost()) }, 15_000)
      this.pending.set(id, { resolve: value => resolve(value as T), reject, lost, timer })
      this.socket.send(JSON.stringify(frame), error => {
        if (!error) return
        clearTimeout(timer); this.pending.delete(id); reject(lost())
      })
    })
  }

  private async decrypt(payload: EncryptedRelayPayload): Promise<unknown> {
    if (payload.sender_public_key !== this.peer) throw Error("agent relay identity mismatch")
    return JSON.parse(await decryptRelayPayload(this.keypair.privateKey, payload))
  }

  private async message(frame: unknown): Promise<void> {
    if (this.closed || !frame || typeof frame !== "object" || Array.isArray(frame)) return
    const record = frame as Record<string, unknown>
    if (record.kind === "client_connected") {
      const target = record.target as {daemon_id?: string} | undefined
      if (target?.daemon_id !== this.kernelId || typeof record.daemon_public_key !== "string" || (this.peer && this.peer !== record.daemon_public_key)) throw Error("agent relay identity mismatch")
      this.peer = record.daemon_public_key
      this.resolveConnected()
    } else if (record.kind === "client_response") {
      const pending = this.pending.get(String(record.request_id))
      if (!pending) return
      this.pending.delete(String(record.request_id)); clearTimeout(pending.timer)
      if (record.error) { pending.reject(refusal(record.error)); return }
      try {
        const value = record.encrypted_response ? await this.decrypt(record.encrypted_response as EncryptedRelayPayload) : null
        if (value && typeof value === "object" && !Array.isArray(value) && Object.hasOwn(value, "Error")) pending.reject(refusal((value as Record<string, unknown>).Error))
        else pending.resolve(value)
      } catch { pending.reject(pending.lost()) }
    } else if (record.kind === "close") await this.close()
  }

  async close(): Promise<void> {
    if (this.closed) return
    this.closed = true
    this.rejectConnected(Error("agent offline"))
    for (const pending of this.pending.values()) { clearTimeout(pending.timer); pending.reject(pending.lost()) }
    this.pending.clear()
    this.socket.terminate()
  }
}
