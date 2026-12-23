// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import type { MirrorPacket } from "../kernel/browser-mirror.js"
import type { KernelBrowserCommand } from "../kernel/kernel-types-kernel-browser.js"
import { mirrorRequiresVideo } from "./mirror-policy.js"

/** Local admission fences input captured from a retired mirror document. */
export class MirrorAttachmentChanged extends Error {
  constructor(){super("mirror input attachment or document changed")}
}

export class MirrorFlowClosed extends Error {
  constructor(reason:unknown){super("mirror closed",{cause:reason})}
}

/** The reference attachment uses its DPR negotiation binding for input too.
 * Protocol 433 strictly admits DPR only on mirror_subscribe. Normalize the
 * outgoing envelope at the client adapter, without changing shared rendering. */
export function mirrorProtocolRequest(request: unknown): unknown {
  const envelope=request as {KernelBrowser?:{command?:Record<string,unknown>}}
  const command=envelope.KernelBrowser?.command
  if(command?.op!=="mirror_input")return request
  const {device_scale_factor:_,...input}=command
  return {KernelBrowser:{command:input}}
}

/** Kernel admission allows credits and input to overlap. Rebind queued input
 * at dispatch because a typing queue can outlive its captured two-second epoch.
 * Only an explicit no-effect epoch refusal refreshes/retries once. A retry joins
 * an in-flight read; the shared renderer permits one credit through paint. */
export class BrowserMirrorFlow {
  private pendingRead: Promise<MirrorPacket> | undefined
  private queuedRead: Promise<MirrorPacket> | undefined
  private readonly activeReads = new Set<Promise<MirrorPacket>>()
  private pendingWheelAdmission: Promise<void> | undefined
  private observed: MirrorPacket | undefined
  private wheelNeedsRead = false
  private closed = false
  private closedReason: unknown
  constructor(
    private readonly send: (request: unknown) => Promise<unknown>,
    private readonly next: (options?: { behind?: boolean }) => Promise<MirrorPacket>,
  ) {}

  request(request: unknown): Promise<unknown> {
    const normalized = mirrorProtocolRequest(request)
    const command = (normalized as { KernelBrowser?: { command?: KernelBrowserCommand } }).KernelBrowser?.command
    if (command?.op !== "mirror_input") return this.send(normalized)
    return (async () => {
      try {
        const wheel=command.action.kind==="scroll"||command.action.kind==="coordinate"&&command.action.input.kind==="scroll"
        const dispatch = async () => {
          // DOM mutation publishes the renderer's epoch before font/image
          // settlement resolves the read. Admit that visible gesture only after
          // its pending observation completes, then keep the usual exact
          // attachment/document fence. This schedules its first send only.
          while(!this.closed&&this.pendingRead&&command.sequence>(this.observed?.sequence??0))await this.pendingRead
          if(!wheel)return this.send({KernelBrowser:{command:this.bindInput(command)}})
          // Relative scrolling uses the newly painted epoch. Keep the read side
          // idle only through its protected admission/effect, so a concurrent
          // snapshot cannot retire the very geometry being checked. No click,
          // text or navigation effect is replayed by this scheduling fence.
          while(!this.closed&&(this.pendingWheelAdmission||this.activeReads.size>0||this.wheelNeedsRead)){
            if(this.pendingWheelAdmission){await this.pendingWheelAdmission;continue}
            if(this.activeReads.size>0){await Promise.allSettled([...this.activeReads]);continue}
            // A physical wheel ACK can precede Chromium's viewport update. The
            // prior painted credit therefore cannot admit the next relative
            // wheel: resample after that effect, with the same live geometry fence.
            await this.advance()
          }
          let release!:()=>void
          const admitted=new Promise<void>(resolve=>{release=resolve})
          this.pendingWheelAdmission=admitted
          try{const result=await this.send({KernelBrowser:{command:this.bindInput(command)}});this.wheelNeedsRead=true;return result}
          finally{if(this.pendingWheelAdmission===admitted)this.pendingWheelAdmission=undefined;release()}
        }
        try { return await dispatch() }
        catch (error) {
          // Only an explicit pre-dispatch epoch refusal is safe to replay.
          // Generic failures/timeouts may follow an effect and must not retry.
          if (!(error instanceof Error) || !/\bMP-11: stale mirror input epoch\b/.test(error.message)) throw error
          await this.advance()
          return await dispatch()
        }
      } catch (error) { this.closed = true; this.closedReason??=error; throw error }
    })()
  }

  advance(): Promise<MirrorPacket> {
    if(this.pendingWheelAdmission)return this.pendingWheelAdmission.then(()=>this.advance())
    if (this.pendingRead) return this.pendingRead
    this.wheelNeedsRead = false
    const pending = this.read().finally(() => {
      this.activeReads.delete(pending)
      if (this.pendingRead === pending) this.pendingRead = undefined
    })
    this.activeReads.add(pending)
    this.pendingRead = pending
    return pending
  }
  /** A key written while a read is in flight queues its echo read right behind
   * that read; a 516 kernel orders the queued read after the key. */
  readBehind(): void {
    if (this.closed || !this.pendingRead || this.queuedRead || this.pendingWheelAdmission) return
    const queued: Promise<MirrorPacket> = this.read({ behind: true }).finally(() => {
      this.activeReads.delete(queued)
      if (this.pendingRead === queued) this.pendingRead = undefined
      if (this.queuedRead === queued) this.queuedRead = undefined
    })
    queued.catch(() => {})
    this.activeReads.add(queued)
    this.queuedRead = queued
    this.pendingRead = queued
  }
  close(): void { this.closed = true }

  private isStalePacket(packet: MirrorPacket): boolean {
    const prev = this.observed
    return !!prev
      && packet.subscription_id === prev.subscription_id
      && packet.tab_id === prev.tab_id
      && packet.generation === prev.generation
      && packet.sequence < prev.sequence
  }

  private async read(options?: { behind?: boolean }): Promise<MirrorPacket> {
    if (this.closed) throw new MirrorFlowClosed(this.closedReason)
    try {
      const packet = await this.next(options) // includes validation, diff application and paint
      if (!this.isStalePacket(packet)) this.observed = packet
      if (mirrorRequiresVideo(packet)) this.closed = true
      return packet
    } catch (error) { this.closed = true; this.closedReason??=error; throw error }
  }

  private bindInput(command: Extract<KernelBrowserCommand, { op: "mirror_input" }>): KernelBrowserCommand {
    const epoch = this.observed
    if(this.closed)throw new MirrorFlowClosed(this.closedReason)
    if (!epoch || command.subscription_id !== epoch.subscription_id
      || command.tab_id !== epoch.tab_id || command.generation !== epoch.generation
      || command.document_id !== epoch.document_id || command.sequence > epoch.sequence) {
      throw new MirrorAttachmentChanged()
    }
    return { ...command, sequence: epoch.sequence }
  }
}
