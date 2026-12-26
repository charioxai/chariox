// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { browserDisplayTiming } from "@chariox/kernel-transport/browser-room-display-timing"
import type { FilmAnswer, FilmSpot } from '../kernel/browser-mirror2-film-below.js'
import type {Mirror2RegionPresentation} from '../kernel/browser-mirror2-regions.js'
import { pageRegionMinimumProtocolVersion, type Mirror2RegionBinding } from '../kernel/browser-mirror2-regions.js'
import type { Watched } from './watched.js'
import { browserMirrorViewport, type BrowserViewport } from "./input.js"
import { browserDisplayBinaryEventMinimumProtocol } from "@chariox/kernel-transport/relay-display-event"
import type { UserAppKernelClient } from "../user-app-views/contract.js"
import type { KernelBrowserInput, KernelBrowserDisplayTarget } from "../kernel/kernel-types-kernel-browser.js"
import { loadModule } from "../load-module.js"
import { isRetiredBrowserLifecycleFailure, isRetiredDisplayReference } from "@chariox/kernel-transport/browser-kernel-errors"
import { registerComposedFrame } from "./composed-frame.js"

/** the `browser_window` display target (the owner's window, not a Tab). */
export const browserWindowDisplayMinimumProtocol = 560
export type BrowserBinding = { tab_id: string; generation: number; device_scale_factor: 1 | 2; target?: KernelBrowserDisplayTarget }
export async function browserRequest(client: UserAppKernelClient, command: object): Promise<any> {
  const response = await client.send<{KernelBrowser?:{result:unknown}}>({KernelBrowser:{command}}, {timeoutMs:8000,retryOnTimeout:false})
  if (!response.KernelBrowser?.result) throw new Error("Machine browser unavailable")
  return response.KernelBrowser.result
}
const bytes = (value: string | Uint8Array) => value instanceof Uint8Array ? new Uint8Array(value) : Uint8Array.from(atob(value), c => c.charCodeAt(0))
const frameSize = (frame: Record<string, any>) => JSON.stringify(frame,(_key,value)=>value instanceof Uint8Array ? null : value).length
  + [frame,...(frame.tiles??[]),...(frame.stripes??[])].reduce((total,part)=>total+(part.data instanceof Uint8Array ? part.data.byteLength : 0),0)

/** One frame credit, acknowledged only after decode/paint. Video, exact PNG
 * repairs and tile patches are the kernel's existing negotiated display union. */
async function attachLegacyBrowserDisplay(client: UserAppKernelClient, binding: BrowserBinding, canvas: HTMLCanvasElement) {
  const codecs = ["png"]
  if (!client.onKernelEvent) throw new Error("Machine browser display events unavailable")
  if (typeof VideoDecoder !== "undefined" && (await VideoDecoder.isConfigSupported({codec:"vp09.00.10.08"}).catch(() => null))?.supported) codecs.unshift("vp09.00.10.08")
  const subscribed = await browserRequest(client, {op:"display_subscribe",...binding,codecs,bitrate:4_000_000})
  const subscription_id = subscribed.subscription_id
  let releaseRelay: (() => Promise<void>) | undefined
  try {releaseRelay = await client.registerBrowserDisplay?.(subscription_id,binding.generation)}
  catch(error){await browserRequest(client,{op:"unsubscribe",subscription_id,generation:binding.generation}).catch(()=>{});throw error}
  let sequence = 0, document_id = "", closed = false, busy = false, closing: Promise<void> | undefined
  const received: {frame:Record<string,any>|undefined}={frame:undefined}
  const remove=client.onKernelEvent(event=>{if(!closed&&busy&&event.event==="kernel_browser_frame"&&event.subscription_id===subscription_id)received.frame=event.frame as Record<string,any>})
  const context = canvas.getContext("2d")!
  const bitmap = async (data: string | Uint8Array, x = 0, y = 0) => {
    const image = await createImageBitmap(new Blob([bytes(data)], {type:"image/png"}))
    try { if (!closed) context.drawImage(image,x,y) } finally { image.close() }
  }
  return {
    get documentId(): string {return document_id},
    get region(): Mirror2RegionBinding | undefined { return undefined },
    get viewport(): BrowserViewport | null {return sequence ? browserMirrorViewport : null},
    async next() {
      if (closed || busy) throw new Error("Browser display credit unavailable")
      busy = true
      try {
        received.frame=undefined
        const result = await browserRequest(client, {op:"display_next",subscription_id,generation:binding.generation,after_sequence:sequence})
        // Response and transient event may cross due to the relay's separate
        // control/event queues. Keep exactly one credit until both arrive.
        const deadline=Date.now()+10_000
        while(result.frame_sent && !received.frame && !closed && Date.now()<deadline)await new Promise(resolve=>setTimeout(resolve,10))
        if(result.frame_sent && !received.frame && !closed)throw new Error("Browser display frame unavailable")
        const frame = received.frame as Record<string,any>|undefined
        if (!frame || closed) return false
        if (frame.subscription_id !== subscription_id || frame.tab_id !== binding.tab_id || frame.generation !== binding.generation
          || !Number.isSafeInteger(frame.sequence) || frame.sequence <= sequence || typeof frame.document_id !== "string"
          || frame.width !== 1280*binding.device_scale_factor || frame.height !== 800*binding.device_scale_factor
          || frameSize(frame) > 4*1024*1024) throw new Error("Invalid browser display frame")
        if (frame.kind === "tiles" && (frame.base_sequence !== sequence || document_id !== frame.document_id)) throw new Error("Browser display lost base")
        if (canvas.width !== frame.width || canvas.height !== frame.height) { canvas.width = frame.width; canvas.height = frame.height }
        if (frame.kind === "png") await bitmap(frame.data ?? frame.data_base64)
        else if (frame.kind === "tiles") {
          if (!Array.isArray(frame.tiles) || frame.tiles.length > 260) throw new Error("Invalid browser display tiles")
          for (const tile of frame.tiles) {
            if (![tile.x,tile.y,tile.width,tile.height].every(Number.isSafeInteger) || tile.x<0 || tile.y<0 || tile.width<=0 || tile.height<=0 || tile.x+tile.width>frame.width || tile.y+tile.height>frame.height) throw new Error("Invalid browser display tile")
            await bitmap(tile.data ?? tile.data_base64,tile.x,tile.y)
          }
        } else if (frame.kind === "video" && frame.codec === "vp09.00.10.08" && frame.key === true) {
          let failed: unknown
          const decoder = new VideoDecoder({output:image => {try {if (!closed) context.drawImage(image,0,0)} finally {image.close()}},error:error => {failed=error}})
          try {
            decoder.configure({codec:frame.codec,codedWidth:frame.width,codedHeight:frame.height})
            decoder.decode(new EncodedVideoChunk({type:"key",timestamp:frame.sequence,data:bytes(frame.data ?? frame.data_base64)}))
            await decoder.flush()
            if (failed) throw failed
          } finally {decoder.close()}
        } else throw new Error("Unsupported browser display frame")
        sequence = frame.sequence; document_id = frame.document_id
        return true
      } finally {busy=false}
    },
    input(input: KernelBrowserInput) {
      if (closed || !document_id) return Promise.reject(new Error("Browser display has no observed document"))
      return browserRequest(client,{op:"display_input",tab_id:binding.tab_id,generation:binding.generation,document_id,input})
    },
    close(options?: { preserveFrame?: boolean; suspend?: boolean; skipRemote?: boolean }) {
      return closing ??= (async () => {
        closed=true
        remove();received.frame=undefined
        if (!options?.skipRemote) await browserRequest(client,{op:"unsubscribe",subscription_id,generation:binding.generation}).catch(() => {})
        const release = releaseRelay; releaseRelay = undefined
        await release?.()
      })()
    },
  }
}


declare const __CHARIOX_BROWSER_DISPLAY_PRESENTER_URL__: string
/** Loads the presenter ahead of the first display; a failure here is retried and reported by that display's own load. */
export function preloadBrowserDisplay(document: Document): void {
 void loadModule<PresenterModule>(new URL(__CHARIOX_BROWSER_DISPLAY_PRESENTER_URL__,document.location.href).href).catch(()=>{})
}
interface PipelinedDisplay {
 start():void; next():Promise<unknown>; close(options?:{preserveFrame?:boolean}):Promise<void>; input(input:KernelBrowserInput):Promise<unknown>
 readonly binding?:Mirror2RegionBinding; readonly error:unknown; readonly running:boolean
 /** Pushed displays only (protocol 720 Tab display). */
 park?(parked:boolean):Promise<unknown>
 /** Row 1363: pushed page regions of a kernel that can put their film below the page. */
 film?(spot?:FilmSpot):Promise<FilmAnswer>
 readonly presenter?:{videoSink:{snapshot(context:CanvasRenderingContext2D):boolean|void;last?:VideoFrame|null;writeExternalFrame?(frame:VideoFrame):void;armFront?():void;front?:{hidden:boolean}|null}}
}
type PresenterModule={attachBrowserDisplay(canvas:HTMLCanvasElement,transport:object,tab:object,options:object):Promise<PipelinedDisplay>}
let nextTimingStream=0
const displaySubscriptionIdSymbol = Symbol.for('chariox.display.subscriptionId')
const displayReceivedAtSymbol = Symbol.for('chariox.display.receivedAt')
const displayEventIdSymbol = Symbol.for('chariox.display.eventId')
const blankProbeCache = new WeakMap<Document, { readonly context: CanvasRenderingContext2D }>()

/** (525): one per display loop. An interrupted display is
 * suspended and the loop's next attach resumes it; the kernel re-admits the
 * resume, so the hint is never a credential. */
export type BrowserDisplayResume = { hint: unknown }
/** use the shared worker video sink and atomic repair overlay.
 * Native capture, masking, codec dependencies and exact repairs stay in kernel. */
export async function attachBrowserDisplay(client:UserAppKernelClient,binding:BrowserBinding,canvas:HTMLCanvasElement,loadPresenter?:()=>Promise<PresenterModule>,callbacks?:{watched?:Watched;presented?(binding?:Mirror2RegionBinding,presentation?:Mirror2RegionPresentation):void;presentedSize?(viewport:BrowserViewport):void;resume?:BrowserDisplayResume;keptInDark?():boolean;tabDisplay?:boolean;sinkFactory?:()=>WritableStream<VideoFrame>;beforeAck?:()=>Promise<void>|void}){
 if(binding.target?.kind==='region'&&(client.localDaemonProtocolVersion??0)<pageRegionMinimumProtocolVersion)throw Error(`Page display regions require machine protocol ${pageRegionMinimumProtocolVersion}`)
 if(binding.target?.kind==="browser_window"&&(client.localDaemonProtocolVersion??0)<browserWindowDisplayMinimumProtocol)throw Error(`Browser window display requires machine protocol ${browserWindowDisplayMinimumProtocol}`)
 if(binding.target&&(client.localDaemonProtocolVersion??0)<519)throw Error("Browser display regions require machine protocol 519")
 if((client.localDaemonProtocolVersion??0)<browserDisplayBinaryEventMinimumProtocol)return attachLegacyBrowserDisplay(client,binding,canvas)
 if(!client.onKernelEvent)throw Error("Machine browser display events unavailable")
 const module=loadPresenter?await loadPresenter():await loadModule<PresenterModule>(new URL(__CHARIOX_BROWSER_DISPLAY_PRESENTER_URL__,canvas.ownerDocument.location.href).href)
 const document=canvas.ownerDocument,abort=new AbortController()
 let documentId: string | undefined
 let unsaidPause:{op?:string;paused?:boolean}|undefined
 // The kernel marks the first picture after its own switch to video. A later one may be painted in its place.
 let switchReceived=false,switchShown=false,switchPainted:(()=>void)|undefined
 let closed=false,skipRemoteClose=false,remoteRetired=false,paint=0,acknowledged=0,viewport: BrowserViewport | null = null,closing: Promise<void> | undefined
 // Row 2285: a paint, a failure or close() wakes every waiting next(). Nothing polls: a film that rests costs the page one timer a second.
 const waiting=new Set<()=>void>(),wake=()=>{for(const done of [...waiting])done()}
 const visible=async()=>{
  if(!document.hidden)return
  await new Promise<void>((resolve,reject)=>{
   const cleanup=()=>{document.removeEventListener("visibilitychange",changed);abort.signal.removeEventListener("abort",cancel)}
   const changed=()=>{if(!document.hidden){cleanup();resolve()}}
   const cancel=()=>{cleanup();reject(Error("Browser display closed"))}
   document.addEventListener("visibilitychange",changed);abort.signal.addEventListener("abort",cancel,{once:true})
   if(abort.signal.aborted)cancel();else changed()
  })
 }
 let releaseRelay:(()=>Promise<void>)|undefined
 let negotiatedBinding:Mirror2RegionBinding|undefined
 let negotiatedId:string|undefined
 const stream=++nextTimingStream
 const resume=callbacks?.resume
 let displayRef: PipelinedDisplay | undefined
 const regionDirectVideo = binding.target?.kind === 'region' && typeof VideoFrame !== 'undefined'
 const regionSnapshot = binding.target?.kind === 'region' ? (context: CanvasRenderingContext2D) => displayRef?.presenter?.videoSink?.snapshot(context) : undefined
 const regionWriteFrame = binding.target?.kind === 'region' && callbacks?.sinkFactory ? (frame: VideoFrame) => { displayRef?.presenter?.videoSink?.writeExternalFrame?.(frame) } : undefined
 const presenterOptions:Record<string,unknown>={
  onFailure:wake,
  onTiming:(stage:string,started:number,metadata?:Record<string,unknown>)=>browserDisplayTiming(canvas,stage,started,{...metadata,stream}),
  deviceScaleFactor:binding.device_scale_factor,bitrate:8_000_000,creditWindow:regionDirectVideo?10:5,
  ...(regionDirectVideo?{skipDraw:true}:{}),
  ...(callbacks?.sinkFactory?{sinkFactory:callbacks.sinkFactory}:{}),
  ...(callbacks?.beforeAck?{beforeAck:callbacks.beforeAck}:{}),
  ...(callbacks?.watched?{watched:callbacks.watched}:{}),
  ...(binding.target?{target:binding.target}:{}),
  // Row 1127/1301: bound quiet push-pump retirement detection on page regions (e.g. scroll geometry_size)
  // without sending any extra ACKs during active playback.
  ...(binding.target?.kind==='region'?{heartbeatMs:250}:{}),
  ...(resume?{resumeHint:resume.hint,onResumeHint:(hint:unknown)=>{resume.hint=hint}}:{}),
  // P1 (protocol 720): one page display for the Tab's life, parked while the DOM mirror paints.
  ...(callbacks?.tabDisplay?{tabDisplay:true}:{}),
  // a validated hidden key can establish or change the viewport
  // while the source is quiet. Geometry does not count as a visible paint.
  onAccepted:(frame:{css_width:number;css_height:number;reveal?:boolean})=>{
   if(frame.reveal===true)switchReceived=true
   viewport={width:frame.css_width,height:frame.css_height}
  },
  onPresented:(frame:{document_id:string;css_width:number;css_height:number;device_scale_factor?:number;sequence:number;kind:string;codec?:string;stripes?:Array<{codec:string}>},timing?:{decodedAt:number;committedAt?:number;writtenAt?:number;mediaTimestamp?:number})=>{
   // A canvas projected later than its paint shows a new-size frame stretched for a frame (live resize).
   callbacks?.presentedSize?.({width:frame.css_width,height:frame.css_height})
   documentId=frame.document_id;switchShown=switchReceived;if(switchShown)switchPainted?.()
   const presentedSubId=(Reflect.get(frame,displaySubscriptionIdSymbol) as string|undefined)??negotiatedId
   if(presentedSubId&&canvas.dataset.displaySubId!==presentedSubId)canvas.dataset.displaySubId=presentedSubId
   const received=Reflect.get(frame,displayReceivedAtSymbol)
   const videoFrame=regionDirectVideo&&frame.kind==='video'?displayRef?.presenter?.videoSink?.last??undefined:undefined
   const deviceScaleFactor: 1 | 2 | undefined = frame.device_scale_factor === 2 ? 2 : frame.device_scale_factor === 1 ? 1 : undefined
   const activeBinding = displayRef?.binding ?? negotiatedBinding
   callbacks?.presented?.(activeBinding,{sequence:frame.sequence,stream,exact:frame.kind==='png'||frame.kind==='tiles',...(deviceScaleFactor!==undefined?{deviceScaleFactor}:{}),decodedAt:timing?.decodedAt,...(timing?.writtenAt!==undefined?{writtenAt:timing.writtenAt}:{}),...(Number.isSafeInteger(timing?.mediaTimestamp)?{mediaTimestamp:timing!.mediaTimestamp}:{}),...(Number.isFinite(received)?{receivedAt:received}:{}),...(videoFrame?{videoFrame}:{}),...(regionSnapshot?{snapshot:regionSnapshot}:{}),...(regionWriteFrame?{writeFrame:regionWriteFrame}:{})})

   paint++;wake()
   if(canvas.dataset.streamKind!==frame.kind)canvas.dataset.streamKind=frame.kind
   if(timing){canvas.dataset.displayDecodedAt=String(timing.decodedAt);if(timing.committedAt!==undefined)canvas.dataset.displayCommittedAt=String(timing.committedAt);else if('displayCommittedAt' in canvas.dataset)delete canvas.dataset.displayCommittedAt}
   const presentedEventId=Reflect.get(frame,displayEventIdSymbol)
   if(typeof presentedEventId==='number'&&Number.isFinite(presentedEventId))canvas.dataset.displayEventId=String(presentedEventId)
   else if('displayEventId' in canvas.dataset)delete canvas.dataset.displayEventId
   canvas.dataset.displaySequence=String(frame.sequence)
   if(canvas.dataset.displayKind!==frame.kind)canvas.dataset.displayKind=frame.kind
   const codec=frame.codec??frame.stripes?.[0]?.codec;if(codec&&canvas.dataset.streamCodec!==codec)canvas.dataset.streamCodec=codec
  },
 }
 const display=await module.attachBrowserDisplay(canvas,{
  kernelProtocolVersion:client.localDaemonProtocolVersion,
  kernelCapabilities:client.localDaemonCapabilities??[],
  displayEventEncoding:"CXD1",
  request:async(request:{KernelBrowser?:{command?:{op?:string;paused?:boolean}}})=>{
   // Row 2033: a paused display counts as unwatched, and the machine then stops the page's sound. Without the word the kernel
   // hears of no presented picture and falls back to a short burst about every four seconds, which nobody decodes.
   const command=request.KernelBrowser?.command
   let unsaid: typeof command
   if(command?.op==="display_ack"){
    if(command.paused&&callbacks?.keptInDark?.()){const {paused:_paused,...listening}=command;unsaidPause=command;request={KernelBrowser:{command:listening}}}
    else if(command.paused)unsaidPause=undefined
    // Still dark: the late acknowledgement of a picture that was being drawn as the screen went dark.
    else if(!callbacks?.keptInDark?.()){unsaid=unsaidPause;unsaidPause=undefined}
   }
   // legacy credits pause while hidden. The shared presenter
   // bounds ACK requests and keeps the pushed relay lease alive.
   if(request.KernelBrowser?.command?.op==="display_next")await visible()
   const op=request.KernelBrowser?.command?.op
   if(closed&&(skipRemoteClose||remoteRetired)&&(op==="unsubscribe"||op==="display_suspend"))return {KernelBrowser:{result:{}}}
   if(closed&&op!=="unsubscribe"&&op!=="display_suspend")throw Error("Browser display closed")
   const lifecycle=op==="display_subscribe"||op==="display_resume"||op==="display_suspend"||op==="display_park"||op==="display_film"||op==="unsubscribe"
   let response: unknown
   try {
    // Watched again: said now, the pause makes the kernel forget the bursts nobody took. Otherwise it waits for them, up to four
    // seconds, before it sends the picture this acknowledgement asks for.
    if(unsaid)await client.send({KernelBrowser:{command:unsaid}},{timeoutMs:30_000,retryOnTimeout:false})
    response=await client.send(request,{timeoutMs:30_000,retryOnTimeout:false,...(lifecycle?{expectedFailure:isRetiredBrowserLifecycleFailure}:{})})
   } catch (error) {
    if ((op==="display_next"||op==="display_ack"||op==="display_park"||op==="display_film"||op==="display_focus")&&isRetiredDisplayReference(error)) {
     remoteRetired=true
    }
    throw error
   }
   // A pushed frame can arrive while registerBrowserDisplay is still awaiting
   // its relay binding. Keep the admitted subscribe reply before that await.
   if(op==='display_subscribe'||op==='display_resume'){
    negotiatedBinding=(response as {KernelBrowser?:{result?:Mirror2RegionBinding}}).KernelBrowser?.result
    const id=(response as {KernelBrowser?:{result?:{subscription_id?:unknown}}}).KernelBrowser?.result?.subscription_id
    negotiatedId=typeof id==='string'?id:undefined
   }
   return response
  },
  onEvent:(handler:Parameters<NonNullable<UserAppKernelClient['onKernelEvent']>>[0])=>client.onKernelEvent!(event=>{
   if(event.event==='kernel_browser_frame'&&typeof event.subscription_id==='string'&&event.frame&&typeof event.frame==='object')
    Reflect.set(event.frame,displaySubscriptionIdSymbol,event.subscription_id)
   if(negotiatedId!==undefined&&event.event==='kernel_browser_frame'&&event.subscription_id===negotiatedId&&event.frame&&typeof event.frame==='object'){
    const frame=event.frame as {kind?:string;sequence?:number;data?:ArrayBufferView},receivedAt=Reflect.get(frame,displayReceivedAtSymbol)
    if(frame.kind==='video'&&ArrayBuffer.isView(frame.data)&&Number.isFinite(receivedAt))
     browserDisplayTiming(canvas,'client_frame_bytes',receivedAt,{stream,sequence:frame.sequence,receivedAt,encodedBytes:frame.data.byteLength})
   }
   handler(event)
  }),
  // PERF_AUDIT 4.2.3 (540): the relay display registration holds frames pushed before its response.
  initialPush:typeof client.registerBrowserDisplay==="function",
  subscribeDisplay:async(value:{subscription_id:string;generation:number})=>{
   const role: "chrome" | "page" = binding.target?.kind === "browser_chrome" || binding.target?.kind === "browser_auxiliary" ? "chrome" : "page"
   const nextRelease=await client.registerBrowserDisplay?.(value.subscription_id,value.generation,{role})
   if(!nextRelease)return
   if(closed){await nextRelease();return}
   const prior=releaseRelay
   releaseRelay=nextRelease
   if(prior)await prior()
  },
  unsubscribeDisplay:async()=>{const release=releaseRelay;releaseRelay=undefined;await release?.()},
 },{tab_id:binding.tab_id,generation:binding.generation},presenterOptions)
 displayRef=display
 negotiatedBinding=display.binding??negotiatedBinding
 display.start()
 const sink=display.presenter?.videoSink
 const unregisterComposed=sink?registerComposedFrame(canvas,context=>sink.snapshot(context)):()=>{}
 return {
  get documentId(){return documentId},
  get viewport(){return viewport},
  get region(){const active=displayRef?.binding??negotiatedBinding;return active?.source_kind==='region'?active:undefined},
  generation:(display as unknown as {binding?:{generation?:number}}).binding?.generation,
  async next(){
   const deadline=performance.now()+1000
   while(!closed&&paint===acknowledged&&!display.error&&performance.now()<deadline)await new Promise<void>(resolve=>{const done=()=>{clearTimeout(timer);waiting.delete(done);resolve()};const timer=setTimeout(done,Math.max(1,deadline-performance.now()));waiting.add(done)})
   if(display.error)throw display.error
   const changed=paint!==acknowledged;acknowledged=paint;return changed
  },
  input:(input:KernelBrowserInput)=>display.input(input),
  // The kernel unparks a Tab display at the Tab's next commit; its first frame then needs no request.
  tabDisplay:(display.binding as {tab_display?:unknown}|undefined)?.tab_display===true&&typeof display.park==='function',
  switched:()=>switchShown,
  park:(parked:boolean)=>{if(parked)switchReceived=switchShown=false;return display.park?display.park(parked):Promise.reject(Error('Browser display cannot park'))},
  armReveal:()=>{if(!closed)display.presenter?.videoSink.armFront?.()},
  // Every change of this page is a drawing of the whole screen, and a picture that arrives meanwhile waits for the next
  // one. While the front canvas is up, the page has nothing to do until the kernel's first picture is on the screen there.
  revealed:async(ms=120)=>{
   const view=canvas.ownerDocument.defaultView
   if(closed||!view?.requestAnimationFrame||canvas.ownerDocument.hidden||display.presenter?.videoSink.front?.hidden!==false)return
   await new Promise<void>(resolve=>{
    const done=()=>{clearTimeout(timer);if(switchPainted===painted)switchPainted=undefined;resolve()}
    const timer=setTimeout(done,ms)
    const painted=()=>view.requestAnimationFrame(()=>view.requestAnimationFrame(done))
    if(switchShown)painted();else switchPainted=painted
    abort.signal.addEventListener('abort',done,{once:true})
   })
  },
  ...(display.film?{film:(spot?:FilmSpot)=>display.film!(spot)}:{}),
  blank:()=>{const sink=display.presenter?.videoSink;return !!sink&&canvasIsBlank(canvas,context=>sink.snapshot(context))},
  close(options?:{preserveFrame?:boolean;suspend?:boolean;skipRemote?:boolean}){
   return closing ??= (async()=>{
    closed=true;skipRemoteClose=options?.skipRemote===true;abort.abort();wake();unregisterComposed()
    if(!options?.preserveFrame&&negotiatedId&&canvas.dataset.displaySubId===negotiatedId)delete canvas.dataset.displaySubId
    // The presenter suspends whenever it can report a hint; a normal close retires the producer.
    if(!options?.suspend||remoteRetired)delete presenterOptions.onResumeHint
    await display.close(options)
   })()
  },
 }
}

// A blank native frame: undrawn (transparent), or a flat near-white centre in a 64x40 downscale (the capture's window-colour bands are ignored).
// `draw` paints the presented picture at the canvas's size: video frames live in the display sink, not on `canvas`, which
// carries only repair overlays (judging the canvas held every preview until its first exact repair).
export function canvasIsBlank(canvas: HTMLCanvasElement, draw: (context: CanvasRenderingContext2D) => void): boolean {
 if(!canvas.width||!canvas.height)return false
 const doc = canvas.ownerDocument
 let cached = blankProbeCache.get(doc)
 if(!cached){
  const probe=doc.createElement('canvas');probe.width=64;probe.height=40
  const context=probe.getContext('2d',{willReadFrequently:true});if(!context)return false
  cached = { context }
  blankProbeCache.set(doc, cached)
 }
 const { context } = cached
 context.setTransform(1,0,0,1,0,0)
 context.clearRect(0,0,64,40)
 context.scale(64/canvas.width,40/canvas.height);draw(context)
 const data=context.getImageData(8,10,48,20).data
 let low=255,high=0,alpha=0
 for(let i=0;i<data.length;i+=4){alpha=Math.max(alpha,data[i+3]!);for(let c=0;c<3;c++){const v=data[i+c]!;if(v<low)low=v;if(v>high)high=v}}
 return alpha===0||low>=240&&high-low<=12
}
