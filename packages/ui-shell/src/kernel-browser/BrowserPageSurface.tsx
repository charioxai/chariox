// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { memo, useCallback, useEffect, useLayoutEffect, useRef, useState, type ReactNode } from "react"
import type { BrowserView } from "./controller.js"
import { startBrowserPage, type BrowserPaintMode } from "./page-runtime.js"
import { FOLLOW_GRACE_MS, pageFollowWatchdog } from "./page-follow.js"
import { browserMirrorViewport } from "./input.js"
import { registerScreenshotSurface } from "../screenshot/registry.js"
import { notifyNoteSelectionChanged, registerNoteSurface } from "../notes/registry.js"
import { watchMirrorActivity } from "./mirror-activity.js"
import { notifyEmbeddedUserActivity } from "../embedded-user-activity.js"
import { unlockRemoteBrowserAudio } from "./remote-browser-audio.js"
import { bindBrowserCanvasInput } from "./canvas-text-input.js"
import { bindBrowserCanvasWheel } from "./canvas-wheel-input.js"
import { bindPageGestures } from "./page-gestures.js"
import { bindPageCursor } from "./page-cursor.js"
import { bindPageZoom } from "./page-zoom.js"
import { supportsBrowserChromePopups, supportsBrowserLiveResize, supportsPointerCursor } from "./mirror-policy.js"
import { BrowserResize, type BrowserResizeCache } from "./browser-resize.js"
import type { Mirror2Retention } from "../kernel/browser-mirror2-retention.js"
import { browserFailureDetail, browserFailureReason, emitBrowserDiagnostic } from "./diagnostics.js"
import { browserResizeFailure } from "./failure-wording.js"
import type { DisplayReadiness } from "./display-readiness.js"
import { browserPageGeometry, browserMirrorProjection } from "./browser-page-geometry.js"
import { AgentPointer, type AgentPointerShown } from "./AgentPointer.js"
import { pageHoldsScreen, useScreenWake } from "./screen-wake.js"
import { watchElement } from "./watched.js"
import { createMirrorScrollThumbs } from "./mirror-scroll-thumbs.js"
import { areBrowserPicturesSuspended, bestBrowserPicture, rememberBrowserPicture, type PictureSize } from "./last-picture.js"
import { useScreenLocked } from "../terminal-os/screen-lock-context.js"
import { shownPageOfTab } from "../kernel/mirror-input-page.js"
import { excludeCaptureNode } from "../screenshot/capture-exclusions.js"
import "./browser-styles.js"
import { BrowserContextMenu, type BrowserContextMenuActions, type BrowserContextMenuRequest } from "./BrowserContextMenu.js"

const placeholderCounts = new WeakMap<HTMLElement, number>()

/** Renders a `.kernel-browser-page-placeholder` and toggles `data-has-placeholder` on its enclosing `.kernel-browser-page` so styles avoid `:has()`. */
export const BrowserPagePlaceholder = memo(function BrowserPagePlaceholder({ className, role, children }: { readonly className?: string; readonly role?: string; readonly children?: ReactNode }) {
  const ref = useRef<HTMLDivElement>(null)
  useLayoutEffect(() => {
    const page = ref.current?.closest<HTMLElement>(".kernel-browser-page")
    if (!page) return
    const next = (placeholderCounts.get(page) ?? 0) + 1
    placeholderCounts.set(page, next)
    page.dataset.hasPlaceholder = "true"
    return () => {
      const remaining = (placeholderCounts.get(page) ?? 1) - 1
      if (remaining <= 0) {
        placeholderCounts.delete(page)
        delete page.dataset.hasPlaceholder
      } else {
        placeholderCounts.set(page, remaining)
      }
    }
  }, [])
  return <div ref={ref} className={className ? `kernel-browser-page-placeholder ${className}` : "kernel-browser-page-placeholder"} role={role}>{children}</div>
})

// The native window takes even sizes (video needs them), so the mirror is laid out at that same even size.
// Row 2778: round up to the next even CSS pixel inside the kernel bound so an odd-sized pane (e.g. 1306x635 or
// 391x715) stays completely covered inside overflow:hidden instead of exposing a 1 px --paper strip at the edge.
const evenFloor=(value:number,min:number,max:number)=>Math.floor(Math.min(max,Math.max(min,Math.round(value)))/2)*2
const evenCeil=(value:number,min:number,max:number)=>Math.min(max,Math.ceil(Math.max(min,Math.round(value))/2)*2)
// BH: the page fills the pane. The largest page a kernel lays out is 3840 per side and 3840x2400 in area (a headless browser;
// a headed Linux one stops at 2560 per side and 2560x1600). A larger pane asks for a page of its shape inside that bound,
// and the kernel answers the size it applied (of the same shape, smaller when its own bound is smaller): the frame is
// scaled up to the pane, never a band and never a different layout width.
const PAGE_SIDE=3840,PAGE_AREA=3840*2400
export const browserPageWantedSize=(b:{width:number;height:number})=>{
  const k=Math.min(1,PAGE_SIDE/b.width,PAGE_SIDE/b.height,Math.sqrt(PAGE_AREA/(b.width*b.height)))
  if(k<1)return {width:evenFloor(b.width*k,320,PAGE_SIDE),height:evenFloor(b.height*k,200,PAGE_SIDE)}
  const width=evenCeil(b.width,320,PAGE_SIDE),height=evenCeil(b.height,200,PAGE_SIDE)
  return width*height<=PAGE_AREA?{width,height}:{width:evenFloor(b.width,320,PAGE_SIDE),height:evenFloor(b.height,200,PAGE_SIDE)}
}
/** How much a page laid out at `page` is scaled to fit `panel`: 1 unless it exceeds `panel` on either side (narrow/short pane or refused shrink) or is smaller on both sides (bounded large pane). */
export const browserPageFill=(panel:{width:number;height:number},page:{width:number;height:number})=>panel.width>0&&panel.height>0&&page.width>0&&page.height>0&&(page.width>panel.width+2||page.height>panel.height+2||page.width<panel.width-2&&page.height<panel.height-2)?Math.min(panel.width/page.width,panel.height/page.height):1
/** Row 487: video at a size other than the one the pane asked for (its frame at the new size has not arrived yet) is scaled into
 * the pane keeping its shape, down as well as up; at the asked size it is placed as `browserPageFill` says. */
export const browserVideoFill=(panel:{width:number;height:number},page:{width:number;height:number},wanted:{width:number;height:number})=>
  Math.abs(page.width-wanted.width)<=2&&Math.abs(page.height-wanted.height)<=2?browserPageFill(panel,page):Math.min(panel.width/page.width,panel.height/page.height)

/** Row 486: the playback the kernel last reported for one attachment of a surface (mirror header `media_playing`). */
export class SurfacePlayback {
  private last=false
  constructor(private view:BrowserView,private onPlaying?:(view:BrowserView,playing:boolean)=>void){}
  /** A rerender: the same attachment under a new view object keeps what it reported. */
  rebind(view:BrowserView,onPlaying?:(view:BrowserView,playing:boolean)=>void):void{this.view=view;this.onPlaying=onPlaying}
  note(playing:boolean):void{if(playing===this.last)return;this.last=playing;this.onPlaying?.(this.view,playing)}
  /** The attachment went away (another one, or the surface unmounted): it plays nothing any more. */
  end():void{if(!this.last)return;this.last=false;this.onPlaying?.(this.view,false)}
}

const LOST_TYPING_NOTICE_MS=12_000
export const BrowserPageSurface = memo(function BrowserPageSurface({view,kernelId,roomId=null,paneSize=null,anchor="center",current=true,covered=false,suspended=false,layoutSettled=true,pointer=null,quiet=false,fixedViewport,displayReady,retention,resizeCache,track,registerHistoryPreview,contextMenuActions,onMode,onError,onInputLost,onGeneration,onPainted,onViewport,onNavigation,onPlaying,onActivity}: {
  /** "top": the page hangs from the Chrome band above it instead of floating centred in a taller panel. */
  view: BrowserView; kernelId?: string; roomId?: string | null; paneSize?: PictureSize | null; anchor?: "center"|"top"
  /** The shown, interactive Tab: it takes the person's input and sizes the shared browser window; a retained Tab follows when it becomes current. */
  current?: boolean
  /** True while Chrome's native window layer temporarily covers this Tab layer with `inert`. */
  covered?: boolean
  /** Row 2253: phone off-screen/locked/blanked suspension: release streams immediately while keeping the painted frame hidden for instant return. */
  suspended?: boolean
  /** The layout around the page settled (Chrome's band painted or gave up). Sizing waits for it, the person's input does not:
   *  keys typed on the painted page while the band is still coming must reach the page (VF-R11). */
  layoutSettled?: boolean
  /** The agent working in this Tab, drawn over the page where its pointer is. */
  pointer?: AgentPointerShown | null
  /** The Room's Browser view draws no failure sentence: an interruption reaches onError (the host logs it) and the paint mode only. A lost press or choice reaches onInputLost too; lost typing is drawn here. */
  quiet?: boolean
  /** A popup crops this shared viewport without resizing the source Tab. Input still uses full-page CSS coordinates.
   *  The crop is the shown, interactive surface of its popup, so it takes input although it is not the current Tab. */
  fixedViewport?: { width: number; height: number }
  /** Row 668: false while the browser display is restarting/recovering; viewers wait until true before re-subscribing. */
  displayReady?: DisplayReadiness
  retention?: Mirror2Retention
  resizeCache?: BrowserResizeCache
  /** Registers the running page with the view that owns the kernel link, so the link outlives the page's last request. */
  track?(page:{close():Promise<void>}):()=>Promise<void>
  /** Registers an early BFCache history preview handler for kernel-confirmed Back/Forward URLs. */
  registerHistoryPreview?(tabId:string,preview:{epoch():number|undefined;preview(url:string,expectedEpoch?:number):boolean;cancel?(expectedEpoch?:number):boolean}):()=>void
  /** Row 662: tab/history actions exposed in the right-click page context menu. */
  contextMenuActions?: BrowserContextMenuActions
  onMode(mode:BrowserPaintMode,view:BrowserView,preview:string|null):void; onError(message:string,view:BrowserView):void
  /** What the person pressed or chose is lost: the host tells them. */
  onInputLost?(message:string,view:BrowserView):void
  onGeneration?(tabId:string,from:number,to:number):void
  /** The first mirror/video frame of this attachment is on screen. */
  onPainted?(view:BrowserView):void
  onViewport?(viewport:{width:number;height:number},view:BrowserView):void
  /** A link press in the mirror, then the new document it committed (see startBrowserPage). */
  onNavigation?(phase:"link"|"committed",view:BrowserView,document?:string):void
  /** Row 486: whether this page plays video or audio now (a warm Tab that plays is never evicted). */
  onPlaying?(view:BrowserView,playing:boolean):void
  /** Rows 497/489: the person's pointer or key in this page (in the mirrored documents too). */
  onActivity?(view:BrowserView):void
}) {
  const inputs=useRef<HTMLDivElement>(null),host=useRef<HTMLDivElement>(null)
  // Row 486: whether the kernel's page plays video or audio comes from the mirror (its own copy never plays the page's
  // media). The last value stands while the page is hidden without a stream; a view that goes away plays nothing.
  // A new view object for the same attachment (a retained Tab selected again) keeps it; another attachment or unmount ends it.
  const playback=useRef<SurfacePlayback|null>(null)
  const [playing,setPlaying]=useState(false)
  const reportPlaying=(played:BrowserView,value:boolean)=>{setPlaying(value);onPlaying?.(played,value)}
  playback.current??=new SurfacePlayback(view,reportPlaying);playback.current.rebind(view,reportPlaying)
  const notePlaying=useCallback((playing:boolean)=>playback.current?.note(playing),[])
  useEffect(()=>()=>playback.current?.end(),[view.attachmentRevision])
  const runtime=useRef<ReturnType<typeof startBrowserPage>|null>(null)
  const [mode,setMode]=useState<BrowserPaintMode|null>(null)
  const [videoMoving,setVideoMoving]=useState(false)
  useScreenWake(host,!suspended&&pageHoldsScreen(mode,playing,videoMoving))
  const [failure,setFailure]=useState("")
  const [lostTyping,setLostTyping]=useState("")
  useEffect(()=>{if(!lostTyping)return;const timer=setTimeout(()=>setLostTyping(""),LOST_TYPING_NOTICE_MS);return()=>clearTimeout(timer)},[lostTyping])
  const [contextMenu,setContextMenu]=useState<BrowserContextMenuRequest|null>(null)
  // Where the painted page sits in this surface, in px, and how many px one page CSS px takes.
  const [placed,setPlaced]=useState<{left:number;top:number;scale:number}|null>(null)
  const anchorRef=useRef(anchor);anchorRef.current=anchor
  const currentRef=useRef(current);currentRef.current=current
  const suspendedRef=useRef(suspended);suspendedRef.current=suspended
  const suspendedOriginRef=useRef<{readonly documentId?:string;readonly paintedDocumentId?:string;readonly url:string}|null>(null)
  const settledRef=useRef(layoutSettled);settledRef.current=layoutSettled
  const reconcileSize=useRef<(()=>void)|null>(null),refreshWatch=useRef<(()=>void)|null>(null),syncFollowRef=useRef<(()=>void)|null>(null)
  const deactivateSize=useRef<(()=>void)|null>(null)
  // MIRROR-ROBUST-STUCK: the newest view, and a counter that re-attaches the page runtime when it stops following the native document.
  const latest=useRef(view);latest.current=view
  const screenLocked=useScreenLocked()
  const screenLockedRef=useRef(screenLocked);screenLockedRef.current=screenLocked
  const identityProps=useRef({kernelId,roomId,paneSize});identityProps.current={kernelId,roomId,paneSize}
  const drawnRef=useRef<{ readonly kernel: string; readonly roomId: string | null; readonly tabId: string; readonly generation: number; readonly documentId: string; readonly url: string; readonly size: PictureSize } | null>(null)
  const activity=useRef(onActivity);activity.current=onActivity
  const grace=useRef({ms:FOLLOW_GRACE_MS})
  const [followEpoch,setFollowEpoch]=useState(0)
  const tabRef=useRef(view.tab);tabRef.current=view.tab
  useEffect(()=>{
    const root=host.current!, parent=inputs.current!
    // asynchronous teardown retains only its own surfaces.
    // A watchdog rebind can paint immediately while the retired remote close settles.
    const element=parent.ownerDocument.createElement("div"),screen=parent.ownerDocument.createElement("canvas")
    element.className="kernel-browser-mirror"
    screen.hidden=true;screen.className="screenshot-kernel-browser-surface";screen.tabIndex=0
    screen.setAttribute("role","img");screen.setAttribute("aria-label","Browser video")
    parent.append(element,screen)
    const thumbs=createMirrorScrollThumbs(parent)
    // A popup's crop is part of a page and stays as it is.
    const zoom=fixedViewport?undefined:bindPageZoom(root);zoom?.attach()
    setMode(null)
    setFailure("")
    let active=true,painted=false,paintMode:BrowserPaintMode|undefined,frame: HTMLIFrameElement|undefined,releaseActivity:(()=>void)|undefined,selected:boolean|undefined
    let resizeFailure=false
    const liveResize=supportsBrowserLiveResize(view.client.localDaemonProtocolVersion)&&!fixedViewport
    const projectionProtocol=liveResize||fixedViewport?view.client.localDaemonProtocolVersion:Math.min(567,view.client.localDaemonProtocolVersion??0)
    const resizer=liveResize?new BrowserResize(view.client,{tab_id:view.tab.tab_id,generation:view.generation},root.ownerDocument.defaultView!,(ok,error,retrying)=>{
      if(!active)return
      // Row 487: the page is at the new size now; a video view swaps to its new-size stream at once.
      if(ok&&paintMode==="video")runtime.current?.resizeApplied?.()
      const reason=ok?null:browserFailureReason(error)
      if(!ok)emitBrowserDiagnostic(root,{stage:"resize",reason:reason!,elapsed_ms:0,...(browserFailureDetail(error)?{detail:browserFailureDetail(error)!}:{})})
      // A failed request goes again by itself: the view says nothing until its retries are spent.
      if(retrying||ok&&!resizeFailure){if(ok)queueMicrotask(()=>resize());return}
      resizeFailure=!ok
      queueMicrotask(()=>resize())
      const message=ok?"":browserResizeFailure(reason!)
      setFailure(message);onError(message,view)
    },()=>active&&currentRef.current&&displayReady?.value!==false&&latest.current.client===view.client&&latest.current.tab.tab_id===view.tab.tab_id
      &&latest.current.generation===view.generation&&latest.current.attachmentRevision===view.attachmentRevision,resizeCache):undefined
    const clearResizeAck=()=>{delete root.dataset.resizeAckWidth;delete root.dataset.resizeAckHeight}
    clearResizeAck()
    deactivateSize.current=()=>{resizer?.deactivate();resizeFailure=false;clearResizeAck()}
    // Row 487: the page size of the last video frame shown; a reconnecting video (no stream yet) keeps showing that frame.
    let videoPage:{width:number;height:number}|undefined
    const geometry=<T extends { readonly width: number; readonly height: number }>(b: T)=>{
      const live=runtime.current?.viewport
      if(live&&paintMode==="video")videoPage={width:live.width,height:live.height}
      const page=live??(paintMode==="video"&&liveResize?videoPage:undefined)
      if(!page){clearResizeAck();return null}
      if(b.width<=0||b.height<=0){clearResizeAck();return null}
      if(fixedViewport){clearResizeAck();return {b,page:fixedViewport,reported:page,wanted:fixedViewport,fill:1,left:0,top:0,width:fixedViewport.width,height:fixedViewport.height}}
      const wanted=browserPageWantedSize(b)
      const applied=liveResize?resizer?.applied(wanted):undefined
      if(applied){root.dataset.resizeAckWidth=String(applied.width);root.dataset.resizeAckHeight=String(applied.height)}
      else{delete root.dataset.resizeAckWidth;delete root.dataset.resizeAckHeight}
      // The kernel's page for this pane once it answered (smaller than asked when its bound is smaller), else the size asked
      // unless resize failed (keep the actual kernel page so the mirror never expands past a clamped/refused viewport).
      const layout=liveResize&&paintMode==="mirror"?applied??(resizeFailure?page:wanted):page
      // Row 487: until the video's first frame at the new size, its last frame is scaled into the pane keeping its shape
      // (never stretched): smaller as well as larger, so a shrinking pane never crops it.
      const fill=liveResize?paintMode==="video"?browserVideoFill(b,layout,wanted):browserPageFill(b,layout):1
      // A page scaled to fill the pane has fractional CSS sizes: it sits at the pane's origin (or centred), the size of the pane.
      const g=fill===1?browserPageGeometry(projectionProtocol,b,layout,anchorRef.current,liveResize&&!resizeFailure?wanted:layout)
        :{left:Math.max(0,Math.floor((b.width-layout.width*fill)/2)),top:anchorRef.current==="top"?0:Math.max(0,Math.floor((b.height-layout.height*fill)/2)),width:layout.width*fill,height:layout.height*fill}
      return g?{b,page:layout,reported:page,wanted,fill,...g}:null
    }
    // The area the page gets, as laid out: while its window opens, the window is drawn smaller, and a page asked for that
    // drawn size would be laid out and copied again as soon as the movement ends.
    const area=()=>({width:root.offsetWidth,height:root.offsetHeight})
    const bounds=()=>{
      if (!active || !painted) return null
      const g=geometry(root.getBoundingClientRect())
      return g ? fixedViewport ? {x:g.b.x,y:g.b.y,width:g.b.width,height:g.b.height} : {x:g.b.x+g.left,y:g.b.y+g.top,width:Math.min(g.width,Math.max(0,g.b.width-g.left)),height:Math.min(g.height,Math.max(0,g.b.height-g.top))} : null
    }
    // The window takes the area's size as soon as the area is known, before the first frame: a resize
    // after the page painted retires the band and page streams the person is about to click.
    let askedSize=""
    const requestSize=(b: { readonly width: number; readonly height: number })=>{if(active&&currentRef.current&&settledRef.current&&b.width>0&&b.height>0){const size=browserPageWantedSize(b),key=`${size.width}x${size.height}`
      // Row 487: the video crop this resize retires reconnects at once at the new size.
      if(key!==askedSize){if(askedSize)runtime.current?.resized?.();askedSize=key}
      resizer?.request(size)}}
    const setMirrorFrameSize=(size:{readonly width:number;readonly height:number})=>{
      const width=`${size.width}px`,height=`${size.height}px`
      if(element.style.getPropertyValue("--mirror-frame-width")!==width)element.style.setProperty("--mirror-frame-width",width)
      if(element.style.getPropertyValue("--mirror-frame-height")!==height)element.style.setProperty("--mirror-frame-height",height)
    }
    const seedMirrorFrameSize=(b:{readonly width:number;readonly height:number})=>{
      if(!supportsBrowserLiveResize(view.client.localDaemonProtocolVersion))return
      if(fixedViewport){setMirrorFrameSize(fixedViewport);return}
      if(b.width<=0||b.height<=0)return
      const wanted=browserPageWantedSize(b)
      setMirrorFrameSize(resizer?.applied(wanted)??wanted)
    }
    const resize=(measured?: { readonly width: number; readonly height: number })=>{
      if(!active||suspendedRef.current)return
      const b=measured??area()
      requestSize(b)
      const g=geometry(b)
      if(!g){seedMirrorFrameSize(b);return}
      onViewport?.(g.reported,view)
      setPlaced(previous=>{const next={left:g.left,top:g.top,scale:g.width/g.page.width};return previous&&Math.abs(previous.left-next.left)<.5&&Math.abs(previous.top-next.top)<.5&&Math.abs(previous.scale-next.scale)<.001?previous:next})
      if(supportsBrowserLiveResize(view.client.localDaemonProtocolVersion)){
        const size=paintMode==="mirror"
          ?(liveResize&&g.fill===1&&!resizeFailure?g.wanted:g.page)
          :(liveResize&&!resizeFailure?(resizer?.applied(g.wanted)??g.wanted):g.page)
        setMirrorFrameSize(size)
      }
      // the interactive canvas is the painted viewport. A tall
      // narrow-panel letterbox must not become part of its capture/input box.
      // Pre-place the hidden video canvas during mirror mode too so revealing it on fallback avoids an extra layout/sync pass.
      screen.style.position="absolute";screen.style.left=`${g.left}px`;screen.style.top=`${g.top}px`
      screen.style.width=`${g.width}px`;screen.style.height=`${g.height}px`
      if(paintMode!=="video" && frame) {
        const projection=g.fill===1?browserMirrorProjection(projectionProtocol,g.page,g):{width:g.page.width,height:g.page.height,transform:`scale(${g.fill})`}
        element.style.width=`${projection.width}px`;element.style.height=`${projection.height}px`;element.style.overflow="hidden"
        element.style.transform=projection.transform;element.style.transformOrigin="top left"
        element.style.left=`${g.left}px`;element.style.top=`${g.top}px`
        thumbs.place({left:g.left,top:g.top,width:Math.min(g.width,Math.max(0,b.width-g.left)),height:Math.min(g.height,Math.max(0,b.height-g.top))})
      }
    }
    reconcileSize.current=()=>{const b=area();if(active&&b.width>0&&b.height>0)resizer?.reconcile(browserPageWantedSize(b))}
    const releaseInput=bindBrowserCanvasInput(screen,value=>runtime.current?.input(value),view.client.localDaemonProtocolVersion,true)
    const releaseCanvasWheel=bindBrowserCanvasWheel(screen,value=>runtime.current?.input(value),()=>runtime.current?.viewport??null)
    const releaseGestures=bindPageGestures(screen,value=>runtime.current?.input(value),()=>runtime.current?.viewport??null,supportsBrowserChromePopups(view.client.localDaemonProtocolVersion),point=>{if(active)setContextMenu({clientX:point.clientX,clientY:point.clientY,editable:true,selectionText:"",canSelectAll:false})})
    const readCursor=(x:number,y:number)=>view.client.send({KernelBrowser:{command:{op:"pointer_cursor",tab_id:view.tab.tab_id,generation:view.generation,x,y}}},{timeoutMs:1500,retryOnTimeout:false}).then(reply=>String((reply as {KernelBrowser?:{result?:{cursor?:unknown}}}).KernelBrowser?.result?.cursor??""))
    const releaseCursor=supportsPointerCursor(view.client.localDaemonProtocolVersion)?bindPageCursor(screen,readCursor,()=>runtime.current?.viewport??null):()=>{}
    const observer=new ResizeObserver(entries=>{
      const entry=entries?.[entries.length-1]
      const box=entry?.borderBoxSize?.[0]
      resize(box ? {width:box.inlineSize,height:box.blockSize} : entry?.contentRect ? {width:entry.contentRect.width,height:entry.contentRect.height} : undefined)
    });observer.observe(root)
    const source={kind:"kernel_browser" as const,tab_id:view.tab.tab_id,generation:view.generation}
    // Registries receive host geometry and kernel identity only. Notes and
    // capture never inspect iframe DOM or expose parent state to the page.
    const unregister=registerScreenshotSurface(root,()=>{const b=bounds(),pixels=runtime.current?.pixelSize;return b&&pixels?{client:view.client,bounds:b,frameWidth:pixels.width,frameHeight:pixels.height,source}:null})
    const unregisterNotes=registerNoteSurface(root,()=>{
      const rendered=bounds(),page=runtime.current
      return rendered ? {client:view.client,window:source,source:{kind:"kernel_browser" as const,title:tabRef.current.title,url:tabRef.current.url},page:page?.viewport??browserMirrorViewport,rendered,hasSelection:page?.hasSelection,settleSelection:async()=>{
        if(!page||runtime.current!==page)throw Error("Browser selection target changed")
        await page.settleSelection()
        if(runtime.current!==page)throw Error("Browser selection target changed")
      }} : null
    })
    // The shown Tab keeps streaming while its mounted view is hidden (another Desk, a minimized window): coming back is instant (BUX-4).
    const watch=watchElement(root,{retain:()=>currentRef.current,suspended:()=>suspendedRef.current});refreshWatch.current=watch.refresh
    let lastPlacedMode: BrowserPaintMode | null = null, lastPlacedViewport = ""
    const viewportKey = () => { const vp = runtime.current?.viewport; return vp ? `${vp.width}x${vp.height}` : "" }
    const initialMirrorSubscription = view.initialMirrorSubscription
    if (initialMirrorSubscription !== undefined) delete view.initialMirrorSubscription
    // Seed the mirror layout size before startBrowserPage() creates the first iframe so
    // initial snapshots and hidden handover frames never lay out at the 1280x800 fallback.
    seedMirrorFrameSize(area())
    setVideoMoving(false)
    const boundTabId=view.tab.tab_id,boundGeneration=view.generation
    const resolveKernel=()=>identityProps.current.kernelId||root.closest<HTMLElement>("[data-room-window]")?.dataset.roomKernelId||root.closest<HTMLElement>("[data-browser-window]")?.dataset.browserKernel||""
    const resolveRoom=()=>identityProps.current.roomId??root.closest<HTMLElement>("[data-room-window]")?.dataset.roomId??null
    const recordDrawnIdentity=()=>{
      if(!active||paintMode!=="video"||screen.hidden||screen.width<=0||screen.height<=0||screenLockedRef.current||areBrowserPicturesSuspended())return
      if(latest.current.tab.tab_id!==boundTabId||latest.current.generation!==boundGeneration)return
      const kernel=resolveKernel(),docId=runtime.current?.documentId??latest.current.tab.document_id
      const pane=identityProps.current.paneSize
      const width=pane&&pane.width>0?pane.width:(root.offsetWidth||screen.clientWidth||screen.width)
      const height=pane&&pane.height>0?pane.height:(root.offsetHeight||screen.clientHeight||screen.height)
      if(!kernel||!docId||width<=0||height<=0){drawnRef.current=null;return}
      drawnRef.current={kernel,roomId:resolveRoom(),tabId:boundTabId,generation:boundGeneration,documentId:docId,url:latest.current.tab.url,size:{width,height}}
    }
    drawnRef.current=null
    runtime.current=startBrowserPage({client:view.client,binding:{tab_id:view.tab.tab_id,generation:view.generation,device_scale_factor:view.deviceScaleFactor},container:element,shownPage:shownPageOfTab(view.tab.tab_id),displayRoot:root,fixedViewport:!!fixedViewport,canvas:screen,watched:watch,hideGraceMs:()=>suspendedRef.current?0:60_000,displayReady,retention,prefetch:view.warming===true,initialMirrorSubscription,onMediaPlaying:notePlaying,onVideoMoving:moving=>{if(active)setVideoMoving(moving)},onContextMenu:request=>{if(active)setContextMenu(request)},inputAllowed:()=>(currentRef.current||!!fixedViewport),
      // Protocol 482 renderers own wheel/selection handling inside the sandbox.
      onMirror:mirror=>{if(!active)return;frame=mirror.renderer.frame;thumbs.attach(frame);releaseActivity?.();const noteActivity=()=>{if(active){notifyEmbeddedUserActivity(root.ownerDocument);activity.current?.(latest.current)}};releaseActivity=watchMirrorActivity(frame,noteActivity);zoom?.attach();mirror.renderer.activity=()=>{runtime.current?.pressed();zoom?.attach();unlockRemoteBrowserAudio();noteActivity()};frame.title="Browser page";lastPlacedViewport="";resize()},
      // A navigation is page activity: the cached view (os-view-cache-page) never copies a page mid-navigation.
      onNavigation:(phase,document)=>{if(active){if(phase==="committed")drawnRef.current=null;setContextMenu(null);if(phase==="committed")zoom?.reset();root.dispatchEvent(new Event("chariox:browser-navigated",{bubbles:true}));onNavigation?.(phase,view,document)}},
      onMode:(value,preview)=>{if(active){const first=!painted,vpKey=viewportKey(),needsResize=first||value!==lastPlacedMode||vpKey!==lastPlacedViewport;paintMode=value;screen.hidden=value!=="video";if(value!=="video")drawnRef.current=null;if(value!==lastPlacedMode||first)thumbs.attach(value==="mirror"?frame:undefined);painted=value==="mirror"||value==="video";if(!suspendedRef.current&&((value==="mirror"&&!runtime.current?.isParked)||value==="video"))suspendedOriginRef.current=null;setMode(value);if(needsResize){lastPlacedMode=value;lastPlacedViewport=vpKey;resize()}if(value==="video")recordDrawnIdentity();onMode(value,view,preview??null);if(first&&painted)onPainted?.(view)
        const next=runtime.current?.hasSelection;if(next!==selected){selected=next;notifyNoteSelectionChanged(next===true)}
      }},onError:message=>{if(active){setFailure(message);onError(message,view)}},onTypingLost:message=>{if(active)setLostTyping(message)},
      onInputLost:message=>{if(active)onInputLost?.(message,view)},
      onChanged:()=>{if(active){recordDrawnIdentity();root.dispatchEvent(new Event("chariox:browser-painted",{bubbles:true}))}},
      // Row 487: a video frame at a new page size is placed when it is drawn, not at the next read (never shown squeezed).
      onPresentedSize:()=>{if(active&&paintMode==="video"){resize();recordDrawnIdentity()}},
      onGeneration:generation=>{if(active)onGeneration?.(view.tab.tab_id,view.generation,generation)},
    })
    const closePage=track?.(runtime.current)
    const unregisterHistoryPreview=registerHistoryPreview?.(view.tab.tab_id,{epoch:()=>active?runtime.current?.historyEpoch?.():undefined,preview:(url,expectedEpoch)=>Boolean(active&&runtime.current?.previewHistoryUrl?.(url,expectedEpoch)),cancel:expectedEpoch=>Boolean(active&&runtime.current?.cancelHistoryPreview?.(expectedEpoch))})
    const follow=pageFollowWatchdog({shown:()=>runtime.current?.documentId,native:()=>latest.current.tab.document_id,rebind:()=>{if(active&&displayReady?.value!==false)setFollowEpoch(epoch=>epoch+1)},grace:grace.current})
    let followTimer:ReturnType<typeof setInterval>|undefined
    const stopFollow=()=>{if(followTimer!==undefined){clearInterval(followTimer);followTimer=undefined}}
    const startFollow=()=>{if(followTimer===undefined&&!suspendedRef.current&&(typeof document==="undefined"||!document.hidden))followTimer=setInterval(follow,2000)}
    const onFollowVisibility=()=>{if(suspendedRef.current||(typeof document!=="undefined"&&document.hidden))stopFollow();else{follow();startFollow()}}
    syncFollowRef.current=onFollowVisibility
    if(typeof document!=="undefined")document.addEventListener("visibilitychange",onFollowVisibility)
    startFollow()
    const rememberCanvasPicture=()=>{
      const drawn=drawnRef.current
      drawnRef.current=null
      if(!drawn||screenLockedRef.current||areBrowserPicturesSuspended()||paintMode!=="video"||screen.hidden||screen.width<=0||screen.height<=0)return
      try{
        const image=screen.toDataURL("image/jpeg",0.8)
        if(image&&image.length>64)rememberBrowserPicture({tab_id:drawn.tabId,generation:drawn.generation,document_id:drawn.documentId,url:drawn.url},image,drawn.kernel,drawn.size,drawn.roomId)
      }catch{/* Tainted or detached canvas skips preview caching; the live stream still paints. */}
    }
    return ()=>{rememberCanvasPicture();active=false;suspendedOriginRef.current=null;setContextMenu(null);unregisterHistoryPreview?.();clearResizeAck();thumbs.dispose();zoom?.dispose();reconcileSize.current=null;deactivateSize.current=null;refreshWatch.current=null;syncFollowRef.current=null;watch.close();resizer?.close();if(typeof document!=="undefined")document.removeEventListener("visibilitychange",onFollowVisibility);stopFollow();releaseInput();releaseCanvasWheel();releaseGestures();releaseCursor();releaseActivity?.();observer.disconnect();unregister();unregisterNotes();element.remove();screen.remove();void(closePage?.()??runtime.current?.close());runtime.current=null}
  },[view.client,view.tab.tab_id,view.generation,view.attachmentRevision,view.deviceScaleFactor,fixedViewport?.width,fixedViewport?.height,displayReady,retention,resizeCache,followEpoch,registerHistoryPreview,onMode,onError,onInputLost,onPainted,onViewport,onNavigation])
  useLayoutEffect(()=>{
    if(suspended&&!suspendedOriginRef.current){
      suspendedOriginRef.current={documentId:view.tab.document_id,paintedDocumentId:runtime.current?.documentId,url:view.tab.url}
      return
    }
    const origin=suspendedOriginRef.current
    if(origin){
      const docChanged=Boolean(
        view.tab.document_id
        &&(origin.documentId||origin.paintedDocumentId)
        &&view.tab.document_id!==origin.documentId
        &&view.tab.document_id!==origin.paintedDocumentId,
      )
      const urlChanged=Boolean(origin.url&&view.tab.url&&view.tab.url!==origin.url)
      if(docChanged||urlChanged){
        suspendedOriginRef.current=null
        if(runtime.current?.discardHeld?.())setMode(null)
      }
    }
  },[suspended,view.tab.document_id,view.tab.url])
  useLayoutEffect(()=>{if(!current||covered||suspended){setContextMenu(null);if(!current||suspended)deactivateSize.current?.()}},[current,covered,suspended])
  const wasInteractive=useRef(current&&!covered)
  // A selected cached page must own its keyboard before its first visible frame.
  useLayoutEffect(()=>{syncFollowRef.current?.();refreshWatch.current?.();if(suspended)runtime.current?.syncHideGrace?.();const interactive=current&&!covered&&!suspended;const activated=interactive&&!wasInteractive.current;wasInteractive.current=interactive;if(interactive)runtime.current?.restoreFocus(activated)},[current,covered,suspended,layoutSettled])
  useEffect(()=>{refreshWatch.current?.();if(current&&!suspended&&layoutSettled)reconcileSize.current?.()},[current,suspended,layoutSettled])
  useLayoutEffect(()=>{
    const drawn=drawnRef.current
    if(drawn&&drawn.tabId===view.tab.tab_id&&drawn.generation===view.generation&&(drawn.url!==view.tab.url||(view.tab.document_id&&drawn.documentId!==view.tab.document_id)))drawnRef.current=null
  },[view.tab.tab_id,view.generation,view.tab.url,view.tab.document_id])
  // BROWSER-UX-COLD-OPEN: a view that opens on a page it showed paints that page's last picture until the live page takes over.
  const lookupKernel=kernelId||host.current?.closest<HTMLElement>("[data-room-window]")?.dataset.roomKernelId||host.current?.closest<HTMLElement>("[data-browser-window]")?.dataset.browserKernel||""
  const lookupSize=paneSize??(host.current&&host.current.offsetWidth>0&&host.current.offsetHeight>0?{width:host.current.offsetWidth,height:host.current.offsetHeight}:null)
  const picture=mode===null&&!screenLocked&&!areBrowserPicturesSuspended()&&view.tab.document_id&&lookupKernel?bestBrowserPicture({tab_id:view.tab.tab_id,generation:view.generation,document_id:view.tab.document_id,url:view.tab.url},lookupKernel,lookupSize):null
  const mirrorDocs = contextMenu && current
    ? Array.from(host.current?.querySelectorAll("iframe") ?? []).map(iframe => {
      try { return iframe.contentDocument } catch { return null }
    }).filter((doc): doc is Document => Boolean(doc))
    : undefined
  return <div ref={host} className="kernel-browser-page-surface" data-paint-mode={mode??"loading"} data-browser-tab={view.tab.tab_id} data-browser-document={view.tab.document_id} data-browser-url={view.tab.url}>
    {!quiet&&(mode==="unavailable"||mode==="recovering") ? <p className="kernel-browser-recovery" role="status">{failure}</p> : null}
    {/* Row 1666: also in the quiet Room view, which draws no other failure: nothing else shows that typed letters are gone. */}
    {lostTyping ? <p className="kernel-browser-notice kernel-browser-typing-lost" role="alert">{lostTyping}</p> : null}
    {mode===null?picture?<img className="kernel-browser-page-picture" alt="" draggable={false} src={picture} ref={element=>{if(element)excludeCaptureNode(element)}} />:<BrowserPagePlaceholder role="status">Loading page…</BrowserPagePlaceholder>:null}
    {/* The registered surface stays interactive on every tab, including agent-opened tabs. */}
    <div ref={inputs} className="kernel-browser-page-inputs" />
    {pointer&&placed?<div className="kernel-browser-page-pointer"><AgentPointer pointer={pointer} left={placed.left+pointer.x*placed.scale} top={placed.top+pointer.y*placed.scale} /></div>:null}
    {contextMenu&&current?<BrowserContextMenu request={contextMenu} readOnly={false} actions={contextMenuActions} dismissDocuments={mirrorDocs} onRestoreFocus={()=>{if(currentRef.current)runtime.current?.focusPage()}} onCut={()=>runtime.current?.deleteSelection()} onPaste={(text,targetNodeId)=>runtime.current?.pasteText(text,targetNodeId)} onSelectAll={target=>runtime.current?.selectAll(target)} onError={message=>onError(message,view)} onClose={()=>setContextMenu(null)} />:null}
  </div>
})
