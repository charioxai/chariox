// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { addressTypingEnded } from "./address-typing.js"
import { BrowserNavigationTransition, type NavigationDisplay, browserChromeFocus, mirrorViewportSettled } from './page-navigation.js'
import { HeldClickKeeper } from './held-click.js'
import { uncoverVideo, uncoveringVideo } from './video-uncover.js'
import { browserFailureDetail, browserFailureReason, emitBrowserDiagnostic, type BrowserPageDiagnostic } from "./diagnostics.js"
import { isBrowserUnavailableError, isDisplayUnavailableError, waitForReadiness, waitUntilDisplayReady, type DisplayReadiness } from "./display-readiness.js"
import { browserInputRefused, browserVideoInterrupted, browserViewInterrupted } from "./failure-wording.js"
import { browserInputPoint, browserLetterKey, type BrowserViewport } from "./input.js"
import { WheelScrollAccumulator } from "../screenshot/wheel-scroll.js"
import { browserReadCadence } from "./read-cadence.js"
import { watchElement, type Watched } from "./watched.js"
import { callScreenIsCovering, onCallScreenCovering } from "../terminal-os/call-screen-cover.js"
import { kioskWindow } from "../terminal-os/kiosk-links.js"
import { onPageScreenBlanked, pageScreenIsBlanked } from "../terminal-os/page-screen-blank.js"
import { attachBrowserMirror2, type Mirror2Packet } from "../kernel/browser-mirror2.js"
import { Mirror2Retention } from "../kernel/browser-mirror2-retention.js"
import type { Mirror2Action, Mirror2ContextMenuRequest } from "../kernel/browser-mirror2-types.js"
import { browserWindowDisplayMinimumProtocol, type attachBrowserDisplay, type BrowserBinding } from "./display.js"
import { supportsBrowserLiveResize, supportsBrowserMirror2 } from "./mirror-policy.js"
import type { UserAppKernelClient } from "../user-app-views/contract.js"
import type { KernelBrowserInput } from "../kernel/kernel-types-kernel-browser.js"
import { BrowserKernelRequestError, isRetiredBrowserLifecycleFailure, isRetiredDisplayReference } from "@chariox/kernel-transport/browser-kernel-errors"
import { MirrorTypingHold, typingRequest, isHeldAction, isTypingLinkFailure, type FocusAction, type PagePoint, type Pin, type TypingAction, type VideoAction } from "../kernel/mirror-typing-hold.js"
import { keepPageKeys } from "./page-keys.js"
import { captureRecoveryTyping, pinPagePoint, type RecoveryCapture } from "./recovery-typing.js"
import { handOverWaiting, notePageSite, staysOnSite, type AddressedTyping, type ShownPage } from "../kernel/mirror-input-page.js"
import { LinkProbe } from "@chariox/kernel-transport/link-probe"
import { Mirror2RegionConsumer, pageRegionMinimumProtocolVersion, type Mirror2RegionBinding } from '../kernel/browser-mirror2-regions.js'
import { browserCanvasInputState } from "./canvas-text-input.js"

const UNWATCHED="unwatched"
const WHEEL_DELTA_MAX = 10000
const clampWheelDelta = (v: number): number => Math.max(-WHEEL_DELTA_MAX, Math.min(WHEEL_DELTA_MAX, Math.round(v)))
const isCdpTimeoutError = (error: unknown): boolean => /browser_cdp_timeout|kernel request timed out/.test(String((error as Error | undefined)?.message ?? error))
const scrollStaysOnSite = (from: string | undefined, to: string | undefined): boolean => !from || !to || from === to || staysOnSite(from, to)
/** A refusal that speaks of the tab or the browser, not of what the page shows: the tab changed, went, or the browser was not ready. */
const refusedForNow=(error:unknown):boolean=>error instanceof BrowserKernelRequestError
  &&(error.code==="user_domain_stale_reference"
    ||error.code==="local_transport_error"&&(/\bMP-11: stale mirror input epoch\b/.test(error.message)
      ||/\bkernel_browser_failed: MD-2: (?:host browser operation failed; refresh state|browser operation failed:)/.test(error.message)))
const OTHER_PAGE="Another page opened, so what you typed was dropped. Type it again."
export type BrowserPaintMode = "mirror" | "video" | "recovering" | "unavailable"
// A navigation preview is native video by design until the mirror takes over; only a page the
// mirror cannot show is a fallback (r47 BBC: every navigation read "Video fallback" for ~5 s).
export const paintNotice=(mode:BrowserPaintMode|null,preview:boolean):string|null=>mode==="video"&&!preview?"Video fallback":null
/** kernels from 454 serve protected video; their errors recover in place. */
export const browserVideoRecoveryMinimumProtocol = 454
// A teardown step that never answers (a display attach still in flight, a close behind a stalled relay request)
// must not stop the viewer from re-binding to the native document: the late step releases itself when it settles.
async function bounded(work:Promise<unknown>|undefined,ms:number):Promise<void>{
  let timer:ReturnType<typeof setTimeout>|undefined
  await Promise.race([work?.catch(()=>{}),new Promise(resolve=>{timer=setTimeout(resolve,ms)})])
  clearTimeout(timer)
}
export async function visibleAfter(document: Document|undefined, ms: number, active: () => boolean, signal?: AbortSignal) {
  await new Promise<void>(resolve=>{
    if(signal?.aborted||!active()){resolve();return}
    const finish=()=>{clearTimeout(timer);signal?.removeEventListener("abort",finish);resolve()}
    const timer=setTimeout(finish,ms)
    signal?.addEventListener("abort",finish,{once:true})
  })
  if(!active()||signal?.aborted||!document?.hidden)return
  await new Promise<void>(resolve=>{
    const done=()=>{
      document.removeEventListener?.("visibilitychange",check)
      signal?.removeEventListener("abort",done)
      clearInterval(poll)
      resolve()
    }
    const check=()=>{if(!active()||!document.hidden)done()}
    // Visibility and abort wake at once; the poll notices a view that went inactive without either event.
    const poll=setInterval(check,250)
    document.addEventListener?.("visibilitychange",check)
    signal?.addEventListener("abort",done,{once:true})
  })
}
const attachOptionalDisplay:typeof attachBrowserDisplay=async(...args)=>(await import("./display.js")).attachBrowserDisplay(...args)
// A navigation's native preview starts with the display presenter; load it while the person reads the first page.
const preloadOptionalDisplay=(document:Document)=>{void import("./display.js").then(module=>module.preloadBrowserDisplay(document)).catch(()=>{})}
type Mirror = {renderer:{frame:HTMLIFrameElement;activity?:()=>void}}
type Mirror2 = Awaited<ReturnType<typeof attachBrowserMirror2>>
type Display = {readonly documentId?:string;readonly region?: Mirror2RegionBinding;readonly viewport?: BrowserViewport | null;next():Promise<boolean|void>;input(value:KernelBrowserInput):Promise<unknown>;close(options?:{preserveFrame?:boolean;suspend?:boolean;skipRemote?:boolean}):Promise<void>;generation?:number;blank?():boolean}
// Protocol 560/168: only a display (the viewer's window) narrower than the canonical desktop, a phone, lays the kernel Tab out at its own size.
const CANONICAL_PAGE_WIDTH=1280
const LAYOUT_SETTLE_MS=400
// Typing waiting for the video's first document: how many keys, and how long, before it is dropped with a notice.
const HELD_TYPING_LIMIT=256,HELD_TYPING_MS=15_000,PREVIEW_TYPING_MS=2_500
const TYPING_LOST="Some of what you typed did not reach the page. Check the field and type it again."
/** Input that waits for a video. `spot`: a click's place as shares of the page; `placed: false`: known by that place only. */
type HeldInput={value:KernelBrowserInput;page:string|undefined;spot?:PagePoint;placed?:false}
/** What a person pressed or chose in the page copy; typing has `onTypingLost`. A scroll, a pointer that left or a moved focus that fails goes to the log only. */
const TOLD_WHEN_LOST:ReadonlySet<string>=new Set(['set','click','drag'])
/** A sentence about a lost press that comes again within this time (every press of one burst) is not told again. */
const LOST_NOTICE_REPEAT_MS=5_000
const typedInput=(value:KernelBrowserInput)=>value.kind==="text"||value.kind==="key"
/** A key for the video as the page copy names it; null for a chord the copy has no name for. */
const copyTyping=(value:KernelBrowserInput):TypingAction|null=>{
  if(value.kind==="text")return {kind:"text",text:value.text}
  if(value.kind!=="key")return null
  const {key,modifiers=0}=value
  if(!modifiers)return {kind:"key",key}
  if(modifiers===8)return key.length>1?{kind:"key",key:`Shift+${key}`}:{kind:"key",key}
  if(modifiers===2&&["Backspace","Delete","Enter"].includes(key))return {kind:"key",key:`Ctrl+${key}`}
  if(modifiers===2&&/^[zk]$/i.test(key))return {kind:"key",key:`Ctrl+${key.toUpperCase()}`}
  return modifiers===10&&/^z$/i.test(key)?{kind:"key",key:"Ctrl+Shift+Z"}:null
}
// A Notes selection barrier waits this long for retained input to reach the live mirror.
const SELECTION_DRAIN_MS=8000
function displayLayout(container:HTMLElement):{layout_width?:number;layout_height?:number} {
  // As laid out, not as drawn: a window that opens is drawn smaller than it is.
  const window=container.ownerDocument?.defaultView,width=container.offsetWidth??0,height=container.offsetHeight??0
  return window&&window.innerWidth<CANONICAL_PAGE_WIDTH&&width>=320&&height>=200&&width<CANONICAL_PAGE_WIDTH?{layout_width:width,layout_height:height}:{}
}
function layoutChanged(a:ReturnType<typeof displayLayout>,b:ReturnType<typeof displayLayout>):boolean {
  if(a.layout_width===undefined||b.layout_width===undefined)return a.layout_width!==b.layout_width
  return Math.abs(a.layout_width-b.layout_width)>=8||Math.abs(a.layout_height!-b.layout_height!)>=40
}

// Row 487: a video crop the view's own resize retired reconnects at once; while the kernel finishes the resize (window
// re-bind) a refused subscribe goes again every RESIZE_RETRY_MS, for RESIZE_RECONNECT_MS after the resize at most.
const RESIZE_RECONNECT_MS=3000,RESIZE_RETRY_MS=40,RESIZE_RETRIES=40
const RESIZE_APPLIED=Error("resize applied")
// A video whose area the kernel no longer takes input on: how long the next page's picture may still be on its way, and how
// long a replacement may take (and the least time between two).
const AREA_REFUSED=Error("video area refused input"),AREA_SETTLE_MS=250,AREA_RENEW_MS=5000
export function startBrowserPage(options: {
  client: UserAppKernelClient; binding: BrowserBinding; container: HTMLElement; canvas: HTMLCanvasElement
  onMode(mode: BrowserPaintMode, preview?: string): void; onError(message: string): void; onMirror(mirror: Mirror): void
  /** Something the person typed did not reach the page and never will. Unlike an interruption this is always shown to them. */
  onTypingLost?(message: string): void
  /** A press, drag or choice (not typing, not a scroll) did not reach the page and is gone; the same sentence goes to `onError` too.
   *  Once per sentence while it keeps repeating. Lost typing goes to `onTypingLost` only, so nothing is told twice. */
  onInputLost?(message: string): void
  /** A visible change, excluding empty mirror heartbeats; hosts may retain an idle preview. */
  onChanged?(): void
  /** Row 487: the video put a frame of a new page size on screen. The host places the canvas for it in the same frame: a kept
   *  stream (resize_rebind) changes size without a new read, and the read cadence can be seconds away. */
  onPresentedSize?(viewport: BrowserViewport): void
  /** Watching and retained surfaces ignore gestures before they enter an input queue. */
  inputAllowed?(): boolean
  onGeneration?(generation: number): void
  onDiagnostic?(event:BrowserPageDiagnostic):void
  /** The element whose box is the viewer's page area (not the scaled mirror inside it): the display size the Tab is laid out at. */
  displayRoot?: HTMLElement
  /** A region popup follows the existing viewport and must not lay out the shared Tab again. */
  fixedViewport?: boolean
  /** The page this tab last had on screen, kept by the host across views of the tab. */
  shownPage?: ShownPage
  mirrorRetryMs?: number
  mirrorBusyRetryMs?: number
  /** How often a view that cannot hear the kernel asks whether it is back (default 750 ms). */
  linkProbeMs?: number
  transientFallbackRetryMs?: number
  teardownMs?: number
  interruptionNoticeMs?: number
  videoFallback?: boolean
  /** Whether a person can see the page area (default: its document is shown and it is in view). An unwatched page holds no stream. */
  watched?: Watched
  /** Shared sheet/font cache across tab switches and parked controller remounts of the same kernel binding. */
  retention?: Mirror2Retention
  /** Row 486: a Tab warmed ahead of a click (hover) fetches its page while hidden, so the click shows it at once. */
  prefetch?: boolean
  /** How long a page that is no longer watched keeps its mirror before releasing it (a tab switch and back repaints at once). Default 60 s; 0 releases at once (suspended phone surface). */
  hideGraceMs?: number | (() => number)
  /** A link was pressed in the mirror ("link"), or the Tab committed a new `document` the mirror cannot show yet ("committed"). */
  onNavigation?(phase: "link" | "committed", document?: string): void
  /** Row 486: the kernel's page plays video or audio (the mirror header `media_playing`, local 1015), muted or not. The
   *  last value stands while the hidden page has no stream: a Tab that played when it was hidden is kept warm. */
  onMediaPlaying?(playing: boolean): void
  /** Row 1524: a `<video>` region of the shown mirror gets new pictures now. */
  onVideoMoving?(moving: boolean): void
  /** Row 662: invoked when a mirrored page right-click was not consumed by the page itself. */
  onContextMenu?(request: Mirror2ContextMenuRequest): void
  /** Protocol 1024: pre-attached Mirror2 subscription returned inline by a foreground `open` command. */
  initialMirrorSubscription?: Record<string, unknown>
  /** Row 668: false while the kernel browser display is restarting/recovering; viewers wait until true before re-subscribing. */
  displayReady?: DisplayReadiness
  /** Row 668: initial backoff before standalone display-readiness `state` probes (default 1000 ms). */
  displayReadyProbeMs?: number
}, adapters: {mirror2?:typeof attachBrowserMirror2;display:(...args:Parameters<typeof attachBrowserDisplay>)=>Promise<Display>;preloadDisplay?:(document:Document)=>void} = {mirror2:attachBrowserMirror2,display:attachOptionalDisplay,preloadDisplay:preloadOptionalDisplay}) {
  let active=true, mirror2: Mirror2|undefined, display: NavigationDisplay|undefined, endedDisplay: NavigationDisplay|undefined
  let resumedFrame:Promise<boolean|void>|undefined
  let resumedNext:Promise<boolean|void>|undefined
  let retiringMirror:Promise<void>|undefined
  let pendingSubscription: Record<string, unknown> | undefined = options.initialMirrorSubscription
  const closePendingSubscription = () => {
    const unused = pendingSubscription; pendingSubscription = undefined
    if (unused && typeof unused.subscription_id === "string" && unused.subscription_id.length > 0 && unused.tab_id === options.binding.tab_id && unused.generation === options.binding.generation) {
      void options.client.send({ KernelBrowser: { command: { op: "mirror_close", subscription_id: unused.subscription_id, generation: options.binding.generation } } }, { timeoutMs: 8000, retryOnTimeout: false, expectedFailure: isRetiredBrowserLifecycleFailure }).catch(() => {})
    }
  }
  const retryAbort=new AbortController()
  const displayReady=options.displayReady
  const ownWatch=options.watched?undefined:watchElement(options.displayRoot??options.container),watched:Watched=options.watched??ownWatch!
  const cadence=browserReadCadence(options.canvas.ownerDocument)
  const started=performance.now()
  const diagnostic=(stage:string,error:unknown,extra:Partial<BrowserPageDiagnostic>={})=>{
    const reason=browserFailureReason(error),detail=reason==='local_transport_error'?browserFailureDetail(error):null
    const event={stage,reason,elapsed_ms:Math.round(performance.now()-started),...(detail?{detail}:{}),...extra}
    options.onDiagnostic?.(event);emitBrowserDiagnostic(options.container,event)
  }
  let mirrorViewport:BrowserViewport|null=null
  let mirrorPixels:{width:number;height:number}|null=null
  let transition:BrowserNavigationTransition|undefined
  // Without the video lane there is no transition object, but the renderer still holds the previous page inert until the next one paints.
  const heldClicks=options.videoFallback===false?new HeldClickKeeper(options.container,()=>true,state=>diagnostic('held_click',state),()=>mirror2?.renderer.releaseTypeAhead?.()):undefined
  let mirrorSelection:boolean|undefined
  type Mirror2Outcome = { failure: unknown; painted: boolean; completed?: boolean; kernelFallback?: boolean; stoodMs?: number; askedLong?: boolean }
  // (protocol 503): pushed snapshot + compact deltas. The renderer keeps
  // credits outstanding; a labelled kernel fallback selects protected video.
  let stopMirror2=()=>{}
  let stopBgProbe=()=>{}
  let advanceProbe:(()=>void)|undefined
  let heldMirror:Mirror2|undefined
  let movingMirrors=0
  // The live mirror's subscription, document and last packet: where typing that waited is sent again.
  let epoch:{tab_id:string;generation:number;document_id:string;subscription_id:string;sequence:number}|undefined
  const epochOf=(packet:Mirror2Packet)=>({tab_id:packet.tab_id,generation:packet.generation,document_id:packet.document_id,subscription_id:packet.subscription_id,sequence:packet.sequence})
  // a timeout may follow application. Reconcile the original
  // command receipt before rebinding any action to the replacement mirror.
  let typingPaused=false
  // Row 486: a hidden Tab that released its mirror past hideGraceMs keeps its painted frame while healthy;
  // returning to it is not a link outage and must not flash "Reconnecting…" or stall first input on LinkProbe.
  let parked=false
  let typingWaiting=false
  // Part of what was held was lost while the rest still went out: the person is told when that is done, too.
  let lostNotice=""
  // The live video is the page the person sees and works on, from its first picture until a copy takes over again.
  let videoView=false
  // Its page size, for a press made while the video is being replaced.
  let shownViewport:BrowserViewport|null=null
  // A 15 s outage plus mirror reconstruction can exceed the old 20 s limit.
  // Keep a bounded minute of typing; the existing 256-action cap still applies.
  const typingLost=(message:string)=>{if(!active)return;options.onError(message);options.onTypingLost?.(message)}
  let pressNotice={message:"",at:-Infinity}
  const pressLost=(message:string)=>{
    if(!active)return
    options.onError(message)
    const at=performance.now(),repeated=message===pressNotice.message&&at-pressNotice.at<LOST_NOTICE_REPEAT_MS
    pressNotice={message,at}
    if(!repeated)options.onInputLost?.(message)
  }
  /** Input that did not reach the page. Row 1721: each loss is told in one place: typing on the page itself, a press alone
   *  through the host; a lost scroll (neither) goes to the log only. */
  const inputLost=(message:string,typed:boolean,pressed=true)=>{if(typed)typingLost(message);else if(pressed)pressLost(message);else options.onError(message)}
  const typing=new MirrorTypingHold({now:()=>performance.now(),maxAgeMs:60_000,max:256,retryMs:500,slowMs:1500,trace:(event,detail)=>diagnostic('typing_'+event,'ok',{detail:String(detail)}),
    page:()=>epoch?.document_id,
    ready:()=>!!(active&&!typingPaused&&displayReady?.value!==false&&mirror2&&epoch&&probe.answering),
    prepare:(held:TypingAction)=>{
      // A key typed on the video carries its modifiers as bits: the copy names them in the key.
      const action=held.kind==='key'&&held.modifiers?copyTyping(held)??held:held
      const request={KernelBrowser:{command:{op:'mirror_input',...epoch!,action}}}
      const commandIdentity={commandId:crypto.randomUUID()}
      return typingRequest(options.client,request,{commandIdentity,timeoutMs:2000,retryOnTimeout:false},epoch!.generation)
    },
    client:()=>options.client,generation:()=>epoch?.generation,
    pin:action=>mirror2?.renderer.pin?.(action),point:action=>mirror2?.renderer.point?.(action),resolve:locator=>mirror2?.renderer.resolve?.(locator)??null,isTextEditable:nodeId=>mirror2?.renderer.isTextEditable?.(nodeId)??false,
    frame:()=>mirror2?.renderer.painted!==false?mirror2?.renderer.frame:undefined,
    video:()=>videoView&&active&&!(mirror2&&epoch)?(action,page)=>typeToVideo(action,page):undefined,
    refused:(error,lossFollows)=>{diagnostic('typing_refused',error,{detail:error.code??'unknown'});(lossFollows?options.onError:typingLost)(browserInputRefused(browserFailureReason(error)))},
    lost:count=>{diagnostic('typing_lost','ok',{detail:String(count)});typingLost(TYPING_LOST)},
    changed:waiting=>{typingWaiting=waiting;if(active&&!parked)options.onError(waiting?"Reconnecting… what you typed is kept and goes out when the page is back":lostNotice);if(!waiting)lostNotice="";if(waiting){if(displayReady?.value!==false)probe.start()}else probe.stop()}})
  // The link is back (the kernel answered after not answering): a retry wait ends now and a stalled mirror subscribes again at once.
  const handOverTyping=(handed:Mirror2)=>handed.renderer.holdPendingTyping?.((action,page,pin,at)=>typing.hold(action,page,pin,at),outcome=>typing.awaiting(outcome))
  let wake=new AbortController(), restartMirror:((reason?:string)=>void)|undefined, promotePendingMirror:(()=>void)|undefined, previewHistory:((url:string,expectedEpoch?:number)=>boolean)|undefined, cancelHistory:((expectedEpoch?:number)=>boolean)|undefined, previewHistoryEpoch:(()=>number|undefined)|undefined
  // A stream runs only while a person can see it: the mirror is released when the page stops being watched and
  // subscribed again (one snapshot, the painted frame held meanwhile) when it is seen. The display streams follow `watched` themselves.
  // A short hide (a tab switch and back) keeps the subscription: only a hide that outlasts the grace releases it.
  let hideTimer:ReturnType<typeof setTimeout>|undefined
  // Row 1826: on a dark screen or behind a full-screen call sheet the person may still listen, and the machine pauses the
  // sound of a page without a viewer. The page that was seen keeps its mirror at rest (and its region video paused) until
  // the screen or call sheet clears. (What plays is no guide: `media_playing` misses some players, and it is false between tracks.)
  let keptInDark=false
  const pageCovered=()=>pageScreenIsBlanked()||callScreenIsCovering()
  const pageView=options.canvas.ownerDocument?.defaultView??options.container.ownerDocument?.defaultView
  const onPhoneScreen=()=>Boolean(pageView&&kioskWindow(pageView,pageView.location?.href??""))
  onPhoneScreen()
  const restLeftOnHide=()=>onPhoneScreen()?{left:true}:undefined
  const onCoverChange=()=>{if(keptInDark&&!pageCovered()){keptInDark=false;if(!watched.value){scheduleReleaseOnHide();if(hideGraceMs()>0)mirror2?.rest?.(restLeftOnHide())}}}
  const stopBlanked=onPageScreenBlanked(onCoverChange)
  const stopCovered=onCallScreenCovering(onCoverChange)
  let releaseVideoOnHide:(()=>void)|undefined
  const hideGraceMs=()=>typeof options.hideGraceMs==="function"?options.hideGraceMs():(options.hideGraceMs??60_000)
  const scheduleReleaseOnHide=()=>{
    clearTimeout(hideTimer);hideTimer=undefined
    const grace=hideGraceMs()
    if(grace<=0)restartMirror?.(UNWATCHED)
    else hideTimer=setTimeout(()=>{hideTimer=undefined;restartMirror?.(UNWATCHED)},grace)
  }
  let resizedAt=-Infinity,resizeRetries=0,resizeApplied=false,areaRefused=false
  const unwatch=watched.subscribe(value=>{
    clearTimeout(hideTimer);hideTimer=undefined
    if(value){restoreChromeFocus(true);mirror2?.wake?.()}
    keptInDark=!value&&pageCovered()
    if(!value&&!keptInDark)scheduleReleaseOnHide()
    // Row 486 / 1826 / 2285: a hidden page keeps one long poll; a flush ends the others now (the kernel admits 64 pending replies for all viewers).
    // On the phone's own screen (kiosk=1), leaving the page (Home or lit lock: !keptInDark) sets `left: true`; a dark screen (or lock with dark screen) omits it so activeTarget stays watched.
    // Everywhere else (computer, narrow desktop window, or a computer viewing the phone remotely), hiding sends a plain flush so the tab stays watched through hideGraceMs.
    if(!value&&(keptInDark||hideGraceMs()>0))mirror2?.rest?.(keptInDark?undefined:restLeftOnHide())
  })
  // Row 486: a page warmed while hidden (prefetch) never sees a hide: its grace starts now, so a hovered Tab that is not
  // shown gives its stream back like any hidden one and keeps its painted page.
  if(options.prefetch&&!watched.value)scheduleReleaseOnHide()
  const untilWatched=()=>new Promise<void>(resolve=>{
    if(watched.value||!active){resolve();return}
    const done=()=>{off();retryAbort.signal.removeEventListener("abort",done);resolve()}
    const off=watched.subscribe(value=>{if(value)done()})
    retryAbort.signal.addEventListener("abort",done,{once:true})
  })
  // The person's display sets the layout width of the kernel Tab: a narrower display re-lays the page out (phone width).
  let appliedLayout:ReturnType<typeof displayLayout>={}
  const layoutNow=()=>!options.fixedViewport&&(options.client.localDaemonProtocolVersion??0)>=browserWindowDisplayMinimumProtocol?displayLayout(options.displayRoot??options.container):{}
  let layoutTimer:ReturnType<typeof setTimeout>|undefined
  const resizeObserver=typeof ResizeObserver==='undefined'||supportsBrowserLiveResize(options.client.localDaemonProtocolVersion)?undefined:new ResizeObserver(()=>{
    clearTimeout(layoutTimer)
    layoutTimer=setTimeout(()=>{if(active&&restartMirror&&layoutChanged(appliedLayout,layoutNow()))restartMirror('layout changed')},LAYOUT_SETTLE_MS)
  })
  resizeObserver?.observe(options.displayRoot??options.container)
  const retryNow=()=>{const woken=wake;wake=new AbortController();woken.abort()}
  const retrySignal=()=>AbortSignal.any([retryAbort.signal,wake.signal])
  const probe:LinkProbe=new LinkProbe({intervalMs:options.linkProbeMs??750,
    ask:()=>displayReady&&!displayReady.value?Promise.reject(Error("Browser display restarting")):options.client.send({KernelBrowser:{command:{op:'state'}}},{timeoutMs:1500,retryOnTimeout:false}),
    answered:()=>{if(active)typing.poke()},
    failed:()=>{if(!active||!parked)return;parked=false;if(typingWaiting)options.onError("Reconnecting… what you typed is kept and goes out when the page is back")},
    resumed:()=>{if(!active||displayReady&&!displayReady.value)return;retryNow();restartMirror?.();if(mirrorRetryAt!==Infinity)mirrorRetryAt=Date.now()}})
  const unwatchDisplayReady=displayReady?.subscribe(ready=>{if(!ready){probe.stop();clearInterruptionNotice();return}if(!active)return;if(typingPaused&&mirror2)probe.start(true);else if(typingWaiting){if(mirror2&&epoch){probe.noteAnswer();typing.poke()}else probe.start()}})
  const online=()=>{if(active&&displayReady?.value!==false)retryNow()}
  options.canvas.ownerDocument?.defaultView?.addEventListener("online",online)
  let recovering=false
  let videoPainted=false
  let videoUnavailable: unknown
  let deferredHeldRelease:(() => void)|undefined
  let flushRevealWait:(() => void)|undefined
  // The mirror closes before its held frame goes, whoever ends the wait.
  let closeRetiredMirror:(()=>void)|undefined
  const flushDeferredHeld=()=>{flushRevealWait?.();closeRetiredMirror?.();const run=deferredHeldRelease;deferredHeldRelease=undefined;run?.()}
  const displayInputs=new Set<Promise<unknown>>()
  // Typing that arrives while the video has no displayed document (a new subscription before its first frame, or a
  // reconnect) is kept in order and sent once a document shows, as the mirror keeps what is typed while it reconnects.
  const heldTyping:HeldInput[]=[]
  // A held click went nowhere: the keys typed after it were meant for what it would have reached.
  let clickLost=false
  // The document last on screen, as copy or as video: what is typed while the video has none was typed for it. Before the
  // tab showed any page, typing is for the first one.
  const shownPage=options.shownPage??{}
  let heldTimer:ReturnType<typeof setTimeout>|undefined
  const dropHeldTyping=()=>{heldTyping.length=0;clickLost=false;clearTimeout(heldTimer);heldTimer=undefined}
  // What was typed after an address goes to the page it opened, on the copy or on the video that shows it.
  let previewed:{addressed:AddressedTyping;since:number}|undefined,previewTimer:ReturnType<typeof setTimeout>|undefined
  const nowShown=(document:string|undefined)=>{
    shownPage.document_id=document
    const addressed=shownPage.addressed,reach=document&&addressed?.reach(document)
    if(!document||!addressed||!reach||reach==="waits")return
    // A preview is only the picture of a page on its way: its copy, or its video when it gets no copy, takes the keys as the page
    // does (a page without a field of its own hears them too). One that stays longer takes them itself.
    if(reach==="arrived"&&transition?.showing){
      if(previewed?.addressed!==addressed)previewed={addressed,since:performance.now()}
      const left=previewed.since+PREVIEW_TYPING_MS-performance.now()
      if(left>0){clearTimeout(previewTimer);previewTimer=setTimeout(()=>shownPage.showing?.(),left);return}
    }
    addressed.end()
    if(reach==="other_page"){if(addressed.typed.length)typingLost(OTHER_PAGE);return}
    if(options.canvas.hidden!==false){for(const action of addressed.typed)mirror2?.renderer.typeFor?.(document,action);return}
    // A click lost on the page before has nothing to do with these.
    if(!heldTyping.length&&!refusedInputs.length)clickLost=false
    for(const value of addressed.typed)holdForVideo({value,page:document})
  }
  shownPage.showing=()=>{if(active)nowShown(shownPage.document_id)}
  const teardownMs=options.teardownMs??3000
  let captureOff:RecoveryCapture|undefined
  // The document the person sees, which is not always the live copy's: the video or a held copy can be over it, and a page
  // visited before or the previous page stays until the next one paints.
  const seenDocument=(renderer:Mirror2['renderer'])=>
    (options.canvas.hidden===false||heldMirror&&heldMirror.renderer!==renderer?undefined:renderer.shownDocument)??shownPage.document_id
  // A press that began on the view before this one ended here. Holding it starts the link's check anew, and a view that just
  // painted has answered that check already.
  const pressEnded=(click:FocusAction,page:string|undefined,pin?:Pin,at?:PagePoint)=>{
    if(!active||options.inputAllowed?.()===false)return
    typing.hold(click,page,pin,at)
    if(!captureOff){probe.noteAnswer();typing.poke()}
  }
  const captureKeys=(renderer:Mirror2['renderer'])=>{
    const frame=renderer.frame
    if(captureOff){captureOff.refocus();return}
    captureOff=frame.ownerDocument&&options.container.ownerDocument?captureRecoveryTyping(frame,options.container,(action,pin,at,page)=>captureOff&&page===undefined?typing.hold(action,seenDocument(renderer),pin,at):pressEnded(action as FocusAction,page,pin,at),{page:()=>seenDocument(renderer),pressedAt:()=>renderer.pressedAt}):undefined
  }
  function restoreChromeFocus(includeBand=false) {
    if(!active||!watched.value||options.inputAllowed?.()===false)return
    const chrome=browserChromeFocus(options.canvas,true,includeBand)
    if(!chrome)return
    const renderer=mirror2?.renderer
    // While the video is over it, a copy that is ready takes no focus yet.
    if(!transition?.showing&&renderer?.acceptsInput===true&&!typingPaused&&epoch&&!renderer.frame.inert) {
      chrome.blur();renderer.frame.focus({preventScroll:true});renderer.setInteractive?.(true,true)
    } else if(heldMirror&&captureOff) {
      chrome.blur();captureOff.focus()
    } else if(!options.canvas.hidden&&videoShowsDocument()) {
      chrome.blur();options.canvas.focus({preventScroll:true})
    }
  }
  // The window kept the focus while letters typed after an address waited in it. The page takes it once they are out and it is ready.
  const browserWindow=options.canvas.closest?.('[data-room-browser]')
  let focusOwed=false
  const takeOwedFocus=()=>{if(focusOwed){restoreChromeFocus();focusOwed=!!browserChromeFocus(options.canvas)}}
  const addressEnded=()=>{if(active){focusOwed=true;takeOwedFocus()}}
  browserWindow?.addEventListener(addressTypingEnded,addressEnded)
  // After a followed link the keys stay with the page. Its copy takes them when it gets one; a page that stays a video takes them here,
  // with what was typed on the way to it.
  const pageKeys=keepPageKeys(options.canvas,options.container,input=>{
    if(!active||mirror2||!watched.value||options.inputAllowed?.()===false||heldTyping.length>=HELD_TYPING_LIMIT)return false
    holdForVideo({value:input,page:shownPage.document_id});return true
  })
  let pageKeysTimer:ReturnType<typeof setTimeout>|undefined
  // Counted from the first picture of the followed page: a page that keeps moving waits no longer than a still one.
  const previewTakesKeys=(take:()=>void)=>{if(pageKeys.held())pageKeysTimer??=setTimeout(()=>{pageKeysTimer=undefined;take()},PREVIEW_TYPING_MS)}
  const endPreviewKeys=()=>{clearTimeout(pageKeysTimer);pageKeysTimer=undefined}
  const keepTypeAhead=(copy:Mirror2|undefined)=>{for(const {action,page} of copy?.renderer.takeTypeAhead?.()??[])if(action.kind==="text"||action.kind==="key")typeToVideo(action,page)}
  const videoTakesKeys=()=>{
    if(!pageKeys.held()||!active||!watched.value||options.inputAllowed?.()===false||options.canvas.hidden||!videoShowsDocument())return
    pageKeys.done();keepTypeAhead(mirror2);flushHeldTyping()
    // A click on the video already gave it the focus, perhaps in the middle of a word an input method composes.
    if(!browserCanvasInputState(options.canvas).focused)options.canvas.focus({preventScroll:true})
  }
  const releaseHeld=(preserveTyping=false)=>{
    if(!preserveTyping){
      const restore=captureOff?.(mirror2?.renderer.frame)
      captureOff=undefined
      if(restore)mirror2?.renderer.setInteractive?.(true,true)
    }
    const held=heldMirror
    heldMirror=undefined
    // close removes the held view synchronously. Its remote reply already had
    // a bounded wait at teardown and must not delay the replacement frame.
    void held?.close().catch(()=>{})
  }
  // The keyboard is in the page's copy, or in the sink that catches keys for the next one.
  const copyHasKeyboard=()=>{const frame=heldMirror?.renderer.frame,at=options.canvas.ownerDocument?.activeElement as HTMLElement|null|undefined;return Boolean(frame&&at&&(at===frame||at.dataset?.browserRecoveryTyping!==undefined))}
  // The video took over from a copy: the keys caught for the next copy go to the video, those already caught first, and so
  // does the keyboard. A page over the copy's size may get no copy for minutes; every key typed until then was lost.
  const videoTakesTyping=(keyboard:boolean)=>{
    videoView=true
    if(captureOff){
      const typed=captureOff()
      captureOff=undefined
      keyboard||=typed
    }
    if(keyboard&&options.inputAllowed?.()!==false)options.canvas.focus({preventScroll:true})
    typing.poke()
  }
  // The sheets and fonts the view received outlive the subscription of each page: the next page of a site names them instead of carrying them again.
  const ownsRetention=!options.retention
  const retention=options.retention??new Mirror2Retention()
  const runMirror2=async(attach:typeof attachBrowserMirror2, background?:{onPromoted:()=>void}):Promise<Mirror2Outcome>=>{
    let bgMode=Boolean(background)
    let bgPromoting=false
    let completed=false
    const applyLayoutVars=()=>{
      appliedLayout=layoutNow()
      // The mirror frames take the layout size (CSS px) so the replica lays out like the kernel's Tab; unset = canonical 1280x800.
      // With live resize the surface sets that size itself: a restart keeps it, so the new frame is never made at the canonical size first.
      for(const [name,value] of [['--mirror-frame-width',appliedLayout.layout_width],['--mirror-frame-height',appliedLayout.layout_height]] as const)
        if(value===undefined){if(!supportsBrowserLiveResize(options.client.localDaemonProtocolVersion))options.container.style?.removeProperty?.(name)}else options.container.style?.setProperty?.(name,`${value}px`)
    }
    if(!bgMode){
      flushDeferredHeld()
      mirrorSelection=undefined
      applyLayoutVars()
    } else {
      appliedLayout=layoutNow()
    }
    let settle:(reason:unknown)=>void=()=>{}
    const ended=new Promise<unknown>(resolve=>{settle=resolve})
    if(bgMode){
      stopBgProbe=()=>settle("closed")
    }else{
      stopMirror2=()=>settle("closed")
      restartMirror=(reason="link resumed")=>settle(new Error(reason))
    }
    let first=true, current=true, failure:unknown, kernelFallback=false
    // For row 2018: how long the copy stood with answers coming in, and whether the subscription asked again for long itself before it gave up.
    let paintedAt=0, answeredAt=0, askedLong=false
    let own:Mirror2|undefined
    let pendingBgPacket:Mirror2Packet|undefined
    let paintedFrame: HTMLIFrameElement | undefined
    let previewPosition = ""
    let replacementPacket: Mirror2Packet | undefined
    let replacementReady = false, replacementChecking = false
    let replacementTimer: ReturnType<typeof setTimeout> | undefined
    let warmTimer: ReturnType<typeof setTimeout> | undefined, warmed = false, snapshotComplete = false, preloaded = false
    const preloadDisplayOnce = () => {
      if (preloaded || !watched.value || options.videoFallback === false) return
      preloaded = true
      adapters.preloadDisplay?.(options.canvas.ownerDocument)
    }
    const scheduleWarm = () => {
      if (warmed || !snapshotComplete || !watched.value || options.videoFallback === false || (options.client.localDaemonProtocolVersion ?? 0) < 720) return
      warmed = true
      warmTimer = setTimeout(() => {
        warmTimer = undefined
        if (active && current && watched.value && !transition?.active && displayReady?.value !== false) ensureTransition().warm()
        else if (!watched.value) warmed = false
      }, 200)
    }
    const unwatchWarm = watched.subscribe(value => {
      if (!active || !current) return
      if (value) {
        if (!first) preloadDisplayOnce()
        scheduleWarm()
      } else if (warmTimer !== undefined) {
        clearTimeout(warmTimer); warmTimer = undefined; warmed = false
      }
    })
    const considerReplacement = async () => {
      if (!active || !current || replacementChecking || !heldMirror || !mirror2 || !replacementPacket) return
      const candidate = mirror2, packet = replacementPacket
      replacementChecking = true
      try {
        const settled = mirrorViewportSettled(packet, candidate.renderer)
        const ready = settled && await candidate.renderer.readyForHandover?.(true)
        if (ready && active && current && mirror2 === candidate && replacementPacket === packet && !transition?.active) {
          replacementReady = true
          candidate.renderer.handover?.()
          present(packet)
        }
      } catch (error) { if (active && current) diagnostic('mirror_replacement_wait', error, { wire: 2 }) }
      finally {
        replacementChecking = false
        if (active && current && heldMirror && !replacementReady && replacementTimer === undefined) replacementTimer = setTimeout(() => {
          replacementTimer = undefined
          void considerReplacement()
        }, 100)
      }
    }
    const regions = (options.client.localDaemonProtocolVersion ?? 0) >= pageRegionMinimumProtocolVersion ? new Mirror2RegionConsumer(options.binding,
      (binding, canvas, presented, sinkFactory, beforeAck) => adapters.display(options.client, binding, canvas, undefined, { presented, watched, sinkFactory, beforeAck }),
      error => { if (active && current) diagnostic('mirror_region_still', error, { wire: 2 }) },
      // A mirror's last word can come after its replacement's first.
      moving => { movingMirrors += moving ? 1 : -1; options.onVideoMoving?.(movingMirrors > 0) }) : undefined
    const present = (packet: Mirror2Packet) => {
      if (!active || !current || packet.fallback) return
      if (bgMode) {
        if (packet.snapshot_complete === false && packet.snapshot_viewport_complete !== true) return
        pendingBgPacket = packet
        if (own?.renderer.painted === false || bgPromoting) return
        bgPromoting = true
        void (async () => {
          try {
            if (own?.renderer.readyForHandover && own.renderer.handover) {
              const ready = await own.renderer.readyForHandover(true)
              if (!ready || !active || !current || !bgMode) return
              own.renderer.handover()
            }
            if (displayInputs.size) await Promise.allSettled([...displayInputs])
            if (!active || !current || !bgMode || !own) return
            if (browserCanvasInputState(options.canvas).composing) return // the next packet asks again
            const promotedPacket = pendingBgPacket ?? packet
            bgMode = false
            flushDeferredHeld()
            stopBgProbe = () => {}
            mirror2 = own
            // A quiet page sends no further packet: what was held goes out now.
            epoch = epochOf(promotedPacket)
            stopMirror2 = () => settle("closed")
            restartMirror = (reason = "link resumed") => settle(new Error(reason))
            applyLayoutVars()
            present(promotedPacket)
            background!.onPromoted()
          } catch (error) {
            if (active && current && bgMode) settle(error)
          } finally {
            bgPromoting = false
          }
        })()
        return
      }
      if (packet.snapshot_complete !== false || packet.snapshot_viewport_complete === true) completed = true
      // A mirror being replaced after a link loss shows nothing new: the held view and its keyboard stay until the replacement paints.
      if (typingPaused && !first) return
      if (transition?.active) { transition.packet(packet); return }
      // A replacement subscription keeps the painted page until its styles and images settle.
      if (heldMirror && !replacementReady && mirror2?.renderer.readyForHandover && mirror2.renderer.handover) {
        if (heldMirror.renderer.documentId && packet.document_id && packet.document_id !== heldMirror.renderer.documentId) {
          // Row 2253: the tab navigated while suspended; drop the old document immediately instead of holding it on screen.
          releaseHeld()
          replacementReady = true
          mirror2.renderer.handover()
        } else {
          replacementPacket = packet
          void considerReplacement()
          return
        }
      }
      // a bounded reset's head-only prefix is not a paint.
      // The renderer advances its sequence offscreen until content is visible.
      if (mirror2?.renderer.painted === false) { mirrorSelection=undefined; return }
      if (mirror2 && paintedFrame !== mirror2.renderer.frame) {
        paintedFrame=mirror2.renderer.frame;options.onMirror(mirror2)
      }
      const selected=packet.selection
      mirrorSelection=selected===undefined?undefined:!!selected&&(selected.anchor_id!==selected.focus_id||selected.anchor_offset!==selected.focus_offset)
      typingPaused=false
      // The person typed on the video this copy replaces: the keyboard goes with the page, or their next keys reach nothing.
      const typed=videoView&&browserCanvasInputState(options.canvas).focused
      videoView=false
      releaseHeld()
      if(first)restoreChromeFocus()
      // A window that opens, joins or reloads with the person's focus on its own chrome (its section, or the dock's Browser
      // button that opened it) hands focus to the page, as Chrome focuses a page it loads: the page's focused element (and its
      // ring), or else its document, takes the keys. Focus anywhere else (the composer, another pane, a text field) stays.
      // A copy still held for its navigation's handover cannot take focus yet: the handover gives it (page-navigation.ts).
      if(first&&!mirror2?.renderer.frame?.inert){const chrome=browserChromeFocus(options.canvas);if(chrome){chrome.blur();if(packet.focused)mirror2?.renderer.setInteractive?.(true,true);else mirror2?.renderer.frame?.focus()}}
      answeredAt=performance.now()
      if(first){first=false;paintedAt=answeredAt;parked=false;probe.noteAnswer();if(!typingWaiting)probe.stop();preloadDisplayOnce();diagnostic("mirror_first_paint","painted",{wire:2,sequence:packet.sequence,detail:`layout=${appliedLayout.layout_width??0}x${appliedLayout.layout_height??0};css=${packet.css_width}x${packet.css_height}`});if(recovering){recovering=false;options.onError("")};if(options.prefetch&&!watched.value){clearTimeout(hideTimer);const grace=Math.min(hideGraceMs(),1_000);if(grace<=0)restartMirror?.(UNWATCHED);else hideTimer=setTimeout(()=>{hideTimer=undefined;restartMirror?.(UNWATCHED)},grace)}}
      if(packet.snapshot_complete || packet.snapshot_viewport_complete){snapshotComplete=true;scheduleWarm()}
      mirrorViewport=transition?.mirrorViewport(packet)??{width:packet.css_width,height:packet.css_height}
      mirrorPixels={width:mirrorViewport.width*packet.device_scale_factor,height:mirrorViewport.height*packet.device_scale_factor}
      if(options.container.style)options.container.style.opacity="";options.container.inert=false;options.canvas.hidden=true
      if(typed){(options.canvas.ownerDocument?.activeElement as HTMLElement|null)?.blur?.();mirror2?.renderer.frame?.focus?.({preventScroll:true});mirror2?.renderer.setInteractive?.(true,true)}
      videoPainted=false
      heldGoesToCopy(packet.document_id)
      nowShown(packet.document_id)
      takeOwedFocus()
      sizeRecovery='inactive'
      options.onMode("mirror")
      const position = JSON.stringify([packet.scroll, packet.focused, packet.selection, packet.fragment])
      if (packet.reset || packet.nodes?.length || packet.ops?.length || packet.resources?.length || packet.tiles?.length || Object.keys(packet.sheets ?? {}).length || position !== previewPosition) options.onChanged?.()
      previewPosition = position
      typing.poke()
    }
    const ensureTransition=()=>transition??=new BrowserNavigationTransition({container:options.container,canvas:options.canvas,
      attach:()=>adapters.display(options.client,options.binding,options.canvas,undefined,{tabDisplay:true,watched,keptInDark:()=>!current&&!!display&&keptInDark,presentedSize:size=>{if(!current&&display)presentedSize(size)}}),mirror:()=>mirror2,
      video:document=>{if(active&&current){videoPainted=true;options.onMode('video',document);flushHeldTyping();restoreChromeFocus()
        previewTakesKeys(()=>{if(current&&transition?.showing)videoTakesKeys()})}},
      pageKeys:pageKeys.held,mirrorPaint:packet=>{endPreviewKeys();pageKeys.done();present(packet)},
      committed:document=>{if(active&&current)options.onNavigation?.("committed",document)},
      parked:async()=>(await options.client.send<{KernelBrowser?:{result?:{parked_input?:number}}}>({KernelBrowser:{command:{op:'state'}}},{timeoutMs:8000,retryOnTimeout:false}))?.KernelBrowser?.result?.parked_input??0,
      diagnostic:(stage,error)=>{if(active&&current)diagnostic(stage,error,{wire:2})}})
    previewHistory=(url:string,expectedEpoch?:number)=>active&&current&&!!mirror2&&!!mirrorViewport&&ensureTransition().previewHistoryUrl(url,mirrorViewport.width,mirrorViewport.height,expectedEpoch)
    cancelHistory=(expectedEpoch?:number)=>active&&current&&!!transition&&transition.cancelHistoryPreview(expectedEpoch)
    previewHistoryEpoch=()=>active&&current?(transition?.historyEpoch??0):undefined
    const prepareNavigation=(packet:Mirror2Packet)=>{
      if(!active||!current)return
      // A page that gets no copy is known by this packet only: what was typed on the way to it asks whose page it is.
      if(packet.url)notePageSite(packet.document_id,packet.url)
      // Row 1448: behind live video the page is on screen already. A transition here would open a second video of the same
      // Tab and wait for a mirror that is not the shown one yet: ask again for the new document's copy instead.
      if(bgMode){options.onNavigation?.("committed",packet.document_id);advanceProbe?.();stopBgProbe();return}
      endPreviewKeys();pageKeys.leaving()
      const nav=ensureTransition()
      regions?.update([]);mirrorSelection=undefined
      nav.begin(packet);options.onNavigation?.("committed",packet.document_id)
    }
    try {
      diagnostic("mirror_attach","starting",{wire:2})
      const preattachedSubscription = bgMode ? undefined : pendingSubscription
      if (!bgMode) pendingSubscription = undefined
      const attached=await attach({prioritize:()=>options.client.prioritizeInteractiveDisplay?.()??(()=>{}),receiving:()=>options.client.isReceivingKernelResponse?.()===true,protocolVersion:options.client.localDaemonProtocolVersion!,request:(r,write)=>{
        const command=(r as {KernelBrowser?:{command?:{op?:string;after_sequence?:number}}}|null)?.KernelBrowser?.command
        if(command?.op==='mirror_input'&&options.inputAllowed?.()===false)return Promise.resolve({KernelBrowser:{result:{}}})
        const commandIdentity={commandId:crypto.randomUUID()}
        const input=(command as {op?:string;action?:unknown}|undefined)
        const lifecycle=command?.op==="mirror_next"||command?.op==="mirror_close"||command?.op==="display_subscribe"||command?.op==="display_resume"||command?.op==="unsubscribe"
        // Observation credits and initial mirror_subscribe (inline_initial_packet carries the full DOM snapshot + CSS + tiles)
        // allow 19s of queued/busy renderer work under the controller's 20s bound, plus slow/jittery transport time.
        const sendOptions={commandIdentity,timeoutMs:command?.op==='mirror_next'||command?.op==='mirror_subscribe'?30000:8000,retryOnTimeout:false as const,...(lifecycle?{expectedFailure:isRetiredBrowserLifecycleFailure}:{}),...(write?.onWritten?{onWritten:write.onWritten}:{})}
        const send=input?.op==='mirror_input'?typingRequest(options.client,r,sendOptions,(command as {generation?:number}).generation):()=>options.client.send(r,sendOptions)
        return input?.op==='mirror_input'?typing.send(input.action,send,{KernelBrowser:{result:{}}},(command as {document_id?:string}).document_id,own?.renderer.pin?.(input.action as Mirror2Action)):send()
      }},options.container,{...options.binding,...appliedLayout},{
        ...(options.videoFallback !== false ? {preparing:prepareNavigation} : {}),
        prepareReset:(packet:Mirror2Packet)=>{
          if(!active||!current)return false
          // Built out of sight behind the live video, so it is not held: present() takes over as soon as it has painted.
          if(bgMode)return false
          if(heldMirror&&!videoPainted&&!transition?.active)return true
          if(options.videoFallback===false||!videoPainted&&!transition?.active)return false
          prepareNavigation(packet);return true
        },
        beforeApply:(packet:Mirror2Packet)=>transition?.active?transition.quiet(packet.document_id):undefined,
        linkPress:()=>{if(active&&current)options.onNavigation?.("link")},
        ...(regions ? { regions: slots => regions.update(slots), regionInput: (id, action) => options.inputAllowed?.()!==false&&(action.kind === 'click' || action.kind === 'scroll') ? regions.input(id, action) : false } : {}),
        timing:sample=>{if(sample.stage==='mirror_navigation_paint'&&active&&current)heldClicks?.replay(()=>mirror2?.renderer.frame,()=>mirror2?.renderer.acceptsInput!==false);if(active&&current&&['apply_validate','apply_prepare','apply_build','apply_ops','apply_resources','apply_state','apply_scroll','apply_fonts','apply_present','apply_layout','apply_reset','mirror_navigation_paint','handover_wait_content','handover_wait_slices','handover_wait_image','handover_wait_fonts','handover_wait_fonts_unknown','handover_wait_fonts_missing','handover_wait_fonts_loading','handover_wait_css_image','handover_wait_decode','handover_wait_document','handover_ready'].includes(sample.stage)) diagnostic(sample.stage,'timing',{wire:2,duration_ms:sample.duration_ms,ended_ms:sample.ended_ms})},
        diagnostic:(stage,error,sequence)=>{if(stage==='mirror_failing_streak')askedLong=true;if(active&&current){
          // Keep the last frame, but take typing before the renderer's bounded
          // credit retry can retire its input queue or make its iframe inert.
          if(stage==='mirror_credit_retry'&&isTypingLinkFailure(error)&&!first&&mirror2&&!isBrowserUnavailableError(error)){typingPaused=true;handOverTyping(mirror2);captureKeys(mirror2.renderer);if(displayReady?.value!==false){probe.start(true);options.onError("Reconnecting… what you type is kept")}}
          // Row 2963(e): when a navigation has no live preview showing and hits a 15 s browser_cdp_timeout,
          // do not sit behind a half-built incoming copy: keep the last good picture and start the next try.
          if(stage==='mirror_credit_retry'&&isCdpTimeoutError(error)&&!first&&mirror2&&transition?.active&&!transition.showing){
            diagnostic(stage,error,{wire:2,sequence})
            settle(error)
            return
          }
          diagnostic(stage,error,{wire:2,sequence})
        }},
        heldTyping:(action,page,pin,at)=>{if(isHeldAction(action))typing.hold(action,page,pin,at)},
        inputFailure:(error,kind)=>{if(active&&current)inputLost(browserInputRefused(browserFailureReason(error)),kind==='text'||kind==='key',TOLD_WHEN_LOST.has(kind))},
        failure:error=>{if(current)settle(error)},packet:packet=>{
          if(!active||!current)return
          if(!bgMode&&!packet.fallback)epoch=epochOf(packet)
          if(packet.fallback){kernelFallback=true;if(!bgMode)mirrorSelection=undefined;settle(packet.fallback);return}
          if(!bgMode&&typeof packet.media_playing==='boolean')options.onMediaPlaying?.(packet.media_playing)
          present(packet)
        },presented:present},{preserveFrameOnFailure:true,retention,preattachedSubscription,liveCredits:()=>watched.value?Number.POSITIVE_INFINITY:1})
      own=attached
      attached.renderer.seenDocument=()=>seenDocument(attached.renderer)
      attached.renderer.typeAheadGate=()=>!!transition?.holdsClick||!!heldClicks?.pending
      attached.renderer.onContextMenu=request=>{if(active&&current)options.onContextMenu?.(request)}
      if (!active) { await attached.close().catch(() => {}); return {failure:"closed",painted:false,completed:false} }
      if (!bgMode) {
        mirror2=attached
        promotePendingMirror=()=>{
          if(!active||!current||replacementReady||!mirror2?.renderer.handover)return
          replacementReady=true
          mirror2.renderer.handover()
          if(replacementPacket)present(replacementPacket)
        }
        paintedFrame=attached.renderer.frame
        options.onMirror(attached)
      } else if (pendingBgPacket && attached.renderer.painted !== false) {
        present(pendingBgPacket)
      }
      failure=await ended
      if(active&&!bgMode&&kernelFallback&&!first&&(failure==='byte_budget'||failure==='node_budget'))await transition?.revealed()
      if(active)diagnostic("mirror_ended",failure,{wire:2})
    } catch(error) {failure=error;if(active)diagnostic("mirror_attach_error",error,{wire:2})} finally {
      current=false
      clearTimeout(replacementTimer);clearTimeout(warmTimer);warmTimer=undefined;unwatchWarm()
      if (bgMode) {
        stopBgProbe=()=>{}
        const closing=[transition?.close(),regions?.close(false),own?.close()]
        transition=undefined
        await bounded(Promise.allSettled(closing),teardownMs)
      } else {
        restartMirror=undefined;promotePendingMirror=undefined;previewHistory=undefined;cancelHistory=undefined;previewHistoryEpoch=undefined;epoch=undefined
        // Stop local painting in order, then wait once for all remote releases. Serial
        // unsubscribe round trips would leave the last mirror frame frozen throughout.
        if(active&&kernelFallback&&!first&&(failure==='byte_budget'||failure==='node_budget')){
          const parked=transition?.takeParked()
          if(parked){display=parked.display;resumedFrame=parked.frame;resumedNext=parked.next}
        }
        const retiringTransition=transition,retiringRegions=regions,retiringMirror2=mirror2
        const closingRegion=active&&kernelFallback&&!first
        const preserveMirror=active&&Boolean(retiringMirror2)&&!first
        let retiringPrevious:Mirror2|undefined
        transition=undefined;mirrorSelection=undefined
        // an empty retry cannot replace the last painted frame.
        endPreviewKeys()
        if(active&&kernelFallback){
          keepTypeAhead(mirror2)
          // The page that went keeps its focus until the browser draws again. The video takes the keys, not the capture for a copy that returns.
          if(pageKeys.held())mirror2?.renderer.frame?.blur()
        }
        if(preserveMirror&&retiringMirror2){
          handOverTyping(retiringMirror2)
          retiringPrevious=heldMirror
          heldMirror=retiringMirror2
          captureKeys(retiringMirror2.renderer)
        }
        // A concurrent page close must join this bounded teardown through done,
        // not close the same subscription again and wait for its remote reply.
        mirror2=undefined
        const closeRemote=()=>Promise.allSettled([
          retiringRegions?.close(closingRegion),
          retiringPrevious?.close(),
          retiringMirror2?.close(preserveMirror?{preserveFrame:true}:undefined),
        ])
        // The parked Tab already owns its display. Row 1448: closing the mirror also takes its spare and history iframes
        // out of the page (about 10 ms of the task that shows the first video frame), so all of it waits past that paint.
        if(resumedFrame){
          const localClosed=retiringTransition?.close()
          const frameReady=resumedFrame.catch(()=>{})
          let closingMirror:Promise<unknown>|undefined
          const closeMirror=()=>closingMirror??=Promise.resolve(retiringMirror2?.close(preserveMirror?{preserveFrame:true}:undefined))
          closeRetiredMirror=()=>{closeRetiredMirror=undefined;void closeMirror().catch(()=>{})}
          const view=options.canvas.ownerDocument?.defaultView
          const afterReveal=view?.requestAnimationFrame
            ?()=>new Promise<void>(resolve=>{
              let done=false
              const finish=()=>{if(!done){done=true;clearTimeout(timer);if(flushRevealWait===finish)flushRevealWait=undefined;resolve()}}
              flushRevealWait=finish
              const timer=setTimeout(finish,80)
              view.requestAnimationFrame(()=>{setTimeout(finish,40)})
            })
            :()=>Promise.resolve()
          const heavyClose=()=>Promise.allSettled([retiringRegions?.close(closingRegion),retiringPrevious?.close()])
          retiringMirror=bounded(Promise.allSettled([
            localClosed,
            frameReady.then(afterReveal).then(()=>{flushDeferredHeld();return Promise.allSettled([closeMirror(),heavyClose()])}),
          ]),teardownMs)
        }else{
          await bounded(Promise.allSettled([retiringTransition?.close(),closeRemote()]),teardownMs)
        }
      }
    }
    return {failure,painted:!first,completed,kernelFallback,stoodMs:answeredAt-paintedAt,askedLong}
  }
  // (plan 5.1): a fallback is never permanent. Video shows while
  // the mirror is retried after 30 s, doubling to 10 min.
  let mirrorRetryAt=Infinity
  let sizeRecovery:'inactive'|'waiting'|'clicked'='inactive'
  let fallbackRetryMs=30_000
  // MIRROR-ROBUST-BYTES: a size verdict is about the page as it is right now (cnn.com exceeds the byte budget while it hydrates,
  // not once settled), so the mirror is retried within seconds, not after the 30 s a structural fallback (an opaque region) earns.
  const transientFallbackStart=options.transientFallbackRetryMs??4_000
  let transientRetryMs=transientFallbackStart
  let probeFallbackKind:"transient"|"structural"|null=null
  let promotedMirrorRun:Promise<Mirror2Outcome>|undefined
  let prefetched=false
  const run=async()=>{
    if (supportsBrowserMirror2(options.client.localDaemonProtocolVersion)&&adapters.mirror2) {
      // A renderer that did not answer is busy (a page still parsing): every new subscription adds another call to its
      // queue, so the retry waits longer each time instead of the short ladder of an ordinary refusal.
      const busyStart=options.mirrorBusyRetryMs??8000
      let busyWait=busyStart
      let refusals=0
      let cdpTimeoutRetries=0
      for (let backoff=options.mirrorRetryMs??250; active; backoff=Math.min(4000,backoff*2)) {
        if(!promotedMirrorRun){
          if(displayReady&&!displayReady.value){await waitForReadiness(displayReady,retryAbort.signal);if(!active)return;backoff=options.mirrorRetryMs??250}
          if(!watched.value&&!(options.prefetch&&!prefetched))await untilWatched()
          if (!active) return
          if(displayReady&&!displayReady.value){await waitForReadiness(displayReady,retryAbort.signal);if(!active)return;backoff=options.mirrorRetryMs??250}
        }
        prefetched=true
        const pendingRun=promotedMirrorRun
        promotedMirrorRun=undefined
        const ended=pendingRun?await pendingRun:await runMirror2(adapters.mirror2)
        if (!active) return
        // Row 668: when the browser/display is unavailable after a cold kernel restart, wait until it is ready instead
        // of falling back to video or flooding refused mirror_subscribe / display_subscribe retries.
        if((displayReady&&!displayReady.value)||isDisplayUnavailableError(ended.failure)){
          probe.stop()
          await waitUntilDisplayReady({client:options.client,ready:displayReady,signal:retryAbort.signal,active:()=>active,probeDelayMs:options.displayReadyProbeMs})
          if(!active)return
          backoff=options.mirrorRetryMs??250
          continue
        }
        // Row 1905: the kernel gave a hidden page's stream to another Tab: like one it gave back itself, it asks again when it is seen.
        const givenAway=!watched.value&&ended.failure instanceof Error&&/\bmirror_subscription_retired\b/.test(ended.failure.message)
        if(givenAway||ended.failure instanceof Error&&ended.failure.message===UNWATCHED){parked=!!heldMirror;backoff=options.mirrorRetryMs??250;continue}
        if(parked){parked=false;if(typingWaiting)options.onError("Reconnecting… what you typed is kept and goes out when the page is back")}
        // The person's display changed size: the same page is subscribed again at the new layout, never through video.
        if(ended.failure instanceof Error&&ended.failure.message==='layout changed'){backoff=(options.mirrorRetryMs??250)/2;continue}
        if(ended.painted&&(!ended.kernelFallback||ended.completed)){backoff=options.mirrorRetryMs??250;fallbackRetryMs=30_000;transientRetryMs=transientFallbackStart;busyWait=busyStart;cdpTimeoutRetries=0}
        if(isCdpTimeoutError(ended.failure)){backoff=busyWait;busyWait=Math.min(30_000,busyWait*2)}
        // Row 2963(e): after 15 s without an answer from the page (browser_cdp_timeout), keep the
        // last good painted picture visible instead of replacing it with a half-built preview/video,
        // and start the next Mirror2 try automatically. First-load timeouts with no picture yet still
        // fall through to video (row 2018).
        if(!ended.kernelFallback&&heldMirror&&isCdpTimeoutError(ended.failure)){
          cdpTimeoutRetries++
          options.canvas.hidden=true
          if(options.container.style)options.container.style.opacity=""
          diagnostic("mirror_cdp_timeout_retry",ended.failure,{wire:2})
          const waitMs=options.mirrorBusyRetryMs??(cdpTimeoutRetries===1?1500:backoff)
          await visibleAfter(options.canvas.ownerDocument,waitMs,()=>active,retrySignal())
          continue
        }
        // Row 1218: a transient link/timeout failure (even on first load before heldMirror exists) must stay on
        // DOM mirror + region video and retry rather than flipping to whole-page "Video fallback".
        // An explicit kernel fallback still selects video for non-DOM content.
        const linkRecovery=isTypingLinkFailure(ended.failure)||Boolean(heldMirror&&ended.failure instanceof Error&&/^(link resumed|layout changed)$/.test(ended.failure.message))
        // Row 2018: such a refusal says nothing against the page's copy, so it is asked for again before video takes the view: at most
        // twice until a copy has stood for ten seconds. No word is said and the last picture stays. Video takes the view at once when
        // that would last: the subscription asked again for long itself, or a busy renderer makes the next try wait for seconds.
        if(!ended.kernelFallback&&!ended.askedLong&&refusedForNow(ended.failure)&&!/browser_cdp_timeout/.test((ended.failure as Error).message)){
          if((ended.stoodMs??0)>=10_000)refusals=0
          if(++refusals<=2){diagnostic("mirror_refused_retry",ended.failure,{wire:2});await visibleAfter(options.canvas.ownerDocument,backoff,()=>active,retrySignal());continue}
        }
        if (options.videoFallback !== false && (!linkRecovery || ended.kernelFallback)) {
          const overBudget=ended.failure==='byte_budget'||ended.failure==='node_budget'
          const transient=ended.kernelFallback===true&&(overBudget||ended.failure==='observer_unavailable')
          // A kernel run without the DOM mirror refuses every subscription: video is its view. Asking again closed that
          // video for half a second every few seconds (frames and wheel notches lost while it reopened).
          const mirrorDisabled=/\bMP-08: DOM mirroring disabled\b/.test(String((ended.failure as Error|undefined)?.message??ended.failure))
          diagnostic("mirror_video_fallback",ended.failure,{wire:2,detail:ended.kernelFallback?"kernel_fallback":mirrorDisabled?"mirror_disabled":"client_failure"})
          probeFallbackKind=!mirrorDisabled&&ended.kernelFallback?(transient?"transient":"structural"):null
          mirrorRetryAt=mirrorDisabled?Infinity:Date.now()+(transient?transientRetryMs:ended.kernelFallback?fallbackRetryMs:backoff)
          // A click can dismiss the oversized content. Only advance the first retry:
          // a page that still exceeds the budget must keep its backoff during input.
          if(!overBudget||!ended.kernelFallback)sizeRecovery='inactive'
          else if(sizeRecovery==='inactive')sizeRecovery='waiting'
          if(transient)transientRetryMs=Math.min(120_000,transientRetryMs*2)
          else if(ended.kernelFallback)fallbackRetryMs=Math.min(600_000,fallbackRetryMs*2)
          await video()
          probeFallbackKind=null
          if(retiringMirror){await retiringMirror;retiringMirror=undefined}
          mirrorRetryAt=Infinity
          if(videoUnavailable!==undefined&&active){
            options.onMode(heldMirror?"recovering":"unavailable")
            recovering=true
            options.onError(browserViewInterrupted(browserFailureReason(ended.failure), browserFailureReason(videoUnavailable)))
            probe.start();await visibleAfter(options.canvas.ownerDocument,backoff,()=>active,retrySignal());if(!typingWaiting)probe.stop()
          }
        } else {
          // v2 is usable without the optional video lane.
          // A refused mirror must never turn the primary view into PNG polling.
          if(!heldMirror){mirrorViewport=null;mirrorPixels=null}
          options.onMode(heldMirror?"recovering":"unavailable")
          recovering=true
          options.onError(browserViewInterrupted(browserFailureReason(ended.failure)))
          probe.start();await visibleAfter(options.canvas.ownerDocument,backoff,()=>active,retrySignal());if(!typingWaiting)probe.stop()
        }
      }
      return
    }
    await video()
    if(videoUnavailable!==undefined&&active){options.onMode("unavailable");options.onError(browserViewInterrupted(browserFailureReason(videoUnavailable)))}
  }
  // MIRROR-ROBUST-PUMP: a video interruption that recovers within a few seconds (a push pump restarting) shows no notice.
  let interruptionNotice:ReturnType<typeof setTimeout>|undefined
  const clearInterruptionNotice=()=>{clearTimeout(interruptionNotice);interruptionNotice=undefined}
  let shownSize:BrowserViewport|undefined
  const presentedSize=(size:BrowserViewport)=>{
    if(!active||shownSize&&shownSize.width===size.width&&shownSize.height===size.height)return
    shownSize={width:size.width,height:size.height};options.onPresentedSize?.(shownSize)
  }
  const video=async():Promise<boolean>=>{try{return await videoLoop()}finally{videoView=false;clearInterruptionNotice()}}
  const videoLoop=async():Promise<boolean>=>{
    videoUnavailable=undefined
    resizeRetries=0
    let warned=false
    const resume={hint:null}
    // (1.5): a video display error re-subscribes in place with
    // backoff (250 ms -> 8 s) for as long as the page is open; the canvas
    // keeps its last frame. A kernel without the protected video adapter
    // (< 454) or with the display flag off shows the view as unavailable.
    for (let delay=250; active; delay=Math.min(8000,delay*2)) {
      if(displayReady&&!displayReady.value){await waitForReadiness(displayReady,retryAbort.signal);if(!active)return false;delay=250}
      // Kept in the dark (row 1826) the video goes on without a viewer; a suspended page (grace 0) never does.
      if(!watched.value&&(!keptInDark||hideGraceMs()<=0)){await untilWatched();if(!active)return false;delay=250}
      if(displayReady&&!displayReady.value){await waitForReadiness(displayReady,retryAbort.signal);if(!active)return false;delay=250}
      let interrupted=false, bindingRetired=false, reconnect=false, displayUnavailable=false, displayRetired=false, videoUnwatched=false
      let probeLoopActive=true, probePromoted=false, probeRunning=false
      let probeTimer:ReturnType<typeof setTimeout>|undefined
      let probePromise:Promise<Mirror2Outcome>|undefined
      const canBgProbe=()=>probeFallbackKind!==null&&supportsBrowserMirror2(options.client.localDaemonProtocolVersion)&&Boolean(adapters.mirror2)
      let probeAgain=false
      const scheduleBgProbe=()=>{
        clearTimeout(probeTimer);probeTimer=undefined
        if(!active||!probeLoopActive||probePromoted||probeRunning||!canBgProbe()||mirrorRetryAt===Infinity||!watched.value)return
        const waitMs=Math.max(0,mirrorRetryAt-Date.now())
        probeTimer=setTimeout(()=>{
          probeTimer=undefined
          if(!active||!probeLoopActive||probePromoted||probeRunning||!display||!adapters.mirror2)return
          probeRunning=true
          const runPromise=runMirror2(adapters.mirror2,{
            onPromoted:()=>{
              probePromoted=true
              promotedMirrorRun=runPromise
              clearTimeout(probeTimer);probeTimer=undefined
              const oldDisplay=display
              display=undefined
              cadence.wake()
              void oldDisplay?.close({preserveFrame:false}).catch(()=>{})
            },
          })
          probePromise=runPromise
          void runPromise.then(()=>{
            if(probePromoted)return
            probeRunning=false
            probePromise=undefined
            if(!active||!probeLoopActive)return
            if(probeAgain){
              probeAgain=false
              mirrorRetryAt=Date.now()
            }else if(probeFallbackKind==="transient"){
              mirrorRetryAt=Date.now()+transientRetryMs
              transientRetryMs=Math.min(120_000,transientRetryMs*2)
            }else if(probeFallbackKind==="structural"){
              mirrorRetryAt=Date.now()+fallbackRetryMs
              fallbackRetryMs=Math.min(600_000,fallbackRetryMs*2)
            }
            scheduleBgProbe()
          })
        },waitMs)
      }
      // The person clicked on an oversized page: ask for its mirror now. A probe that already ran before the click asks once more.
      advanceProbe=()=>{mirrorRetryAt=Date.now();if(probeRunning)probeAgain=true;else scheduleBgProbe()}
      let framelessReads=0
      let stopVideoWatch: (() => void) | undefined
      try {
        display??=await adapters.display(options.client,options.binding,options.canvas,undefined,{resume,watched,keptInDark:()=>keptInDark,presentedSize})
        if (display.generation!==undefined&&display.generation!==options.binding.generation) options.onGeneration?.(display.generation)
        const releaseVideoNow=()=>{
          if(videoUnwatched)return
          videoUnwatched=true
          clearTimeout(probeTimer);probeTimer=undefined
          cadence.interrupt()
          void display?.close({preserveFrame:true}).catch(()=>{})
        }
        releaseVideoOnHide=releaseVideoNow
        stopVideoWatch=watched.subscribe(value=>{
          if(!value&&hideGraceMs()<=0)releaseVideoNow()
        })
        if(!watched.value&&hideGraceMs()<=0)releaseVideoNow()
        scheduleBgProbe()
        while (active&&!videoUnwatched) {
          const fromResumed=Boolean(resumedFrame)
          const next=resumedFrame??resumedNext??display.next()
          if(resumedFrame)resumedFrame=undefined
          else resumedNext=undefined
          const changed=await next
          if(probePromoted) return true
          if(videoUnwatched) break
          // Row 487: the kernel applied this view's resize; the crop it retired for it is replaced now, not when its pump notices.
          if(resizeApplied){resizeApplied=false;throw RESIZE_APPLIED}
          if(areaRefused)throw AREA_REFUSED
          if (!active) return false
          if(changed!==false && display.viewport!==null) {
            resizeRetries=0
            shownViewport=display.viewport??shownViewport
            const keyboard=!videoPainted&&probeFallbackKind!==null&&copyHasKeyboard() // before the copy turns inert and loses it
            clearInterruptionNotice()
            if(recovering||warned){recovering=false;warned=false;options.onError("")}
            // Expose the painted video canvas before notifying React. The held mirror covers it until it is on the screen.
            videoPainted=true
            const release=()=>releaseHeld(true)
            let after:(()=>void)|undefined
            if(fromResumed&&options.canvas.ownerDocument?.defaultView?.requestAnimationFrame)deferredHeldRelease=release
            else if(options.canvas.hidden&&heldMirror){deferredHeldRelease=release;after=()=>{if(deferredHeldRelease===release){deferredHeldRelease=undefined;release()}}}
            else if(!uncoveringVideo(options.canvas))release()
            uncoverVideo(options.canvas,options.container,after)
            options.onMode("video")
            videoTakesTyping(keyboard)
            if(refusedBy&&refusedBy!==display&&videoShowsDocument())settleRefused(true)
            flushHeldTyping()
            videoTakesKeys()
            restoreChromeFocus()
          }
          delay=125
          if (probeFallbackKind===null && Date.now()>=mirrorRetryAt) return false
          // Before the first video frame has painted, an expired parked read asks again almost at once instead of after the
          // idle cadence (250-500 ms). A display that keeps answering without a frame is still asked less and less often:
          // with no pause at all, one that answers locally would never give the page its turn back.
          if(videoPainted){framelessReads=0;await cadence.pause(changed!==false)}
          else await cadence.pause(changed!==false,framelessReads<6?8*(2**framelessReads++):250)
          if(probePromoted) return true
          if(videoUnwatched) break
          // An idle page waits in the cadence (up to 8 s): the resize wakes it, and the swap happens before another read.
          if(resizeApplied){resizeApplied=false;throw RESIZE_APPLIED}
          if(areaRefused)throw AREA_REFUSED
        }
      } catch (error) {
        if (probePromoted) return true
        if (!active) return false
        if (videoUnwatched) {
          // Row 2253: suspended surface released the video display on purpose while keeping its last frame.
        } else if(error===RESIZE_APPLIED||resizeApplied){resizeApplied=false;reconnect=true;interrupted=true;bindingRetired=true}
        else if(error===AREA_REFUSED||areaRefused){areaRefused=false;reconnect=true}
        else {
        diagnostic("display_error",error)
        if ((options.client.localDaemonProtocolVersion??0)<browserVideoRecoveryMinimumProtocol||/\bdisplay disabled\b/.test(String((error as Error)?.message))) {
          videoUnavailable=error;return false
        }
        warned=interrupted=true
        displayUnavailable=(displayReady!==undefined&&!displayReady.value)||isDisplayUnavailableError(error)
        displayRetired=isRetiredDisplayReference(error)
        // the kernel retired this document-bound crop.
        // Its old page's fallback deadline must not delay observing a new page.
        // Transport/decode failures keep the existing bounded video recovery.
        bindingRetired=!displayUnavailable&&!!display?.region&&(displayRetired
          ||error instanceof Error&&/^MD-DISPLAY: push pump (?:stopped|failed)$/.test(error.message))
        // Row 487: this view's own resize retired the crop (or refused a subscribe while the window re-binds). The same page
        // goes on at the new size: subscribe again at once, keeping the picture, with no mirror retry, backoff or notice.
        reconnect=!displayUnavailable&&performance.now()-resizedAt<RESIZE_RECONNECT_MS&&resizeRetries<RESIZE_RETRIES
        // A retired crop is the normal end of a document-bound lease, not an interruption: the next subscription follows at once.
        // A pump that "failed" (repeated capture failures, refused access) is a real failure, but its warning waits to see whether it lasts.
        if(!reconnect&&!(displayReady&&!displayReady.value)&&(!bindingRetired||(error as Error)?.message==="MD-DISPLAY: push pump failed")){
          const message=browserVideoInterrupted(browserFailureReason(error))
          interruptionNotice??=setTimeout(()=>{if(active)options.onError(message)},options.interruptionNoticeMs??3000)
        }
        }
      } finally {
        releaseVideoOnHide=undefined
        stopVideoWatch?.();stopVideoWatch=undefined
        if(!probePromoted)endedDisplay=display
        probeLoopActive=false;advanceProbe=undefined
        resumedFrame=undefined;resumedNext=undefined
        clearTimeout(probeTimer);probeTimer=undefined
        if(!probePromoted&&probePromise){stopBgProbe();await bounded(probePromise,teardownMs)}
        const skipRemote=displayUnavailable||displayRetired
        await bounded(display?.close({preserveFrame:active,suspend:active&&interrupted&&!skipRemote&&!videoUnwatched,...(skipRemote?{skipRemote:true}:{})}),teardownMs);display=undefined
      }
      if(videoUnwatched){delay=250;continue}
      if(displayUnavailable){
        probe.stop()
        await waitUntilDisplayReady({client:options.client,ready:displayReady,signal:retryAbort.signal,active:()=>active,probeDelayMs:options.displayReadyProbeMs})
        if(!active)return false
        delay=250
        if(Date.now()>=mirrorRetryAt)return false
        continue
      }
      if(reconnect){await visibleAfter(options.canvas.ownerDocument,resizeRetries++===0?0:RESIZE_RETRY_MS,()=>active,retrySignal());delay=125;continue}
      if(bindingRetired&&supportsBrowserMirror2(options.client.localDaemonProtocolVersion)&&adapters.mirror2){
        await visibleAfter(options.canvas.ownerDocument,options.mirrorRetryMs??250,()=>active,retrySignal())
        return false
      }
      if (Date.now()>=mirrorRetryAt) return false
      await visibleAfter(options.canvas.ownerDocument,delay,()=>active,retrySignal())
    }
    return false
  }
  // A display that reports documents is ready once it names one; one that does not report any always is.
  const videoDocument=():string|undefined=>transition?.showing?transition.shownDocument:display?.documentId
  const videoReportsDocuments=()=>Boolean(transition?.showing||display&&"documentId" in display)
  // A video that ended takes nothing more, also while it is still being closed: what is typed then waits for the next one.
  const videoTakesInput=()=>Boolean(transition?.showing||display&&display!==endedDisplay)
  const videoShowsDocument=()=>videoTakesInput()&&(!videoReportsDocuments()||Boolean(videoDocument()))
  const sendDisplayInput=(value:KernelBrowserInput,again=false)=>{
    if(!active||options.inputAllowed?.()===false)return
    const area=transition?.showing?undefined:display,page=videoDocument()
    const target=transition?.showing?transition:display!
    const pending=target.input(value)
    displayInputs.add(pending)
    void pending.then(()=>{
      if(active&&sizeRecovery==='waiting'&&target===display&&value.kind==='click'){
        sizeRecovery='clicked'
        advanceProbe?.()
      }
      cadence.wake()
    }).catch(error=>{
      if(!active||options.inputAllowed?.()===false)return
      if(!again&&area&&isRetiredDisplayReference(error)){keepRefused(area,{value,page,spot:spotOf(value,area.viewport)});return}
      if(!again&&value.kind==="scroll"&&!area&&(isRetiredDisplayReference(error)||/Browser navigation display unavailable/.test(String((error as Error|undefined)?.message??error)))){
        const spot=spotOf(value,videoViewport()??mirrorViewport)
        if(mirror2&&!transition?.active&&options.canvas.hidden){
          if(scrollStaysOnSite(page,mirror2.renderer.documentId)){
            const view=mirrorViewport
            const rx=spot&&view&&view.width>0?Math.min(view.width-1,Math.max(0,Math.floor(spot.x*view.width))):value.x
            const ry=spot&&view&&view.height>0?Math.min(view.height-1,Math.max(0,Math.floor(spot.y*view.height))):value.y
            mirror2.renderer.replayHeldWheel?.(value.delta_x,value.delta_y,rx,ry)
          }
          return
        }
        if(scrollStaysOnSite(page,videoDocument()??shownPage.document_id)){
          holdForVideo({value,page,spot})
          return
        }
      }
      inputLost(browserInputRefused(browserFailureReason(error)),typedInput(value),value.kind!=="scroll")
    }).finally(()=>displayInputs.delete(pending))
  }
  // The kernel no longer takes input on this video; it says so before the input has any effect. A picture of the next page
  // may be on its way, and then the refusal is right. A video that still shows the page the person pressed on a moment
  // later is replaced at once and its inputs go out once more, in order: such a video refused every later press.
  const refusedInputs:HeldInput[]=[]
  let refusedBy:typeof display, renewedAt=-Infinity
  const mergeScrollEntry=(list:HeldInput[],entry:HeldInput):boolean=>{
    if(entry.value.kind!=="scroll"||!list.length)return false
    const prev=list[list.length-1]!
    if(prev.value.kind!=="scroll"||!scrollStaysOnSite(prev.page,entry.page))return false
    prev.value={
      kind:"scroll",
      x:entry.value.x,
      y:entry.value.y,
      delta_x:clampWheelDelta(prev.value.delta_x+entry.value.delta_x),
      delta_y:clampWheelDelta(prev.value.delta_y+entry.value.delta_y),
    }
    if(entry.page)prev.page=entry.page
    if(entry.spot)prev.spot=entry.spot
    return true
  }
  const settleRefused=(send:boolean)=>{
    const inputs=refusedInputs.splice(0);refusedBy=undefined
    let lost=0,pressed=false
    const seen=videoDocument()
    for(const entry of inputs){
      if(entry.value.kind==="scroll"){
        // Row 2963(c): merge any immediately following held scrolls on the same site into one bounded turn.
        while(heldTyping.length&&heldTyping[0]!.value.kind==="scroll"&&scrollStaysOnSite(entry.page,heldTyping[0]!.page)){
          mergeScrollEntry([entry],heldTyping.shift()!)
        }
        if(!heldTyping.length){clearTimeout(heldTimer);heldTimer=undefined}
        const value=send&&active&&scrollStaysOnSite(entry.page,seen)?inputForView(entry):undefined
        if(value&&value.kind==="scroll"&&(value.delta_x||value.delta_y))sendDisplayInput(value,true)
        continue
      }
      const value=send&&active&&seen===entry.page?inputForView(entry):undefined
      if(value)sendDisplayInput(value,true);else {lost++;pressed=true;if(entry.value.kind==="click")clickLost=true}
    }
    if(lost&&active&&options.inputAllowed?.()!==false)inputLost(browserInputRefused("user_domain_stale_reference"),inputs.some(({value})=>typedInput(value)),pressed)
    flushHeldTyping()
  }
  const keepRefused=(area:NonNullable<typeof display>,input:(typeof refusedInputs)[number])=>{
    const hadEntries=refusedInputs.length>0
    if(!mergeScrollEntry(refusedInputs,input))refusedInputs.push(input)
    if(hadEntries)return
    refusedBy=area
    const running=()=>display===area&&area!==endedDisplay
    setTimeout(()=>{
      if(!active||refusedBy!==area)return
      const renew=running()
      if(renew){
        const seen=videoDocument()
        const scrollFollows=refusedInputs.some(e=>e.value.kind==="scroll"&&scrollStaysOnSite(e.page,seen))
        if(seen!==input.page){
          if(scrollFollows&&videoShowsDocument()){settleRefused(true);return}
          settleRefused(false);return
        }
        if(performance.now()-renewedAt<AREA_RENEW_MS){settleRefused(false);return}
        renewedAt=performance.now();areaRefused=true;void area.close({preserveFrame:true}).catch(()=>{});cadence.wake()
      }
      // The next video can take a while to open and to name its page: these wait for it as long as what was typed after them.
      const from=performance.now(),next=()=>{
        if(!active||refusedBy!==area)return
        if(display!==area&&videoShowsDocument()){settleRefused(true);return}
        const left=HELD_TYPING_MS-(performance.now()-from)
        if(!running()&&left>0)setTimeout(next,Math.min(left,AREA_RENEW_MS));else settleRefused(false)
      }
      if(renew)setTimeout(next,AREA_RENEW_MS);else next()
    },AREA_SETTLE_MS)
  }
  /** A click's place as shares of the page, so that it can be made on a view of another size or kind. */
  let videoPress:{page:string|undefined;view:BrowserViewport|null|undefined}|undefined
  const notePress=()=>{videoPress=options.canvas.hidden?undefined:{page:shownPage.document_id,view:videoViewport()}}
  options.canvas.addEventListener?.("pointerdown",notePress,true)
  // Row 2963(c): hold wheel turns landing on the inert container during navigation or recovery so
  // the first turn is never thrown away before video or the next mirror copy takes over.
  const inertWheelAcc=new WheelScrollAccumulator()
  const inertWheelTarget=options.displayRoot??options.container.parentElement??options.container
  const onInertContainerWheel=(event:Event)=>{
    const wheel=event as WheelEvent
    if(!active||options.inputAllowed?.()===false||!wheel.isTrusted||wheel.ctrlKey||!options.canvas.hidden)return
    const inertNow=Boolean(options.container.inert||(transition?.active&&!transition.showing)||(heldMirror&&(!mirror2||mirror2.renderer.painted===false))||mirror2?.renderer.frame?.inert)
    if(!inertNow)return
    const bounds=options.container.getBoundingClientRect?.()
    if(!bounds||bounds.width<=0||bounds.height<=0)return
    if(wheel.clientX<bounds.left||wheel.clientX>bounds.right||wheel.clientY<bounds.top||wheel.clientY>bounds.bottom)return
    const page=mirrorViewport??{width:Math.round(bounds.width),height:Math.round(bounds.height)}
    const point=browserInputPoint(bounds,wheel.clientX,wheel.clientY,page)
    if(!point)return
    wheel.preventDefault()
    const shiftHorizontal=wheel.shiftKey&&!wheel.deltaX
    const delta=inertWheelAcc.take(shiftHorizontal?wheel.deltaY:wheel.deltaX,shiftHorizontal?0:wheel.deltaY,wheel.deltaMode,page)
    if(!delta)return
    const value:KernelBrowserInput={kind:"scroll",...point,...delta}
    holdForVideo({value,page:shownPage.document_id,spot:spotOf(value,page)})
  }
  inertWheelTarget.addEventListener?.("wheel",onInertContainerWheel,{capture:true,passive:false})
  const spotOf=(value:KernelBrowserInput,view:BrowserViewport|null|undefined):PagePoint|undefined=>
    ((value.kind==="click"&&!value.button)||value.kind==="scroll")&&view&&view.width>0&&view.height>0?{x:(value.x+0.5)/view.width,y:(value.y+0.5)/view.height}:undefined
  const videoViewport=()=>(transition?.showing?transition.viewport:display?.viewport)??(videoView?shownViewport:null)
  /** What a waiting input is on the view shown now. A resize lays the page out anew and does not scale it, so a click made on a
   *  video keeps its pixels; one that would fall outside the view is not made. */
  const inputForView=({value,spot,placed}:HeldInput):KernelBrowserInput|undefined=>{
    if(value.kind==="scroll"){
      const view=videoViewport()
      if(!view||view.width<=0||view.height<=0)return value
      const x=spot?Math.min(view.width-1,Math.max(0,Math.floor(spot.x*view.width))):Math.min(view.width-1,Math.max(0,Math.round(value.x)))
      const y=spot?Math.min(view.height-1,Math.max(0,Math.floor(spot.y*view.height))):Math.min(view.height-1,Math.max(0,Math.round(value.y)))
      return {kind:"scroll",x,y,delta_x:value.delta_x,delta_y:value.delta_y}
    }
    if(value.kind!=="click")return value
    const view=videoViewport()
    if(placed!==false)return view&&(value.x>=view.width||value.y>=view.height)?undefined:value
    return spot&&view?{kind:"click",x:Math.min(view.width-1,Math.floor(spot.x*view.width)),y:Math.min(view.height-1,Math.floor(spot.y*view.height))}:undefined
  }
  const holdForVideo=(entry:HeldInput)=>{
    if(mergeScrollEntry(heldTyping,entry)){flushHeldTyping();return}
    if(heldTyping.length>=HELD_TYPING_LIMIT){const typed=typedInput(entry.value);if(entry.value.kind!=="scroll")inputLost(typed?"Too much typing is waiting for the video, so the newest keys were dropped. Type them again.":"Too much is waiting for the video, so your click was dropped. Try again.",typed);return}
    heldTyping.push(entry)
    heldTimer??=setTimeout(()=>{const typed=heldTyping.some(({value})=>typedInput(value));const onlyScroll=heldTyping.every(({value})=>value.kind==="scroll");dropHeldTyping();if(active&&!onlyScroll)inputLost(typed?"The video did not reconnect, so your typing was dropped. Type it again.":"The video did not reconnect, so your click was dropped. Try again.",typed)},HELD_TYPING_MS)
    flushHeldTyping()
  }
  // Input caught for the next copy. The copy names an editing chord in the key; the video takes it as modifier bits.
  const typeToVideo=(action:VideoAction,page:string|undefined)=>{
    if(action.kind==="click"){holdForVideo({value:{kind:"click",x:0,y:0},page,spot:{x:action.x,y:action.y},placed:false});return}
    let value:KernelBrowserInput=action
    if(action.kind==="key"){
      let key=action.key,modifiers=action.modifiers??0
      for(const [name,bit] of [["Ctrl+",2],["Shift+",8]] as const)if(key.length>name.length&&key.startsWith(name)){key=key.slice(name.length);modifiers|=bit}
      if(modifiers&2&&/^[A-Z]$/.test(key)&&!(modifiers&8))key=key.toLowerCase()
      value=modifiers?{kind:"key",key,modifiers}:browserLetterKey(key)??{kind:"key",key}
    }
    holdForVideo({value,page})
  }
  // Sent without waiting for replies, like live typing: the kernel takes display input in arrival order.
  const flushHeldTyping=()=>{
    let lost=false,typed=false
    while(active&&heldTyping.length&&!refusedInputs.length&&videoShowsDocument()){
      const entry=heldTyping.shift()!,{value,page}=entry,seen=videoDocument(),known=!!page&&videoReportsDocuments()
      if(value.kind==="text"||value.kind==="key"){
        if(!clickLost&&(!known||staysOnSite(page,seen)))sendDisplayInput(value);else lost=typed=true
        continue
      }
      if(value.kind==="scroll"){
        if(!known||staysOnSite(page,seen)){
          const scrollInput=inputForView(entry)
          if(scrollInput&&scrollInput.kind==="scroll"&&(scrollInput.delta_x||scrollInput.delta_y))sendDisplayInput(scrollInput)
        }
        continue
      }
      // A click is made on the page it was meant for, or not at all: then the keys typed for its target go nowhere either.
      const press=inputForView(entry)
      clickLost=!press||known&&page!==seen
      if(clickLost)lost=true;else sendDisplayInput(press!)
    }
    if(lost)inputLost(typed?OTHER_PAGE:"Another page opened, so your click was dropped.",typed)
    nowShown(videoDocument()??shownPage.document_id)
    if(!heldTyping.length){clearTimeout(heldTimer);heldTimer=undefined}
  }
  // The copy is the view again before the video took what waited for it (or after it refused it): it goes to the copy, once
  // and in its order. The kernel refused a refused input before it had any effect.
  const heldGoesToCopy=(copy:string)=>{
    const rest=[...refusedInputs.splice(0),...heldTyping];refusedBy=undefined
    let orphaned=clickLost,lost=false,typed=false
    let heldScroll:{dx:number;dy:number;x:number;y:number;spot?:PagePoint}|undefined
    dropHeldTyping()
    for(const {value,page,spot} of rest){
      if(value.kind==="click"){
        orphaned=!spot||!!page&&page!==copy
        if(orphaned)lost=true;else typing.hold({kind:"click",node_id:"",x:0,y:0},page??copy,pinPagePoint(spot!),spot)
      } else if(value.kind==="scroll"){
        // Row 2963(c): merge held wheel turns for the same site and replay once into the painted copy;
        // drop only when the person navigated to a different site.
        if(scrollStaysOnSite(page,copy)){
          heldScroll=heldScroll
            ?{dx:clampWheelDelta(heldScroll.dx+value.delta_x),dy:clampWheelDelta(heldScroll.dy+value.delta_y),x:value.x,y:value.y,spot:spot??heldScroll.spot}
            :{dx:clampWheelDelta(value.delta_x),dy:clampWheelDelta(value.delta_y),x:value.x,y:value.y,spot}
        }
      } else {
        const action=orphaned?null:copyTyping(value)
        if(action)typing.hold(action,page??copy);else lost=typed=true
      }
    }
    if(heldScroll&&(heldScroll.dx||heldScroll.dy)){
      const view=mirrorViewport
      const rx=heldScroll.spot&&view&&view.width>0?Math.min(view.width-1,Math.max(0,Math.floor(heldScroll.spot.x*view.width))):heldScroll.x
      const ry=heldScroll.spot&&view&&view.height>0?Math.min(view.height-1,Math.max(0,Math.floor(heldScroll.spot.y*view.height))):heldScroll.y
      mirror2?.renderer.replayHeldWheel?.(heldScroll.dx,heldScroll.dy,rx,ry)
    }
    // Holding starts the link's check anew; the packet that brought this copy has answered it already.
    if(rest.length)probe.noteAnswer()
    if(lost&&active&&options.inputAllowed?.()!==false){const notice=browserInputRefused("user_domain_stale_reference");if(typing.waiting)lostNotice=notice;inputLost(notice,typed)}
  }
  // The view this one replaces ends after this one started, so what waits there can also come later.
  const adoptWaiting=()=>{const waiting=shownPage.waiting;shownPage.waiting=undefined;if(waiting)typing.adopt(waiting)}
  shownPage.adopting=adoptWaiting
  adoptWaiting()
  const done=run().finally(async()=>{releaseHeld();await retiringMirror;await mirror2?.close().catch(()=>{});await display?.close().catch(()=>{})})
  return {
    /** Snapshot the current navigation commit epoch so stale history replies cannot overwrite newer commits. */
    historyEpoch(): number | undefined { return active ? previewHistoryEpoch?.() : undefined },
    /** Show a warm BFCache iframe immediately once the kernel confirms a history navigation URL. */
    previewHistoryUrl(url: string, expectedEpoch?: number): boolean { return Boolean(active && previewHistory?.(url, expectedEpoch)) },
    /** Cancel a pending BFCache history preview if the kernel rejects or redirects the history request. */
    cancelHistoryPreview(expectedEpoch?: number): boolean { return Boolean(active && cancelHistory?.(expectedEpoch)) },
    /** The incoming page can paint while inert; becoming current need not change its visibility watch. */
    restoreFocus:restoreChromeFocus,
    /** Row 662: return focus to the mirrored page (or canvas) when an overlay menu over the page closes. */
    focusPage() {
      if (!active || !watched.value || options.inputAllowed?.() === false) return
      const renderer = mirror2?.renderer
      if (renderer?.acceptsInput === true && !typingPaused && epoch && !renderer.frame.inert) {
        renderer.frame.focus({ preventScroll: true })
        renderer.setInteractive?.(true, true)
      } else if (heldMirror && captureOff) {
        captureOff.focus()
      } else if (!options.canvas.hidden) {
        options.canvas.focus({ preventScroll: true })
      }
    },
    /** Row 1448: a press or key in the page copy may turn this page into one that needs video: let the first picture through at once. */
    pressed() {if(active)transition?.arm()},
    /** Row 487: the surface asked for another page size; a crop the kernel retires for it reconnects at once. */
    resized() {resizedAt=performance.now();resizeRetries=0},
    /** Row 487: the kernel answered this view's resize (the page and its window are at the new size): a video view replaces
     *  its retired crop at once instead of waiting for its pump to notice. */
    // Row 487: a subscription the kernel keeps across the resize (resize_rebind) needs no swap: its next
    // frame is at the new size and names the new window epoch.
    resizeApplied() {if(!display||(display.region as {resize_rebind?:unknown}|undefined)?.resize_rebind===true)return;resizedAt=performance.now();resizeRetries=0;resizeApplied=true;endedDisplay=display;void display.close({preserveFrame:true}).catch(()=>{});cadence.wake()},
    /** Row 2253: re-evaluate hideGraceMs() when suspended flips true after visibilitychange already marked watched=false. */
    syncHideGrace() {
      if (!active || watched.value || keptInDark) return
      if (hideGraceMs() <= 0) {
        clearTimeout(hideTimer); hideTimer = undefined
        restartMirror?.(UNWATCHED)
        releaseVideoOnHide?.()
      }
    },
    /** Row 2253: drop a parked held frame (mirror or preserved video canvas) if the tab navigated while suspended. */
    discardHeld(): boolean {
      let discarded = false
      if (heldMirror) {
        releaseHeld()
        mirrorViewport = null
        mirrorPixels = null
        parked = false
        promotePendingMirror?.()
        discarded = true
      }
      if (!display && (videoPainted || !options.canvas.hidden)) {
        videoPainted = false
        options.canvas.hidden = true
        options.canvas.width = 1
        options.canvas.height = 1
        discarded = true
      }
      return discarded
    },
    get isParked(): boolean { return parked || Boolean(heldMirror) },
    /** The native document this view shows right now, when it shows one. */
    get documentId():string|undefined {return transition?.showing?transition.shownDocument:mirror2?.renderer.documentId||display?.documentId},
    get hasSelection():boolean|undefined {return mirrorSelection},
    get pixelSize(): {width:number;height:number}|null {if(transition?.showing)return {width:options.canvas.width,height:options.canvas.height};if(mirror2?.renderer.painted===false)return null;return mirror2||heldMirror ? mirrorPixels : display&&options.canvas.width>1 ? {width:options.canvas.width,height:options.canvas.height} : null},
    get viewport(): BrowserViewport | null {if(transition?.showing)return transition.viewport;if(mirror2?.renderer.painted===false)return null;return mirror2||heldMirror ? mirrorViewport : display?.viewport ?? (videoView?shownViewport:null)},
    async settleSelection() {
      if(transition?.showing)await Promise.all([...displayInputs])
      else if(mirror2){await mirror2.settleInput();await typing.drained(SELECTION_DRAIN_MS)}
      else if(display)await Promise.all([...displayInputs])
      else throw Error("Browser selection unavailable while reconnecting")
    },
    pasteText(text: string, targetNodeId?: string) {
      if (!active || !text || options.inputAllowed?.() === false) return
      if (mirror2 && !transition?.showing && mirror2.renderer.pasteText) { mirror2.renderer.pasteText(text, targetNodeId); return }
      this.input({ kind: "text", text })
    },
    deleteSelection() {
      if (!active || options.inputAllowed?.() === false) return
      if (mirror2 && !transition?.showing && mirror2.renderer.deleteSelection) { mirror2.renderer.deleteSelection(); return }
      this.input({ kind: "key", key: "Delete" })
    },
    selectAll(targetNodeId?: string) {
      if (!active || options.inputAllowed?.() === false) return
      if (mirror2 && !transition?.showing && mirror2.renderer.selectAll) { mirror2.renderer.selectAll(targetNodeId); return }
      this.input({ kind: "key", key: "a", modifiers: 2 })
    },
    input(value: KernelBrowserInput) {
      if(!active||options.inputAllowed?.()===false)return
      const typed=value.kind==="text"||value.kind==="key"
      // The button came down on the video and up when the copy was the view again: a click on the page the video showed.
      const pressed=videoPress
      if(value.kind==="click"&&pressed&&options.canvas.hidden){
        const spot=spotOf(value,pressed.view)
        videoPress=undefined
        if(spot){pressEnded({kind:"click",node_id:"",x:0,y:0},pressed.page,pinPagePoint(spot),spot);return}
      }
      if(value.kind==="scroll"){
        const page=shownPage.document_id,spot=spotOf(value,videoViewport())
        if(heldTyping.length||refusedInputs.length||!videoTakesInput()){holdForVideo({value,page,spot});return}
        sendDisplayInput(value)
        return
      }
      {
        const page=shownPage.document_id,spot=spotOf(value,videoViewport())
        // What was typed before the video took over and still waits for its answer goes first.
        if(videoView&&typing.waiting&&(typed||spot)){
          if(value.kind==="text"||value.kind==="key")typing.hold(value,page)
          else typing.hold({kind:"click",node_id:"",x:0,y:0},page,pinPagePoint(spot!),spot)
          return
        }
        if(!heldTyping.length&&!refusedInputs.length)clickLost=false
        if(heldTyping.length||refusedInputs.length||(typed?!videoShowsDocument():!videoTakesInput())){holdForVideo({value,page,spot});return}
      }
      if(!videoTakesInput()){options.onError("Your input was not delivered because the video is reconnecting. Try again.");return}
      sendDisplayInput(value)
    },
    async close() {active=false;stopBlanked();stopCovered();options.canvas.removeEventListener?.("pointerdown",notePress,true);inertWheelTarget.removeEventListener?.("wheel",onInertContainerWheel,true);clearTimeout(previewTimer);endPreviewKeys();pageKeys.close();flushDeferredHeld();browserWindow?.removeEventListener(addressTypingEnded,addressEnded);closePendingSubscription();if(ownsRetention)retention.clear();clearTimeout(hideTimer);dropHeldTyping();clearTimeout(layoutTimer);resizeObserver?.disconnect();clearInterruptionNotice();heldClicks?.close();if(shownPage.adopting===adoptWaiting)shownPage.adopting=undefined;handOverWaiting(shownPage,typing.release());typing.close();probe.stop();options.canvas.ownerDocument?.defaultView?.removeEventListener("online",online);retryAbort.abort();unwatchDisplayReady?.();unwatch();ownWatch?.close();await transition?.close();releaseHeld();stopBgProbe();stopMirror2();cadence.close();await mirror2?.close().catch(()=>{});await display?.close().catch(()=>{});await done;if(options.container.style)options.container.style.opacity="";options.container.inert=false;options.canvas.width=1;options.canvas.height=1},
  }
}
