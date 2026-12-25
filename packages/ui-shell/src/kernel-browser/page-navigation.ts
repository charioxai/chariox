// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { addressTypingWaits } from "./address-typing.js"
import type { Mirror2Packet } from '../kernel/browser-mirror2.js'
import { regionNeverBinds, tabVideoIsOff } from '../kernel/browser-mirror2-regions.js'
import type { KernelBrowserInput } from '../kernel/kernel-types-kernel-browser.js'
import type { BrowserViewport } from './input.js'
import { browserCanvasInputState } from './canvas-text-input.js'
import { isBrowserUnavailableError } from './display-readiness.js'
import { HeldClickKeeper } from './held-click.js'
import { uncoverVideo } from './video-uncover.js'

// lifecycle of the existing protected whole-page display.
// Kernel leases, protection, video codecs and input admission remain unchanged.
export type NavigationDisplay = {
 readonly documentId?: string; readonly viewport?: BrowserViewport | null; readonly region?: {source_kind:string}
 next(): Promise<boolean | void>; input(input: KernelBrowserInput): Promise<unknown>
 readonly generation?: number
 close(options?: {preserveFrame?: boolean;suspend?:boolean;skipRemote?:boolean}): Promise<void>
 /** P1 (protocol 720): the Tab's one page display. Parked between navigations; the kernel unparks it at the next commit. */
 readonly tabDisplay?: boolean; park?(parked: boolean): Promise<unknown>
 /** Row 1448: for a short time, the first picture of the kernel's own switch to video may go on the screen ahead of this page. */
 armReveal?(): void
 /** Row 1448: settles once that picture is on the screen (at once if none is expected, and after a moment in any case). */
 revealed?(): Promise<void>
 /** Row 1448: a picture made after the kernel's own switch to video is on the screen. A parked display also gets single pictures
  * that only keep it current; those are older than what the person just did. */
 switched?(): boolean
 /** The presented picture is a blank page (Chrome's white before the document's first paint). */
 blank?(): boolean
}
/** A snapshot is settled when complete, or (viewport-first, protocol 629) when its viewport records are complete and placed; packets without that field wait for a filled viewport.
 * `progressive`: a navigation's handover does not wait for the kept boxes to sit where the native page has them. */
export function mirrorViewportSettled(packet:Mirror2Packet|undefined,renderer:Pick<NavigationMirror['renderer'],'viewportFilled'|'viewportPlaced'>|undefined,progressive=false):boolean{
 return !!packet&&(packet.snapshot_complete||(packet.snapshot_viewport_complete===undefined
  ?!!renderer?.viewportFilled?.():packet.snapshot_viewport_complete&&(progressive||!!renderer?.viewportPlaced?.())))
}
type NavigationMirror = {
 renderer: {documentId?: string; frame?: HTMLIFrameElement; readyForHandover?(progressive?:boolean):Promise<boolean>; viewportFilled?():boolean; viewportPlaced?():boolean; handover?(focus?:boolean):void; releaseTypeAhead?():void; showHistoryPreview?(url:string,width:number,height:number):boolean; cancelHistoryPreview?():boolean}
 synchronize(): Promise<Mirror2Packet>
}
const BLANK_HOLD_MS = 10_000
// A preview rebinds a failed source within its retry backoff (at most 2 s): input waits that long and a bit more, then is refused.
const REBIND_INPUT_MS = 5_000
// A native mouseWheel notch animates smoothly in Chromium (~160-250 ms) after the input RPC resolves; handing over to Mirror2
// before it settles synchronizes an intermediate scrollY and drops the remaining pixels of the notch (stripe: 1080/1096 vs 1200).
export const WHEEL_HANDOVER_SETTLE_MS = 300
/** The Browser window's own chrome when it holds the focus (its section, or the dock's Browser button that opened it): a page
 *  it opens takes that focus, as Chrome focuses a page it loads. */
export function browserChromeFocus(canvas:HTMLCanvasElement, includeSelectedTab=false, includeBand=false):HTMLElement|null{
 const active=canvas.ownerDocument?.activeElement as HTMLElement|null|undefined
 const browser=canvas.closest?.('[data-room-browser]')
 if(addressTypingWaits(browser))return null // its letters go out first, then the page takes the focus
 const selectedTab=includeSelectedTab&&active?.matches?.('.kernel-browser-tabs [role="tab"][aria-selected="true"]')&&browser?.contains(active)
 const band=includeBand&&active?.matches?.('.kernel-browser-band')&&browser?.contains(active)
 return active&&(active===browser||active.matches?.('[data-feature="browser"]')||selectedTab||band)?active:null
}
export class BrowserNavigationTransition {
 private documentId: string | undefined
 private display: NavigationDisplay | undefined
 private latest: Mirror2Packet | undefined
 private serial = 0
 private revision = 0
 private inputs = new Set<Promise<unknown>>()
 private parked = 0
 private checking = false
 // A frame or receipt during a readiness check: that check may have failed on what it brought, so check again at its end.
 private recheck = false
 // A packet during a check counts only if it is newer than the packet the check judged: its own drain is not news.
 private packetDuringCheck = false
 private retryTimer: ReturnType<typeof setTimeout> | undefined
 private wheelHoldTimer: ReturnType<typeof setTimeout> | undefined
 private wheelHoldUntil = 0
 private running: Promise<void> | undefined
 private warming: Promise<void> | undefined
 private closed = false
 private presented: {documentId:string;viewport:BrowserViewport;cropped:boolean} | undefined
 private restart = false
 private attempts = 0
 // The kernel browser has no display of its own: no preview can ever bind, so its navigations go straight to the mirror.
 private displayless = false
 // An attempt at this document's preview failed and nothing of it is on screen: the mirror build has no preview to protect.
 private previewFailed = false
 private beganAt = 0
 private nativeRetry: {timer:ReturnType<typeof setTimeout>;resolve:()=>void}|undefined
 private blankHold: {timer:ReturnType<typeof setTimeout>;resolve:()=>void}|undefined
 private pointerDown = false
 private blocked = ''
 private held: HeldClickKeeper
 // A drain taken while this document's mirror still waits for resources: its kernel round trip overlaps that wait.
 private early: {serial:number;revision:number;packet:Promise<Mirror2Packet>} | undefined
 // The parked Tab display's next frame, awaited between navigations; the next run takes it over.
 private pending: Promise<boolean | void> | undefined
 // Input made while the preview on screen rebinds a failed source: woken, in order, when the source is back or the preview ends.
 private rebinding: Array<() => void> = []
 // The shown preview of this document took input: the handover then waits for the kernel's answer to it.
 private touched = false
 private showingHistory = false
 private historyPaintPending: string | undefined
 private parkedSince = 0
 private sameDocPaintedAt = 0
 private handedOff = false
 private parkRequest: Promise<unknown> | undefined
 private pendingHistoryUrl: string | undefined
 private pendingHistoryKeptDocument: string | undefined
 private pendingHistoryTimer: ReturnType<typeof setTimeout> | undefined
 private commitEpoch = 0
 private superseded = new Set<string>()
 showing = false
 constructor(private options: {
  container: HTMLElement; canvas: HTMLCanvasElement
  attach(): Promise<NavigationDisplay>; mirror(): NavigationMirror | undefined
  /** A native frame of the navigation's new document `document` is on screen. */
  video(document: string): void; mirrorPaint(packet: Mirror2Packet): void
  /** The person was on the page this navigation left, and moved nowhere else: the new page has their keys. */
  pageKeys?(): boolean
  /** The Tab display showed the Tab's new document `document` before the mirror reported its navigation. */
  committed?(document: string): void
  diagnostic(stage: string, error: unknown): void
  blankHoldMs?: number
  historyTimeoutMs?: number
  wheelSettleMs?: number
  parked?(): Promise<number> // protocol 552: input the kernel holds for this observer behind a busy renderer
 }) {
  // The previous page is visible but inert until the native preview or the new mirror takes over: keep the click, never drop it.
  this.held=new HeldClickKeeper(options.container,()=>!this.closed&&this.active&&!this.showing,state=>options.diagnostic('held_click',state),()=>options.mirror()?.renderer.releaseTypeAhead?.())
  options.canvas.ownerDocument.addEventListener('pointerdown',this.press,{capture:true,passive:true})
  options.canvas.ownerDocument.addEventListener('pointermove',this.move,{capture:true,passive:true})
  options.canvas.ownerDocument.addEventListener('pointerup',this.release,{capture:true,passive:true})
  options.canvas.ownerDocument.addEventListener('pointercancel',this.release,{capture:true,passive:true})
  options.canvas.ownerDocument.defaultView?.addEventListener('blur',this.release)
 }
 private press = (event: Event) => {
  const pointer = event as PointerEvent
  if(event.target === this.options.canvas && (pointer.button === undefined || pointer.button === 0)) this.pointerDown = true
 }
 private move = (event: Event) => {
  const pointer = event as PointerEvent
  if(this.pointerDown && pointer.pointerType !== 'touch' && typeof pointer.buttons === 'number' && (pointer.buttons & 1) === 0) this.release()
 }
 private release = () => {this.pointerDown = false;void this.consider()}
 mirrorViewport(packet:Mirror2Packet):BrowserViewport|null{
  const shown=this.presented,v=shown?.viewport
  return shown?.documentId===packet.document_id&&shown.cropped&&v&&v.width>0&&v.height>0&&v.width<=packet.css_width&&v.height<=packet.css_height?{...v}:null
 }
 get active(): boolean {return this.documentId !== undefined}
 /** A click on the held previous page waits for the new document: the keys typed after it wait behind it. */
 get holdsClick(): boolean {return this.held.pending}
 get viewport(): BrowserViewport | null {return this.presented?.viewport ?? null}
 get shownDocument(): string | undefined {return this.presented?.documentId}
 get historyEpoch(): number {return this.commitEpoch}
 private clearPendingHistory(): void {
  clearTimeout(this.pendingHistoryTimer); this.pendingHistoryTimer = undefined
  this.pendingHistoryUrl = undefined
  this.pendingHistoryKeptDocument = undefined
 }
 private rollbackPendingHistory(): boolean {
  const keptDocument = this.pendingHistoryKeptDocument
  this.clearPendingHistory()
  this.showingHistory = false
  this.historyPaintPending = undefined
  const cancelled = Boolean(this.options.mirror()?.renderer.cancelHistoryPreview?.())
  if (keptDocument && this.active && this.documentId === keptDocument) {
   if (!this.displayless) {
    if (this.running) {
     this.parkRequest = undefined
     if (this.display?.tabDisplay && this.display.park) void this.display.park(false).catch(() => {})
     this.restart = true
    } else this.start()
   }
  } else if (this.display?.tabDisplay && !this.running && !this.pending) {
   this.watch(this.display)
  }
  return cancelled
 }
 previewHistoryUrl(url: string, width: number, height: number, expectedEpoch?: number): boolean {
  if (this.closed || this.touched || !url || url.length > 8192) return false
  if (expectedEpoch !== undefined && expectedEpoch !== this.commitEpoch) return false
  if (this.active && !this.showingHistory && this.showing) return false
  if (this.showingHistory && this.pendingHistoryUrl === url) return true
  if (!this.options.mirror()?.renderer.showHistoryPreview?.(url, width, height)) return false
  const keepDocument = this.active && !this.showingHistory && !this.showing
  const keptDocument = keepDocument ? this.documentId : undefined
  if (this.documentId && !keepDocument) { this.markSuperseded(this.documentId); this.documentId = undefined; this.latest = undefined; this.serial++ }
  this.clearPendingHistory()
  this.commitEpoch++
  this.showingHistory = true; this.showing = false; this.pendingHistoryUrl = url; this.pendingHistoryKeptDocument = keptDocument; this.historyPaintPending = keptDocument
  this.pendingHistoryTimer = setTimeout(() => {
   this.pendingHistoryTimer = undefined
   if (this.closed || this.pendingHistoryUrl !== url) return
   if (!this.active || (keptDocument && this.documentId === keptDocument)) {
    this.rollbackPendingHistory()
   } else {
    this.pendingHistoryUrl = undefined
    this.pendingHistoryKeptDocument = undefined
   }
  }, this.options.historyTimeoutMs ?? 1500)
  this.options.canvas.hidden = true; this.options.container.style.opacity = ''; this.options.container.inert = false
  this.options.diagnostic('navigation_preview', 'bfcache')
  if (this.display?.tabDisplay && this.display.park) {
   void this.display.park(true).catch(() => {})
   if (!this.running && !this.pending) this.watch(this.display)
  }
  return true
 }
 cancelHistoryPreview(expectedEpoch?: number): boolean {
  if (this.closed || !this.showingHistory || !this.pendingHistoryUrl) return false
  if (expectedEpoch !== undefined && expectedEpoch !== this.commitEpoch) return false
  return this.rollbackPendingHistory()
 }
 arm(): void {
  if(this.closed||this.active||this.running||this.showingHistory||!this.display?.tabDisplay)return
  this.display.armReveal?.()
 }
 /** Row 1448: a size refusal after a click: the first video picture goes on the screen ahead of this page, undisturbed. */
 async revealed():Promise<void>{
  if(this.closed||this.active||this.running||this.warming||this.showingHistory||!this.display?.tabDisplay)return
  await this.display.revealed?.()
 }
 /** A size refusal leaves the same page on screen. Resume its parked Tab
  * display while the mirror releases its resources, including the read already
  * waiting for the first native frame. */
 takeParked(){
  const display=this.display
  if(this.closed||this.active||this.running||this.warming||this.showingHistory||!display?.tabDisplay||!display.park)return
  const next=this.pending??display.next()
  const alreadyPainted=this.sameDocPaintedAt>0&&performance.now()-this.sameDocPaintedAt<500
  this.sameDocPaintedAt=0
  this.parkedSince=0
  this.handedOff=true
  this.parkRequest=undefined
  this.pending=undefined
  this.display=undefined
  // The host unparks this Tab display on byte_budget/node_budget; this idempotent call covers
  // older hosts without blocking reveal on the display_park RPC round trip.
  void display.park(false).catch(()=>{})
  const frame=alreadyPainted?Promise.resolve(true):next
  // The page may close during mirror teardown, before the video loop awaits this read.
  void frame.catch(()=>{})
  void next.catch(()=>{})
  return {display,frame,next:alreadyPainted?next:undefined}
 }
 begin(packet: Mirror2Packet): void {
  const previewUrl=typeof packet.url==='string'&&packet.url.length>0&&packet.url.length<=8192?packet.url:undefined
  if(!this.closed&&!this.touched&&this.showingHistory&&this.pendingHistoryUrl&&previewUrl===this.pendingHistoryUrl){
   this.clearPendingHistory();this.historyPaintPending=undefined
   this.beginDocument(packet.document_id,true)
   return
  }
  this.clearPendingHistory()
  if(!this.closed&&!this.touched&&!(this.showingHistory&&this.documentId===packet.document_id)&&previewUrl&&this.options.mirror()?.renderer.showHistoryPreview?.(previewUrl,packet.css_width,packet.css_height)){
   this.showingHistory=true;this.showing=false;this.historyPaintPending=packet.document_id
   this.options.canvas.hidden=true;this.options.container.style.opacity='';this.options.container.inert=false
   this.options.diagnostic('navigation_preview','bfcache')
   this.beginDocument(packet.document_id,true)
   return
  }
  if(this.historyPaintPending!==packet.document_id)this.historyPaintPending=undefined
  this.beginDocument(packet.document_id)
 }
 /** Pre-attach and park the Tab display after initial mirror paint so the first navigation avoids a cold subscribe RTT. */
 warm(allowHistory = false): void {
  if(this.closed||(this.active&&!(allowHistory&&this.showingHistory))||this.display||this.running||this.displayless||this.warming)return
  this.warming=this.options.attach().then(async display=>{
   if(this.closed||this.display){await display.close({preserveFrame:true}).catch(()=>{});return}
   if(!display.tabDisplay||!display.park){await display.close({preserveFrame:true}).catch(()=>{});return}
   this.display=display
   if(!this.active||this.showingHistory){await display.park(true).catch(()=>{});if(!this.closed&&this.display===display&&(!this.active||this.showingHistory)&&!this.running&&!this.pending){this.noteParked();this.watch(display)}}
  },()=>{/* cold attach will retry on actual navigation */}).finally(()=>{this.warming=undefined})
 }
 private markSuperseded(documentId: string | undefined): void {
  if(!documentId)return
  this.superseded.add(documentId)
  if(this.superseded.size>64)this.superseded.delete(this.superseded.values().next().value!)
 }
 private beginDocument(documentId: string, preserveHistory = false): void {
  if(this.closed)return
  // A same-document reset retires readiness, while retaining the native source
  // and its in-flight input. A prior readiness check cannot release this reset.
  if(this.documentId===documentId){
   if(preserveHistory&&this.display?.tabDisplay&&this.display.park)void this.display.park(true).catch(()=>{})
   this.revision++;this.latest=undefined;return
  }
  this.markSuperseded(this.documentId)
  this.markSuperseded(this.presented?.documentId)
  this.markSuperseded(this.options.mirror()?.renderer.documentId)
  this.superseded.delete(documentId)
  clearTimeout(this.retryTimer);this.retryTimer=undefined
  this.clearWheelHold()
  this.cancelBlankHold()
  this.clearPendingHistory()
  this.commitEpoch++
  this.documentId=documentId;this.latest=undefined;this.serial++;this.attempts=0;this.blocked='';this.touched=false;this.previewFailed=false;this.showingHistory=preserveHistory;if(!preserveHistory)this.historyPaintPending=undefined;this.beganAt=performance.now()
  if(this.displayless){void this.consider();return}
  if(preserveHistory){
   // The lossless BFCache iframe is already painted: keep the Tab display parked instead of
   // streaming discarded 1080p video frames, while still watching for a subsequent uncached commit.
   if(this.display?.tabDisplay&&this.display.park){
    void this.display.park(true).catch(()=>{})
    if(!this.running&&!this.pending)this.watch(this.display)
   }else if(!this.display&&!this.running){
    this.warm(true)
   }
   void this.consider()
   return
  }
  this.options.diagnostic('navigation_preview','starting')
  if(this.parkRequest){this.parkRequest=undefined;if(this.display?.tabDisplay&&this.display.park)void this.display.park(false).catch(()=>{})}
  if(this.running)this.restart=true
  else this.start()
 }
 private start():void{this.restart=false;this.running=this.run().finally(()=>{this.running=undefined;if(this.restart&&this.active&&!this.closed&&!this.displayless)this.start();else if(this.active&&!this.closed)void this.consider()})}
 packet(packet:Mirror2Packet):void {this.latest=packet;void this.consider(true)}
 private async run():Promise<void>{
  const serial=this.serial;this.attempts++
  let keep=false
  try{
   if(this.warming)await this.warming
   if(this.closed||!this.active)return
   if(this.showingHistory){
    if(this.display?.tabDisplay&&this.display.park){await this.display.park(true).catch(()=>{});keep=!this.closed;if(keep&&!this.pending){this.noteParked();this.watch(this.display)}}
    return
   }
   const kept=this.display
   this.display??=await this.options.attach()
   this.rebound()
   // If a BFCache hit arrived while cold attach was in flight, park and watch instead of unparking video.
   if(this.closed||!this.active||this.showingHistory){
    if(!this.closed&&this.display.tabDisplay&&this.display.park){await this.display.park(true).catch(()=>{});keep=!this.closed;if(keep&&!this.pending){this.noteParked();this.watch(this.display)}}
    return
   }
   // The kernel unparks at the commit; this covers a park that reached it after the commit (idempotent there).
   this.parkRequest=undefined
   if(kept?.tabDisplay&&!this.showing)void kept.park?.(false).catch(()=>{})
   let frame:Promise<boolean|void>|undefined
   while(!this.closed&&this.active){
    frame??=this.takePending()??this.display.next()
    const changed=await frame
    if(this.closed||!this.active){frame=undefined;break}
    if(changed!==false&&this.display.tabDisplay&&this.display.documentId&&!this.superseded.has(this.display.documentId)&&this.display.documentId!==this.documentId&&this.display.documentId!==this.presented?.documentId&&this.display.documentId!==this.options.mirror()?.renderer.documentId){
     const doc=this.display.documentId
     this.options.committed?.(doc);this.beginDocument(doc)
    }
    const showingCurrent=this.showing&&this.presented?.documentId===this.documentId
    // Chrome's window is white until it paints the new document: keep the old page for a bounded hold.
    const wait=this.beganAt+(this.options.blankHoldMs??BLANK_HOLD_MS)-performance.now()
    if(!this.showingHistory&&changed!==false&&!showingCurrent&&this.display.documentId===this.documentId&&wait>0&&this.display.blank?.()){
     this.options.diagnostic('navigation_preview','blank')
     const next=this.display.next();frame=next
     const waited=await new Promise<boolean>((resolve,reject)=>{
      let settled=false
      const clear=()=>{if(this.blankHold?.timer===timer){clearTimeout(timer);this.blankHold=undefined}}
      const finish=(ok:boolean)=>{if(settled)return;settled=true;clear();resolve(ok)}
      const fail=(error:unknown)=>{if(settled)return;settled=true;clear();reject(error)}
      const timer=setTimeout(()=>finish(false),wait)
      this.blankHold={timer,resolve:()=>finish(false)}
      next.then(()=>finish(true),fail)
     })
     if(this.closed||!this.active){frame=undefined;break}
     if(waited)continue
    }else frame=undefined
    if(!this.showingHistory&&changed!==false&&this.display.documentId===this.documentId&&this.display.viewport){
     if(!showingCurrent)this.options.diagnostic('navigation_preview','shown')
     this.presented={documentId:this.documentId!,viewport:{...this.display.viewport},cropped:this.display.region?.source_kind==='region'}
     this.showing=true;this.previewFailed=false;this.attempts=1 // a source that painted earned its retry: the next retired one rebinds again
     // Both already-painted surfaces switch without a gap. React receives
     // the mode afterward; it never exposes an empty canvas between them.
     uncoverVideo(this.options.canvas,this.options.container)
     this.options.video(this.documentId!)
    }
    await this.consider()
   }
   // The Tab display outlives this navigation: parked, it sends nothing until the Tab's next commit.
   if(!this.closed&&this.display.tabDisplay&&this.display.park){const parking=this.parkRequest??this.display.park(true);this.parkRequest=undefined;await parking;keep=!this.closed;if(keep){this.noteParked();this.watch(this.display,frame)}}
  }catch(error){
   // The failed source takes no more input: what comes during the retry backoff waits for the rebound one.
   const failed=this.display;this.display=undefined;await failed?.close({preserveFrame:true}).catch(()=>{})
   if(!this.closed)this.options.diagnostic('navigation_preview_failed',error)
   if(!this.showing)this.previewFailed=true
   const code=(error as {code?:unknown})?.code
   if(regionNeverBinds(error))this.displayless=true
   // Off is a setting, not what this browser is: the next navigation asks again.
   const refused=this.displayless||tabVideoIsOff(error)||isBrowserUnavailableError(error)||typeof code==='string'&&code.startsWith('user_domain_')&&code!=='user_domain_stale_reference'
   // A preview that is on screen is never abandoned: with no source it would stay frozen on its last frame.
   if(!this.closed&&this.active&&!refused&&(this.attempts<3||this.showing)&&serial===this.serial){
    await new Promise<void>(resolve=>{const timer=setTimeout(()=>{this.nativeRetry=undefined;resolve()},250*2**(Math.min(this.attempts,4)-1));this.nativeRetry={timer,resolve}})
    if(!this.closed&&this.active)this.restart=true
   }
  }
  finally{if(!keep){const display=this.display;this.display=undefined;await display?.close({preserveFrame:true}).catch(()=>{})}}
 }
 private noteParked():void{this.parkedSince=performance.now();this.sameDocPaintedAt=0}
 private takePending():Promise<boolean|void>|undefined{const frame=this.pending;this.pending=undefined;return frame}
 // P1 (protocol 720): the kernel unparks the Tab display at the Tab's next commit and pushes the new document's first
 // frame. That frame starts the preview, a credit round trip ahead of the mirror's navigation report.
 private watch(display:NavigationDisplay,unconsumed?:Promise<boolean|void>):void{
  const frame=this.pending=unconsumed??display.next()
  void frame.then(changed=>{
   if(this.closed||this.display!==display||this.pending!==frame)return // closed, or a begin took the frame over
   this.pending=undefined
   const doc=display.documentId
   // false: no paint for a while (the display stays parked until the next commit); keep watching, a task later.
   if(changed===false){setTimeout(()=>{if(!this.closed&&this.display===display&&(!this.active||this.showingHistory)&&!this.running&&!this.pending)this.watch(display)});return}
   if(!doc||this.superseded.has(doc)||(this.showingHistory&&(doc===this.documentId||this.pendingHistoryUrl!==undefined))||doc===this.presented?.documentId||doc===this.options.mirror()?.renderer.documentId){
    if(doc&&doc===this.options.mirror()?.renderer.documentId&&this.parkedSince>0&&display.switched?.())this.sameDocPaintedAt=performance.now()
    this.watch(display);return
   }
   this.pending=Promise.resolve(changed) // the run shows this frame at once
   this.options.committed?.(doc);this.beginDocument(doc)
  },()=>{
   if(this.display!==display||this.pending!==frame)return
   this.pending=undefined
   this.display=undefined
   void display.close({preserveFrame:true}).catch(()=>{})
  })
 }
 private cancelBlankHold():void{
  if(!this.blankHold)return
  clearTimeout(this.blankHold.timer)
  const wake=this.blankHold.resolve
  this.blankHold=undefined
  wake()
 }
 private clearWheelHold():void{
  clearTimeout(this.wheelHoldTimer);this.wheelHoldTimer=undefined;this.wheelHoldUntil=0
 }
 private noteWheelInput():void{
  const settleMs=this.options.wheelSettleMs??WHEEL_HANDOVER_SETTLE_MS
  if(settleMs<=0)return
  this.wheelHoldUntil=Math.max(this.wheelHoldUntil,performance.now()+settleMs)
  this.scheduleWheelHold(this.wheelHoldUntil-performance.now())
 }
 private scheduleWheelHold(delayMs:number):void{
  if(this.closed)return
  clearTimeout(this.wheelHoldTimer)
  this.wheelHoldTimer=setTimeout(()=>{this.wheelHoldTimer=undefined;if(!this.closed&&this.active)void this.consider()},Math.max(1,Math.ceil(delayMs)))
 }
 private wheelSettling():boolean{
  const left=this.wheelHoldUntil-performance.now()
  if(left<=0){this.wheelHoldUntil=0;return false}
  this.scheduleWheelHold(left)
  return true
 }
 private rebound():void{for(const wake of this.rebinding.splice(0))wake()}
 input(input:KernelBrowserInput):Promise<unknown>{
  if(!this.showing)return Promise.reject(Error('Browser navigation display unavailable'))
  const serial=this.serial
  this.revision++;this.touched=true;this.held.clear() // the user clicked again on the visible native page
  if(input.kind==='scroll')this.noteWheelInput()
  // The preview stays on screen while its failed source rebinds: what the person does meanwhile waits for it (bounded), in order.
  const sent=this.display?this.display.input(input):new Promise<void>(resolve=>{
   const wake=()=>{clearTimeout(timer);resolve()}
   const timer=setTimeout(wake,REBIND_INPUT_MS)
   this.rebinding.push(wake)
  }).then(()=>{if(this.closed||!this.showing||!this.display)throw Error('Browser navigation display unavailable');return this.display.input(input)})
  const pending=sent.then(reply=>{
   this.parked=(reply as {parked_input?:number}|null)?.parked_input??0
   if(input.kind==='scroll'&&this.active&&!this.closed&&this.serial===serial)this.noteWheelInput()
   return reply
  });this.inputs.add(pending)
  void pending.finally(()=>{this.inputs.delete(pending);void this.consider()}).catch(()=>{})
  return pending
 }
 // A page still loading hands over once its mirrored viewport is filled; the rest streams in as normal deltas.
 // Protocol 629: a viewport-first snapshot whose kept boxes sit where the native page has them hands over before its off-screen rest.
 private settled(packet:Mirror2Packet|undefined):boolean{return mirrorViewportSettled(packet,this.options.mirror()?.renderer,true)}
 // The barrier lifts only on a successful empty-queue answer: a probe that failed says nothing about the kernel's queue.
 private async parkedBarrier():Promise<boolean>{
  if(!this.parked)return false
  try{this.parked=await(this.options.parked?.()??0)}catch{ /* keep barrier up until a probe succeeds */ }
  if(!this.parked)return false
  this.retryTimer??=setTimeout(()=>{this.retryTimer=undefined;void this.consider()},250)
  return true
 }
 // Over the previous page or a loading screen, text without its pictures is news. Over a picture of the page itself it is a step
 // back: that picture stays until the copy has the images and fonts it shows (nih.gov, 2026-12-23: its large photo went for 3 s).
 private get progressive():boolean{return !this.showingHistory&&!(this.showing&&this.presented?.documentId===this.documentId)}
 // Why a settled page is still on the preview, once per change; public enum tokens only.
 private block(reason:string):void{if(reason!==this.blocked){this.blocked=reason;this.options.diagnostic('handover_block',reason)}}
 private async consider(packet=false):Promise<void>{
  if(this.checking){if(packet)this.packetDuringCheck=true;else this.recheck=true;return}
  if(this.closed||!this.active)return
  if(!this.settled(this.latest))return this.block('unsettled')
  this.checking=true;this.recheck=false;this.packetDuringCheck=false
  const serial=this.serial,doc=this.documentId
  let judged:Mirror2Packet|undefined
  try{
   // Parked input is bound to this display; the handover retires it, and the kernel never re-binds it. Wait until it is admitted.
   // Taken before any wait: an input that starts during a probe or the receipts invalidates this drain.
   const revision=this.revision
   if(await this.parkedBarrier())return this.block('parked_input')
   const mirror=this.options.mirror();if(!mirror||!await mirror.renderer.readyForHandover?.(this.progressive)){
    // Overlap an input drain with the renderer wait.
    if(this.touched&&mirror&&mirror.renderer.documentId===doc&&!this.inputs.size&&!this.parked&&this.wheelHoldUntil<=performance.now()&&this.revision===revision&&(this.early?.serial!==serial||this.early.revision!==revision)){
     const packet=mirror.synchronize();packet.catch(()=>{});this.early={serial,revision,packet}
    }
    return this.block('renderer_first')
   }
   await Promise.allSettled([...this.inputs])
   if(await this.parkedBarrier())return this.block('parked_input')
   if(this.pointerDown||browserCanvasInputState(this.options.canvas).composing)return this.block('typing')
   if(this.wheelSettling())return this.block('scrolling')
   const early=this.early;this.early=undefined
   // The viewport can paint before the next credit rejects an oversized subtree.
   // Confirm recovery before hiding video when the snapshot is still partial; a complete
   // snapshot already passed byte/node budgets, and ordinary untouched navigations skip this round trip.
   const needsDrain=this.touched
   const reuse=early?.serial===serial&&early.revision===this.revision,drained=reuse?await early.packet:!needsDrain&&this.latest?this.latest:await mirror.synchronize()
   // An early drain is older than packets applied during the wait (a live resize may have changed the viewport): show the newest.
   const latest=this.latest,fresh=reuse&&latest?.document_id===drained.document_id&&latest.sequence>drained.sequence?latest:drained
   judged=fresh
   if(!this.settled(fresh)||fresh.fallback||fresh.document_id!==doc||mirror.renderer.documentId!==doc)return this.block('fresh_unsettled')
   // An old document may still be held on the canvas while the next native producer starts.
   // Only a native paint of THIS document constrains its DOM presentation geometry.
   if(this.showing&&this.presented?.documentId===doc&&!this.mirrorViewport(fresh)&&(this.presented.viewport.width!==fresh.css_width||this.presented.viewport.height!==fresh.css_height))return this.block('geometry')
   if(!await mirror.renderer.readyForHandover?.(this.progressive))return this.block('renderer_second')
   if(this.closed||this.serial!==serial||this.revision!==revision||this.inputs.size||this.parked||this.pointerDown)return this.block('input_during_proof')
   if(this.wheelSettling())return this.block('scrolling')
   const focus=browserCanvasInputState(this.options.canvas)
   if(focus.composing)return this.block('typing')
   // W0-T2: focus on the Browser window's own chrome (where Enter in its address leaves it) is the page's, as in Chrome, and so is
   // focus left in the previous copy (a page that navigates again before the person typed): the new page keeps it.
   const active=this.options.canvas.ownerDocument.activeElement,previous=!!active&&active!==mirror.renderer.frame&&active.localName==='iframe'&&this.options.container.contains?.(active)===true
   const chrome=browserChromeFocus(this.options.canvas)??(previous?active as HTMLElement:null),focused=focus.focused||!!chrome||this.options.pageKeys?.()===true
   // No async boundary between the last input check and focus/surface swap.
   if(focused)(this.options.canvas.ownerDocument.activeElement as HTMLElement | null)?.blur()
   this.options.container.inert=false
   mirror.renderer.handover?.(focused)
   // A page without a focused element of its own still takes the keys, as Chrome's loaded page does: its document.
   if(focused&&this.options.canvas.ownerDocument.activeElement!==mirror.renderer.frame)mirror.renderer.frame?.focus({preventScroll:true})
   this.documentId=undefined;this.latest=undefined;this.showing=false;this.showingHistory=false;this.historyPaintPending=undefined;this.clearPendingHistory();this.commitEpoch++;this.rebound()
   if(this.display?.tabDisplay&&!this.closed){
    if(this.display.park){const parking=this.display.park(true);parking.catch(()=>{});if(this.running)this.parkRequest=parking}
    if(!this.running&&!this.pending)this.watch(this.display)
   }
   this.options.container.style.opacity='';this.options.container.inert=false;this.options.canvas.hidden=true
   this.options.mirrorPaint(fresh)
   this.options.diagnostic('navigation_handover','painted')
   this.held.replay(()=>mirror.renderer.frame)
  }catch(error){if(!this.closed)this.options.diagnostic('navigation_handover_wait',error)}
  finally{
   this.checking=false
   const news=this.packetDuringCheck&&!(judged&&this.latest?.document_id===judged.document_id&&this.latest.sequence<=judged.sequence)
   if((this.recheck||news)&&this.documentId===doc&&doc!==undefined){this.recheck=false;this.packetDuringCheck=false;void this.consider()}
   // completed-empty readiness may arrive on its local
   // timer after the optional native attachment failed and has no frame loop.
   else if(!this.running&&this.active&&!this.closed&&this.settled(this.latest)&&this.retryTimer===undefined)this.retryTimer=setTimeout(()=>{this.retryTimer=undefined;void this.consider()},250)
  }
 }
 /** Yield two animation frames after revealing a BFCache iframe so the browser commits and paints it before applyReset parses the new DOM. */
 async quiet(documentId:string):Promise<void>{
  if(!this.showingHistory||this.historyPaintPending!==documentId)return
  this.historyPaintPending=undefined
  const view=this.options.canvas.ownerDocument?.defaultView
  if(!view?.requestAnimationFrame)return
  await new Promise<void>(resolve=>{
   let done=false
   const finish=()=>{if(done)return;done=true;clearTimeout(timer);resolve()}
   const timer=setTimeout(finish,50)
   view.requestAnimationFrame(()=>view.requestAnimationFrame(()=>setTimeout(finish,0)))
  })
 }
 async close():Promise<void>{
  if(this.closed)return;this.closed=true;this.parkRequest=undefined;this.rebound();this.serial++;this.documentId=undefined;this.showingHistory=false;this.historyPaintPending=undefined;this.clearPendingHistory();clearTimeout(this.retryTimer);this.retryTimer=undefined;this.clearWheelHold()
  if(this.nativeRetry){clearTimeout(this.nativeRetry.timer);this.nativeRetry.resolve();this.nativeRetry=undefined}
  this.cancelBlankHold()
  const doc=this.options.canvas.ownerDocument
  this.held.close()
  doc.removeEventListener('pointerdown',this.press,true);doc.removeEventListener('pointermove',this.move,true);doc.removeEventListener('pointerup',this.release,true);doc.removeEventListener('pointercancel',this.release,true);doc.defaultView?.removeEventListener('blur',this.release)
  await this.warming;await this.display?.close({preserveFrame:true}).catch(()=>{});await this.running
  if(!this.showing&&!this.handedOff){this.options.container.style.opacity='';this.options.container.inert=false}
 }
}
