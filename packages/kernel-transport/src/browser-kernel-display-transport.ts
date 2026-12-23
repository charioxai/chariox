// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
import { copyDisplayReceive } from "./browser-display-receive-timing.js"
import { isRetiredBrowserLifecycleFailure } from "./browser-kernel-errors.js"
import { createRelayKeypair, type RelayKeypair } from "./relay-crypto.js"
import type { BrowserKernelRequestCorrelation, KernelSocketLane } from "./browser-kernel-request-correlation.js"
import type { RelayEventFrame, RelayTarget } from "./browser-kernel-transport.js"

export type BrowserDisplayRecovery = {binding:Record<string,unknown>;release:()=>Promise<void>;activate:()=>Promise<void>}

type DisplayBinding = {
  id: string; generation: number; keypair: RelayKeypair; target: string; peer: string
  socket?: WebSocket; relayId?: string; ready?: Promise<void>; lastCredit: number; eventPeer: string; requireResumeAfterDisconnect: boolean
  role: "chrome" | "page"
  active?:boolean; held?:RelayEventFrame[]; heldBytes?:number
}

/** Row 1448: pictures and what the viewer sends for them share one socket, and the person's clicks and keys take another.
 * On a line with jitter or loss a click waited behind every small confirmation written before it. */
export const browserDisplayLane = "inventory_event" satisfies KernelSocketLane

const displayStreamOps = new Set(["display_next", "display_ack"])
/** Requests that belong to a registered display's own socket. */
export function isDisplayStreamRequest(request: unknown): boolean {
  const op = (request as {KernelBrowser?:{command?:{op?:unknown}}} | null)?.KernelBrowser?.command?.op
  return typeof op === "string" && displayStreamOps.has(op)
}

/** Delivery registration only. The kernel owns the stream and actor admission.
 * Registration and credits share the display lane's socket and one sender keypair;
 * fresh relay IDs fence events from a retired socket without session cursors. */
export class BrowserKernelDisplayTransport {
  private displays = new Map<string, DisplayBinding>()
  private routes = new Map<string, DisplayBinding>()
  private targetStrings = new WeakMap<RelayTarget, string>()
  private revision = 0
  private targetKey(target: RelayTarget): string {
    let serialized = this.targetStrings.get(target)
    if (serialized === undefined) {
      serialized = JSON.stringify(target)
      this.targetStrings.set(target, serialized)
    }
    return serialized
  }
  constructor(private readonly deps: {
    ensureSocket(): Promise<WebSocket>; daemonPublicKey(): string | null; target(): RelayTarget
    createRelayKeypair?: () => Promise<RelayKeypair>
    pending: BrowserKernelRequestCorrelation
    handleEvent(frame: RelayEventFrame, peer: string | null, key: CryptoKey, isCurrent: () => boolean): Promise<void>
    released?(id: string): void
  }) {}

  async register(id: string, generation: number, beforeWrite = () => {}, options: {peerPublicKey?: string; requireResumeAfterDisconnect?: boolean; role?: "chrome" | "page"} = {}): Promise<() => Promise<void>> {
    const revision=this.revision
    if(this.displays.size>=8||this.displays.has(id))throw Error("Browser display registration limit")
    const socket=await this.deps.ensureSocket(),peer=this.deps.daemonPublicKey(),target=this.targetKey(this.deps.target())
    if(!peer)throw Error("Browser display daemon key missing")
    const binding:DisplayBinding={id,generation,keypair:await (this.deps.createRelayKeypair ?? createRelayKeypair)(),target,peer,lastCredit:0,eventPeer:options.peerPublicKey??peer,requireResumeAfterDisconnect:options.requireResumeAfterDisconnect??false,role:options.role??"page"}
    beforeWrite()
    if(revision!==this.revision)throw Error("Browser display client closed")
    if(this.displays.size>=8||this.displays.has(id))throw Error("Browser display registration limit")
    this.displays.set(id,binding)
    try {await this.ensureRegistered(binding,socket,beforeWrite)}
    catch(error){await this.release(binding);throw error}
    return ()=>this.release(binding)
  }

  /**535: one fresh delivery registration invokes525 resume, worker attach and credit. */
  async resumeRegister(id:string,generation:number,beforeWrite=()=>{},options:{peerPublicKey?:string;role?:"chrome"|"page"}={}):Promise<BrowserDisplayRecovery> {
    const revision=this.revision
    if(this.displays.size>=8||this.displays.has(id))throw Error("Browser display registration limit")
    const socket=await this.deps.ensureSocket(),peer=this.deps.daemonPublicKey()
    if(!peer)throw Error("Browser display daemon key missing")
    const role=options.role??"page"
    const binding:DisplayBinding={id,generation,keypair:await(this.deps.createRelayKeypair??createRelayKeypair)(),target:this.targetKey(this.deps.target()),peer,lastCredit:0,eventPeer:options.peerPublicKey??peer,requireResumeAfterDisconnect:true,role,socket,relayId:`kb-${role}:${crypto.randomUUID()}`,active:false,held:[],heldBytes:0}
    beforeWrite()
    if(revision!==this.revision||this.displays.size>=8||this.displays.has(id))throw Error("Browser display client closed or registration limit")
    this.displays.set(id,binding);this.routes.set(binding.relayId!,binding)
    try {
      const ready=this.exchange(binding,socket,"BrowserDisplayResume",()=>{
        this.assertBinding(binding,socket);beforeWrite()
        return {kind:"client_subscribe",subscription_id:binding.relayId,target:this.deps.target(),session_id:id,attachment_id:String(generation),client_public_key:binding.keypair.publicKeyBase64,subscription_scope:"kernel_browser_display_resume",resume_from_event_id:null}
      })
      binding.ready=ready.then(()=>{},()=>{})
      const response=await ready as {display_attached?:boolean;binding?:Record<string,unknown>}
      this.assertBinding(binding,socket)
      const next=response.binding
      if(!response.display_attached||!next||typeof next.subscription_id!=="string"||!next.subscription_id||next.subscription_id.length>256||next.subscription_id===id||next.generation!==generation||next.resumed!==true||this.displays.has(next.subscription_id))throw Error("Browser display recovery registration refused")
      this.displays.delete(id);binding.id=next.subscription_id;this.displays.set(binding.id,binding)
      binding.ready=undefined;binding.lastCredit=Date.now()
      return {binding:next,release:()=>this.release(binding),activate:async()=>{
        this.assertBinding(binding,socket)
        binding.active=true
        const held=binding.held??[];binding.held=[];binding.heldBytes=0
        for(const frame of held)await this.handle(frame,binding.peer)
      }}
    } catch(error) { await this.release(binding);throw error }
  }

  async keyForRequest(request: unknown, socket: WebSocket, beforeWrite: () => void): Promise<RelayKeypair | undefined> {
    const command=(request as {KernelBrowser?:{command?:{op?:string;subscription_id?:string;generation?:number}}})?.KernelBrowser?.command
    // protocol 475 acknowledgements use the subscription's own
    // sender key (the kernel binds the push pump to it) and renew delivery.
    if(command?.op!=="display_next"&&command?.op!=="display_ack")return undefined
    const binding=this.displays.get(command.subscription_id!)
    if(!binding||binding.generation!==command.generation){this.rejectCredits(command.subscription_id!,"Browser display registration required");throw Error("Browser display registration required")}
    await this.ensureRegistered(binding,socket,beforeWrite)
    this.assertBinding(binding,socket)
    binding.lastCredit=Date.now()
    return binding.keypair
  }

  async handle(frame: RelayEventFrame, peer: string | null): Promise<void> {
    const binding=this.routes.get(frame.subscription_id)
    if(!binding||binding.peer!==peer||this.displays.get(binding.id)!==binding)return
    if(binding.active===false){
      const size=frame.encrypted_event.ciphertext.length
      if((binding.held?.length??0)>=8||(binding.heldBytes??0)+size>8*1024*1024)throw Error("Browser display registration receive window exceeded")
      binding.held!.push(frame);binding.heldBytes=(binding.heldBytes??0)+size;return
    }
    if(binding.ready)return
    const admittedFrame = {...frame,subscription_id:binding.id}
    copyDisplayReceive(frame, admittedFrame)
    await this.deps.handleEvent(admittedFrame,binding.eventPeer,binding.keypair.privateKey, () => this.routes.get(frame.subscription_id) === binding && this.displays.get(binding.id) === binding && !binding.ready)
  }

  owns(relayId: string): boolean { return this.routes.has(relayId) }

  disconnected(): boolean {
    // Registrations have no command envelope and cannot replay as control RPCs.
    this.deps.pending.rejectWhere(p=>p.requestKind==="BrowserDisplaySubscribe"||p.requestKind==="BrowserDisplayUnsubscribe"||p.requestKind==="BrowserDisplayResume","Browser display connection changed")
    this.routes.clear();for(const binding of this.displays.values()){binding.held=[];binding.heldBytes=0}
    return this.displays.size > 0
  }
  clear(): void {this.revision++;for(const id of this.displays.keys())this.rejectCredits(id,"Browser display client closed");this.displays.clear();this.routes.clear();this.disconnected()}

  private assertBinding(binding: DisplayBinding, socket: WebSocket): void {
    if(socket.readyState!==WebSocket.OPEN)throw Error("Browser display socket closed")
    if(this.displays.get(binding.id)!==binding
      ||binding.peer!==this.deps.daemonPublicKey()||binding.target!==this.targetKey(this.deps.target())){
      this.rejectCredits(binding.id,"Browser display attachment or target changed")
      throw Error("Browser display attachment or target changed")
    }
  }

  private async ensureRegistered(binding: DisplayBinding, socket: WebSocket, beforeWrite: () => void): Promise<void> {
    this.assertBinding(binding,socket)
    if(binding.requireResumeAfterDisconnect && binding.socket && binding.socket!==socket)throw Error("Room display resume required")
    if(binding.socket===socket&&binding.lastCredit>Date.now()-45_000&&!binding.ready)return
    if(binding.ready){await binding.ready;this.assertBinding(binding,socket);if(binding.socket===socket)return}
    if(binding.relayId)this.routes.delete(binding.relayId)
    const relayId=binding.socket===socket&&binding.relayId?binding.relayId:`kb-${binding.role}:${crypto.randomUUID()}`
    binding.socket=socket
    binding.relayId=relayId
    // PERF_AUDIT 4.2.3 (540): the kernel's pump may push its first frame right behind the response;
    // the route holds it until the response is read instead of dropping it.
    binding.active=false;binding.held=[];binding.heldBytes=0;this.routes.set(relayId,binding)
    const ready=this.exchange(binding,socket,"BrowserDisplaySubscribe",()=>{
      this.assertBinding(binding,socket);beforeWrite()
      return {kind:"client_subscribe",subscription_id:relayId,target:this.deps.target(),session_id:binding.id,attachment_id:String(binding.generation),client_public_key:binding.keypair.publicKeyBase64,subscription_scope:"kernel_browser_display",resume_from_event_id:null}
    }).then(response=>{
      this.assertBinding(binding,socket)
      if(!(response as {display_attached?:boolean})?.display_attached)throw Error("Browser display registration refused")
      if(binding.relayId!==relayId)throw Error("Browser display registration superseded")
      binding.lastCredit=Date.now()
    })
    binding.ready=ready
    try {await ready}
    catch(error){if(this.routes.get(relayId)===binding)this.routes.delete(relayId);binding.held=[];binding.heldBytes=0;throw error}
    finally {if(binding.ready===ready)binding.ready=undefined}
    binding.active=true
    const held=binding.held??[];binding.held=[];binding.heldBytes=0
    for(const frame of held)await this.handle(frame,binding.peer)
  }

  private exchange(binding: DisplayBinding, socket: WebSocket, kind: string, frame: () => object): Promise<unknown> {
    const requestId=crypto.randomUUID()
    return new Promise((resolve,reject)=>{
      const expectedFailure=kind==="BrowserDisplayUnsubscribe"
        ? (_message:string,code?:string|null)=>code==="subscription_not_found"
        : kind==="BrowserDisplaySubscribe"||kind==="BrowserDisplayResume"
          ? isRetiredBrowserLifecycleFailure
          : undefined
      this.deps.pending.register({lane:browserDisplayLane,requestId,requestKind:kind,...(expectedFailure?{expectedFailure}:{}),resolve,reject,relayPrivateKey:binding.keypair.privateKey,relayDaemonPublicKey:binding.peer,timeoutMs:30_000,timeoutMessage:"Browser display registration timed out"})
      try {socket.send(JSON.stringify({...frame(),request_id:requestId}))}
      catch(error){this.deps.pending.delete(requestId);reject(error)}
    })
  }

  private async release(binding: DisplayBinding): Promise<void> {
    if(this.displays.get(binding.id)!==binding)return
    this.displays.delete(binding.id)
    binding.held=[];binding.heldBytes=0
    this.deps.released?.(binding.id)
    this.rejectCredits(binding.id,"Browser display closed")
    if(binding.relayId)this.routes.delete(binding.relayId)
    const socket=binding.socket,relayId=binding.relayId
    if(!socket||socket.readyState!==WebSocket.OPEN||!relayId)return
    await this.exchange(binding,socket,"BrowserDisplayUnsubscribe",()=>({kind:"client_unsubscribe",subscription_id:relayId,client_public_key:binding.keypair.publicKeyBase64})).catch(()=>{})
  }

  private rejectCredits(id: string, message: string): void {
    this.deps.pending.rejectWhere(p=>{
      const c=(p.request as {KernelBrowser?:{command?:{op?:string;subscription_id?:string}}})?.KernelBrowser?.command
      return (c?.op==="display_next"||c?.op==="display_ack")&&c.subscription_id===id
    },message)
  }
}
