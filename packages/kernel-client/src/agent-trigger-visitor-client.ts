import { connectRelaySocket, createRelayKeypair, decryptRelayPayload, encryptRelayPayload, relayPublicKeyThumbprint, type EncryptedRelayPayload, type RelayKeypair } from "./browser-relay-crypto.js"
import { isSecureRelayUrl } from "./relay-frame-transport.js"

/** What a stranger's browser gets for one public address: a relay ticket of the kind `visitor`, bound to its key, and where it leads. */
export type VisitorTicket = { relayUrl: string; relayToken: string; relayTokenExpiresAt: string; kernelId: string; sessionId: string; triggerId: string }
export type VisitorAddress = { session_id: string; trigger_id: string }

/** The message may have arrived: it is never sent again by itself. */
export class VisitorMessageUnconfirmed extends Error {
  constructor() { super("The connection broke. Look here in a moment whether your message arrived before you send it again.") }
}
/** The machine, or whoever gives out the tickets, answered and refused: asking again at once changes nothing. */
export class VisitorRequestRefused extends Error {
  constructor(readonly code: string, message = "This page does not answer now. Its owner may have closed it.") { super(message) }
}
const unreachable = () => Error("The agent's machine cannot be reached now.")

type Pending = { resolve(value: unknown): void; reject(error: Error): void; lost(): Error }
type Link = { socket: WebSocket; kernelId: string; peer: string; address: VisitorAddress; expiresAt: number; pending: Map<string, Pending> }

const REQUEST_MS = 30_000
/** A ticket is renewed this long before it ends, so that no request is on its way with an old one. */
const RENEW_MS = 30_000

/**
 * The connection of a browser without an account. It reads and sends through the relay to the machine itself; whoever gives
 * out the ticket learns the address and the key, never a message. The machine answers only this page's requests on it.
 */
export class AgentTriggerVisitorClient {
  private link: Promise<Link> | null = null
  private identity: Promise<RelayKeypair> | null = null
  constructor(private readonly ticket: (publicKeyThumbprint: string) => Promise<VisitorTicket>) {}

  /** A read; it is asked once more over a new connection when the first one broke. */
  async read<T>(request: (address: VisitorAddress) => Record<string, unknown>): Promise<T> {
    try { return await this.request<T>(request, unreachable) }
    catch (error) {
      if (error instanceof VisitorRequestRefused) throw error
      return this.request<T>(request, unreachable)
    }
  }

  /** A message, or one sent again: it goes out once. */
  send<T>(request: (address: VisitorAddress) => Record<string, unknown>): Promise<T> {
    return this.request<T>(request, () => new VisitorMessageUnconfirmed())
  }

  close(): void {
    const link = this.link
    this.link = null
    void link?.then(({ socket }) => socket.close(), () => {})
  }

  private async request<T>(build: (address: VisitorAddress) => Record<string, unknown>, lost: () => Error): Promise<T> {
    const keypair = await (this.identity ??= createRelayKeypair())
    const link = await this.connected(keypair)
    const id = crypto.randomUUID()
    const { payload } = await encryptRelayPayload(link.peer, JSON.stringify({ command_id: id, request: build(link.address) }), keypair)
    return new Promise<T>((resolve, reject) => {
      if (link.socket.readyState !== WebSocket.OPEN) { reject(unreachable()); return }
      const timer = setTimeout(() => { link.pending.delete(id); reject(lost()) }, REQUEST_MS)
      const settle = <V>(done: (value: V) => void) => (value: V) => { clearTimeout(timer); link.pending.delete(id); done(value) }
      link.pending.set(id, { resolve: settle(value => resolve(value as T)), reject: settle(reject), lost })
      link.socket.send(JSON.stringify({ kind: "client_request", request_id: id, target: { daemon_id: link.kernelId }, encrypted_request: payload }))
    })
  }

  private async connected(keypair: RelayKeypair): Promise<Link> {
    const known = this.link
    if (known) {
      const link = await known.catch(() => null)
      if (link && link.socket.readyState === WebSocket.OPEN && link.expiresAt - RENEW_MS > Date.now()) return link
      if (this.link === known) {
        this.link = null
        // Requests on their way still get their answers; the relay ends that connection with its ticket.
        if (link && !link.pending.size) link.socket.close()
      }
    }
    return (this.link ??= this.connect(keypair))
  }

  private async connect(keypair: RelayKeypair): Promise<Link> {
    const ticket = await this.ticket(await relayPublicKeyThumbprint(keypair.publicKeyBase64))
    const expiresAt = Date.parse(ticket.relayTokenExpiresAt)
    if (!isSecureRelayUrl(ticket.relayUrl) || !ticket.kernelId || !(expiresAt > Date.now())) throw unreachable()
    const { socket, receive } = await connectRelaySocket(ticket.relayUrl, false).catch(() => { throw unreachable() })
    const pending = new Map<string, Pending>()
    const end = () => { for (const waiting of [...pending.values()]) waiting.reject(waiting.lost()) }
    return new Promise<Link>((resolve, reject) => {
      const timer = setTimeout(() => socket.close(), 10_000)
      let peer = ""
      const message = async (frame: Record<string, unknown>) => {
        if (frame.kind === "client_connected") {
          const target = frame.target as { daemon_id?: string } | undefined
          if (peer || target?.daemon_id !== ticket.kernelId || typeof frame.daemon_public_key !== "string" || !frame.daemon_public_key) { socket.close(); return }
          peer = frame.daemon_public_key
          clearTimeout(timer)
          resolve({ socket, kernelId: ticket.kernelId, peer, address: { session_id: ticket.sessionId, trigger_id: ticket.triggerId }, expiresAt, pending })
        } else if (frame.kind === "client_response") {
          const waiting = pending.get(String(frame.request_id))
          if (!waiting) return
          const error = frame.error as { code?: unknown } | null | undefined
          if (error) { waiting.reject(new VisitorRequestRefused(String(error.code ?? ""))); return }
          let answer: { Error?: { code?: unknown } | null } | null
          try { answer = JSON.parse(await decryptRelayPayload(keypair.privateKey, frame.encrypted_response as EncryptedRelayPayload, peer)) }
          catch { waiting.reject(waiting.lost()); return }
          if (answer && typeof answer === "object" && Object.hasOwn(answer, "Error")) waiting.reject(new VisitorRequestRefused(String(answer.Error?.code ?? "")))
          else waiting.resolve(answer)
        } else if (frame.kind === "close") socket.close()
      }
      socket.onmessage = event => {
        try {
          const text = receive(event.data)
          if (typeof text === "string") void message(JSON.parse(text) as Record<string, unknown>)
        } catch { socket.close() }
      }
      socket.onclose = () => { clearTimeout(timer); end(); reject(unreachable()) }
      socket.send(JSON.stringify({ kind: "client_connect", auth_token: ticket.relayToken, target: { daemon_id: ticket.kernelId } }))
    })
  }
}
