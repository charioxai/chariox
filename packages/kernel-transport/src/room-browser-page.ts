// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
import type { RoomBrowserBinding, RoomBrowserRegion } from "./room-display-types.js"
import {
  getRoomEnvironmentStateRequest, parseRoomEnvironmentStateResponse,
  parseRoomEnvironmentTakeoverResponse, requestRoomEnvironmentInputTakeoverRequest,
  submitRoomEnvironmentActionRequest, parseRoomEnvironmentActionSubmittedResponse,
  releaseRoomEnvironmentInputRequest, parseRoomEnvironmentReleaseResponse,
  type RoomEnvironmentSnapshot, type RoomEnvironmentHumanAction, type RoomEnvironmentInputTarget,
} from "./room-environment-requests.js"

import { readRoomBrowserPresentation, roomBrowserAction, RoomBrowserPresentationChanged, sameRoomBrowserPresentation, type RoomBrowserPresentation } from "./room-browser-presentation.js"

export type RoomPageClient = {
  readonly localDaemonProtocolVersion?: number
  send<T>(request: unknown): Promise<T>
}
export type RoomPageFrame = {
  readonly runtimeGeneration: number
  readonly viewportRevision: number
  readonly documentRevision: number
}
const targetKey=(target:RoomEnvironmentInputTarget)=>target.kind==="desktop"?"desktop":`tab:${target.id}`
const sameTarget=(a:RoomEnvironmentInputTarget,b:RoomEnvironmentInputTarget)=>a.kind===b.kind&&(a.kind==="desktop"||a.id===(b as {readonly id:string}).id)
type HeldControl={target:RoomEnvironmentInputTarget;actorId:string;runtimeGeneration:number;pending:boolean}

function findOwnershipActorId(environment: RoomEnvironmentSnapshot, target: RoomEnvironmentInputTarget): string | undefined {
  const list = environment.input_ownership
  for (let i = 0; i < list.length; i += 1) {
    const entry = list[i]!
    if (sameTarget(entry.target, target)) return entry.actor_id
  }
  return undefined
}

function findPendingTakeoverActorId(environment: RoomEnvironmentSnapshot, target: RoomEnvironmentInputTarget): string | undefined {
  const list = environment.pending_input_takeovers
  for (let i = 0; i < list.length; i += 1) {
    const entry = list[i]!
    if (sameTarget(entry.target, target)) return entry.human_actor_id
  }
  return undefined
}

function hasOwnership(environment: RoomEnvironmentSnapshot, target: RoomEnvironmentInputTarget, actorId: string): boolean {
  const list = environment.input_ownership
  for (let i = 0; i < list.length; i += 1) {
    const entry = list[i]!
    if (entry.actor_id === actorId && sameTarget(entry.target, target)) return true
  }
  return false
}

function hasPendingTakeover(environment: RoomEnvironmentSnapshot, target: RoomEnvironmentInputTarget, actorId: string): boolean {
  const list = environment.pending_input_takeovers
  for (let i = 0; i < list.length; i += 1) {
    const entry = list[i]!
    if (entry.human_actor_id === actorId && sameTarget(entry.target, target)) return true
  }
  return false
}

/** Card/full-tab mounts share one serialized human-control lifetime on this page. */
export class RoomBrowserControl {
  private tail=Promise.resolve()
  private readonly owners=new Map<string,Set<object>>()
  run<T>(operation:()=>Promise<T>):Promise<T>{const next=this.tail.then(operation);this.tail=next.then(()=>{},()=>{});return next}
  private key(target:RoomEnvironmentInputTarget,runtime:number):string{return `${targetKey(target)}\0${runtime}`}
  hasOwners(target:RoomEnvironmentInputTarget,runtime:number):boolean{return !!this.owners.get(this.key(target,runtime))?.size}
  hasOtherOwners(owner:object,target:RoomEnvironmentInputTarget,runtime:number):boolean{const set=this.owners.get(this.key(target,runtime));return !!set&&(set.size>1||(set.size===1&&!set.has(owner)))}
  claim(owner:object,target:RoomEnvironmentInputTarget,runtime:number):void{const key=this.key(target,runtime),owners=this.owners.get(key)??new Set<object>();owners.add(owner);this.owners.set(key,owners)}
  leave(owner:object,target:RoomEnvironmentInputTarget,runtime:number):void{const key=this.key(target,runtime),owners=this.owners.get(key);owners?.delete(owner);if(!owners?.size)this.owners.delete(key)}
}

/** Operates only the already-bound Room Tab. Browser generation is never a Room action generation. */
export class RoomBrowserPage {
  private readonly held=new Map<string,HeldControl>()
  constructor(private readonly client: RoomPageClient, readonly binding: RoomBrowserBinding, readonly tabId: string, roomId: string, private readonly live: () => boolean = () => true, private readonly control = new RoomBrowserControl()) {
    if (binding.session_id !== roomId) throw Error("The card belongs to another Room")
  }

  get protocolVersion():number{return this.client.localDaemonProtocolVersion??0}

  private findTab(environment: RoomEnvironmentSnapshot) {
    const tabs = environment.tabs
    for (let i = 0; i < tabs.length; i += 1) {
      const tab = tabs[i]!
      if (tab.tab_id === this.tabId) return tab
    }
    return undefined
  }

  private validateWithTab(environment: RoomEnvironmentSnapshot) {
    if (!this.live()) throw Error("The Room browser view closed")
    if (environment.session_id !== this.binding.session_id || environment.environment_id !== this.binding.environment_id) throw Error("The card's Room browser binding changed")
    const tab = environment.lifecycle === "ready" ? this.findTab(environment) : undefined
    if (!tab) throw Error("The card's Room Tab is unavailable")
    return tab
  }

  private validate(environment: RoomEnvironmentSnapshot): RoomEnvironmentSnapshot {
    this.validateWithTab(environment)
    return environment
  }

  async read(): Promise<RoomEnvironmentSnapshot> {
    return this.validate(parseRoomEnvironmentStateResponse(await this.client.send(getRoomEnvironmentStateRequest(this.binding.session_id, this.client.localDaemonProtocolVersion)), this.binding.session_id, { expectedEnvironmentId: this.binding.environment_id }))
  }

  frame(environment: RoomEnvironmentSnapshot): RoomPageFrame {
    const tab = this.validateWithTab(environment)
    return { runtimeGeneration: environment.runtime_generation, viewportRevision: environment.viewport.revision, documentRevision: tab.document_revision }
  }

  private current(environment: RoomEnvironmentSnapshot, frame: RoomPageFrame, requireFocus=true): void {
    const now = this.frame(environment)
    if (now.runtimeGeneration !== frame.runtimeGeneration || now.viewportRevision !== frame.viewportRevision || now.documentRevision !== frame.documentRevision) throw Error("The Room page changed; wait for its current frame before typing")
    if (requireFocus&&environment.focused_tab_id !== this.tabId) throw Error("Show this Room Tab before typing")
  }

  async presentation(region:RoomBrowserRegion, known?:RoomEnvironmentSnapshot):Promise<{environment:RoomEnvironmentSnapshot;presentation:RoomBrowserPresentation}> {
    if(region.tab_id!==this.tabId)throw Error("The card's Room Tab changed")
    const environment=this.validate(known??await this.read())
    const response=await this.client.send({GetRoomEnvironmentTabAccessibility:{session_id:this.binding.session_id,tab_id:this.tabId,include_display_binding:true}})
    // The home kernel rechecks the returned tuple after native measurement. Match it exactly, without choosing another document.
    this.validate(environment)
    return {environment,presentation:readRoomBrowserPresentation(response,this.binding,region,environment)}
  }

  activate(): Promise<RoomEnvironmentSnapshot> {
    return this.control.run(async()=>{
      const environment=await this.read()
      if(environment.focused_tab_id===this.tabId)return environment
      const frame=this.frame(environment)
      const admitted=await this.takeControl(environment,{kind:"browser_tab",id:this.tabId})
      this.current(admitted,frame,false)
      await this.client.send({ SubmitRoomEnvironmentBrowserAction: { session_id: this.binding.session_id, runtime_generation: admitted.runtime_generation, idempotency_key: crypto.randomUUID(), action: { kind: "tab", tab_id: this.tabId, action: "activate" } } })
      const active=await this.read();this.current(active,frame)
      return active
    })
  }

  input(frame: RoomPageFrame, action: RoomEnvironmentHumanAction): Promise<RoomEnvironmentSnapshot> {
    return this.control.run(()=>this.inputCurrent(frame,action))
  }

  inputRegion(frame:RoomPageFrame,region:RoomBrowserRegion,input:import("@chariox/kernel-client/kernel-browser").KernelBrowserInput,presented:RoomBrowserPresentation):Promise<RoomEnvironmentSnapshot>{
    return this.control.run(()=>this.inputCurrent(frame,async environment=>{
      const current=await this.presentation(region,environment)
      this.current(current.environment,frame)
      if(!sameRoomBrowserPresentation(presented,current.presentation))throw new RoomBrowserPresentationChanged(current)
      return roomBrowserAction(input,current.presentation,current.environment)
    }))
  }

  private async inputCurrent(frame: RoomPageFrame, action: RoomEnvironmentHumanAction | ((environment:RoomEnvironmentSnapshot)=>Promise<RoomEnvironmentHumanAction>)): Promise<RoomEnvironmentSnapshot> {
    const environment = await this.read()
    this.current(environment, frame)
    const admitted=await this.takeControl(environment,{kind:"desktop"})
    this.current(this.validate(admitted), frame)
    const delivered=typeof action==="function"?await action(admitted):action
    const result = parseRoomEnvironmentActionSubmittedResponse(await this.client.send(submitRoomEnvironmentActionRequest(this.binding.session_id, frame.runtimeGeneration, frame.viewportRevision, crypto.randomUUID(), delivered, this.client.localDaemonProtocolVersion)), this.binding.session_id, frame.runtimeGeneration, frame.viewportRevision, this.binding.environment_id)
    return this.validate(result.environment)
  }

  private async takeControl(environment:RoomEnvironmentSnapshot,target:RoomEnvironmentInputTarget):Promise<RoomEnvironmentSnapshot>{
    // The general UI helper is Desktop-only; activation uses the kernel's existing BrowserTab takeover contract.
    const request=target.kind==="desktop"?requestRoomEnvironmentInputTakeoverRequest(this.binding.session_id,target,this.client.localDaemonProtocolVersion):{RequestRoomEnvironmentInputTakeover:{session_id:this.binding.session_id,target}}
    // Record the effect before frame rejection: takeover itself has no caller-supplied generation fence.
    const takeover=parseRoomEnvironmentTakeoverResponse(await this.client.send(request),this.binding.session_id,{expectedEnvironmentId:this.binding.environment_id})
    const key=targetKey(target),pending=takeover.outcome.state!=="granted",runtime=takeover.environment.runtime_generation
    const actorId=pending?findPendingTakeoverActorId(takeover.environment,target):findOwnershipActorId(takeover.environment,target)
    if(!actorId)throw Error("The Room returned no matching input takeover")
    const before=pending?findPendingTakeoverActorId(environment,target):findOwnershipActorId(environment,target)
    const previous=this.held.get(key)
    // A pending takeover belongs to this flow before it grants. Never adopt a person's prior ownership or intent.
    if(actorId!==before||previous?.actorId===actorId&&previous.runtimeGeneration===runtime||this.control.hasOwners(target,runtime)){
      if(previous&&previous.runtimeGeneration!==runtime)this.control.leave(this,target,previous.runtimeGeneration)
      this.held.set(key,{target,actorId,runtimeGeneration:runtime,pending});this.control.claim(this,target,runtime)
    }
    if(pending)throw Error("Room input takeover is pending; wait for the current action to finish")
    return takeover.environment
  }

  release():Promise<void>{return this.control.run(()=>this.releaseCurrent())}

  private async releaseCurrent(): Promise<void> {
    for(const [key,held] of this.held){
      if(this.control.hasOtherOwners(this,held.target,held.runtimeGeneration)){this.control.leave(this,held.target,held.runtimeGeneration);this.held.delete(key);continue}
      // Cleanup follows each exact target through pending grant, even after its original Tab or view closed.
      const environment=parseRoomEnvironmentStateResponse(await this.client.send(getRoomEnvironmentStateRequest(this.binding.session_id,this.client.localDaemonProtocolVersion)),this.binding.session_id,{expectedEnvironmentId:this.binding.environment_id})
      const owner=findOwnershipActorId(environment,held.target)
      if(environment.runtime_generation===held.runtimeGeneration){
        if(owner===held.actorId){
          const request=held.target.kind==="desktop"?releaseRoomEnvironmentInputRequest(this.binding.session_id,held.target,this.client.localDaemonProtocolVersion):{ReleaseRoomEnvironmentInput:{session_id:this.binding.session_id,target:held.target}}
          const released=parseRoomEnvironmentReleaseResponse(await this.client.send(request),this.binding.session_id,{expectedEnvironmentId:this.binding.environment_id})
          if(released.runtime_generation===held.runtimeGeneration&&hasOwnership(released,held.target,held.actorId))throw Error("The Room did not release input control; retry closing this view")
        }else if(held.pending&&hasPendingTakeover(environment,held.target,held.actorId))throw Error("Room input takeover is pending; wait for the current action to finish")
      }
      this.control.leave(this,held.target,held.runtimeGeneration);this.held.delete(key)
    }
  }
}
