// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
import { copyDisplayReceive } from "./browser-display-receive-timing.js"
import { browserDisplayBinaryEventMinimumProtocol } from "./relay-display-event.js"
import { decryptRelayEvent, decryptRelayPayload } from "./relay-crypto.js"
import type { KernelEvent } from "./browser-kernel-events.js"
import type { RelayEventFrame } from "./browser-kernel-transport.js"

type Credit = { after: number; expires: number }
type Stream = { key: CryptoKey; expires: number; credits: Map<unknown, Credit>; seen: Set<number>; latest: number }
const creditWindow = 8
const alwaysCurrent = () => true
const noCredit = Symbol("noCredit")

function matchingCreditKey(stream: Stream, sequence: number, now: number): unknown {
  for (const [request, credit] of stream.credits) {
    if (credit.expires >= now && sequence > credit.after && sequence <= credit.after + creditWindow) return request
  }
  return noCredit
}

/** one registered sender key admits all outstanding display credits.
 * Sequence/credit windows stay bounded; these transient events never use cursors. */
export class BrowserKernelDisplayEvents {
  private streams = new Map<string, Stream>()
  private registeredStreams = new Map<string, {key: CryptoKey; latest: number; seen: Set<number>}>()
  constructor(private readonly emit: (event: KernelEvent) => void, private readonly decrypt = decryptRelayPayload) {}
  prepared(request: unknown, key: CryptoKey): void | ((restorePrevious: boolean) => void) {
    const command = (request as {KernelBrowser?: {command?: {op?: string; subscription_id?: string; after_sequence?: number}}})?.KernelBrowser?.command
    if (!command?.subscription_id) return
    const id = command.subscription_id
    if (command.op === "unsubscribe") { this.streams.delete(id); this.registeredStreams.delete(id); return }
    if (command.op !== "display_next") return
    if (!Number.isSafeInteger(command.after_sequence) || command.after_sequence! < 0) throw new Error("Invalid browser display credit")
    const now = Date.now()
    for (const [id, stream] of this.streams) if (stream.expires < now) this.streams.delete(id)
    if (this.streams.size >= 8 && !this.streams.has(id)) throw new Error("Browser display credit limit")
    const previous = this.streams.get(id)
    const stream = previous?.key === key ? previous : {key, expires: now + 60_000, credits: new Map<unknown, Credit>(), seen: new Set<number>(), latest: 0}
    this.streams.set(id, stream)
    stream.expires = now + 60_000
    for (const [request, credit] of stream.credits) if (credit.expires < now) stream.credits.delete(request)
    const priorCredit = stream.credits.get(request)
    const credit = priorCredit ?? {after: command.after_sequence!, expires: stream.expires}
    // No-change receipts produce no event. Retain at most the protocol's eight
    // newest credits, and replay the same request without admitting it twice.
    if (!priorCredit && stream.credits.size >= creditWindow) stream.credits.delete(stream.credits.keys().next().value)
    stream.credits.set(request, credit)
    return restorePrevious => {
      if (this.streams.get(id) !== stream) return
      if (restorePrevious && previous && previous !== stream && previous.expires >= Date.now()) this.streams.set(id, previous)
      else if (!(restorePrevious && priorCredit) && stream.credits.get(request) === credit) stream.credits.delete(request)
    }
  }
  async handle(frame:RelayEventFrame,daemonPublicKey:string|null,registeredKey?:CryptoKey,protocol?:number,isCurrent:()=>boolean=alwaysCurrent):Promise<void> {
    const stream=this.streams.get(frame.subscription_id),sequence=frame.event_id
    const admitCredit=():unknown=>{
      if(!stream)return noCredit
      const now=Date.now()
      if(stream.expires<now||!Number.isSafeInteger(sequence)||sequence<=Math.max(0,stream.latest-creditWindow)||stream.seen.has(sequence))return noCredit
      return matchingCreditKey(stream,sequence,now)
    }
    if((!registeredKey&&admitCredit()===noCredit)||frame.encrypted_event.sender_public_key!==daemonPublicKey)return
    let registered = registeredKey ? this.registeredStreams.get(frame.subscription_id) : undefined
    if (registeredKey && registered?.key !== registeredKey) {
      if (this.registeredStreams.size >= 8 && !registered) throw new Error("Browser display registration limit")
      registered = {key: registeredKey, latest: 0, seen: new Set<number>()}
      this.registeredStreams.set(frame.subscription_id, registered)
    }
    const registeredAdmitted = () => !!registered && isCurrent()
      && this.registeredStreams.get(frame.subscription_id) === registered
      && Number.isSafeInteger(sequence) && sequence > Math.max(0, registered.latest - creditWindow)
      && !registered.seen.has(sequence)
    if (registeredKey && !registeredAdmitted()) return
    const key=registeredKey??stream!.key
    const decoded=(protocol??0)>=browserDisplayBinaryEventMinimumProtocol
      ?await decryptRelayEvent(key,frame.encrypted_event)
      :JSON.parse(await this.decrypt(key,frame.encrypted_event))
    const event=decoded as {event:string;subscription_id:string;frame:Record<string,unknown>}
    const matchedCredit = registeredKey ? noCredit : this.streams.get(frame.subscription_id) === stream ? admitCredit() : noCredit
    if(!registeredKey&&matchedCredit===noCredit)return
    if(registeredKey&&!registeredAdmitted())return
    if(event.event!=="kernel_browser_frame"||event.subscription_id!==frame.subscription_id||event.frame.subscription_id!==frame.subscription_id||event.frame.sequence!==sequence)throw new Error("Invalid browser display event")
    if(!registeredKey) {
      stream!.credits.delete(matchedCredit);stream!.latest=Math.max(stream!.latest,sequence);stream!.seen.add(sequence)
      for(const seen of stream!.seen)if(seen<=stream!.latest-creditWindow)stream!.seen.delete(seen)
    }

    if (registered) {
      registered.latest = Math.max(registered.latest, sequence); registered.seen.add(sequence)
      for (const seen of registered.seen) if (seen <= registered.latest - creditWindow) registered.seen.delete(seen)
    }
    copyDisplayReceive(frame, event.frame)
    this.emit(event)
  }
  /** Review c#368 @da177bfe4 P2: a released delivery registration (a Room display resumed on a new
   * control socket gets a fresh subscription) frees its entry; its route already stopped delivering. */
  retire(id: string): void { this.streams.delete(id); this.registeredStreams.delete(id) }
  clear(): void { this.streams.clear(); this.registeredStreams.clear() }
}
