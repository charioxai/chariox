// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import type { captureNotice as createCaptureNotice } from "./capture-notice.js"
import type { RegionOverlay } from "./region-overlay.js"
import type { UserAppKernelClient } from "../user-app-views/contract.js"
import { cancelScreenshotCapture, registerScreenshotCancel, screenshotCancelGeneration } from "./cancel-state.js"

export { cancelScreenshotCapture }

const mac=/Mac|iPhone|iPad/.test(navigator.platform)
/** Cmd+Shift+S on macOS, Ctrl+Shift+S elsewhere (Super+S belongs to the OS, plain Cmd+S is Save). */
export const isCaptureShortcut=(event: KeyboardEvent)=>event.shiftKey&&!event.altKey&&(mac ? event.metaKey&&!event.ctrlKey : event.ctrlKey&&!event.metaKey)&&event.key.toLowerCase()==="s"

let armRequest: (() => void) | null = null
const armListeners = new Set<() => void>()
/** Whether a capture overlay is mounted (the prompt shows its Capture region button only then). */
export const screenshotCaptureAvailable = () => armRequest !== null
export const subscribeScreenshotCapture = (listener: () => void) => { armListeners.add(listener); return () => { armListeners.delete(listener) } }
/** Starts the same region capture as the shortcut from a trusted click (touch and mouse-only users have no shortcut). */
export function startScreenshotCapture(event: Event): boolean {
  if (!event.isTrusted || !armRequest) return false
  armRequest()
  return true
}

export type PendingCaptureRegion = { readonly width: number; readonly height: number }
export type PendingCaptureHandle = {
  finish(file: File, sourceUrl: string, check: () => void): Promise<boolean | void>
  cancel(): void
}
export interface CaptureDeps {
  client(): UserAppKernelClient | null; attachmentId(): string | null; binding(): string
  begin?(region: PendingCaptureRegion, abort: () => void): PendingCaptureHandle
  attach(file: File, sourceUrl: string, check: () => void): Promise<boolean | void>; report(message: string): void
}
export type CaptureNotice=ReturnType<typeof createCaptureNotice>
/** The region overlay and its notice UI load on the first arm; until then the shortcut and the frame hooks are all a cold load holds. */
const regionCode=()=>import("./region-overlay.js")
const noticeCode=()=>import("./capture-notice.js")

/** Host-owned pointer capture; signed Apps never supply gestures/coordinates. */
export function mountScreenshotCapture(deps: CaptureDeps): (()=>void) | undefined {
  let notice: CaptureNotice | null=null, noticeLoading: Promise<CaptureNotice> | null=null
  let region: RegionOverlay | null=null, arming=0, disposed=false
  const ensureNotice=(): Promise<CaptureNotice>=>{
    if(notice)return Promise.resolve(notice)
    return noticeLoading??=noticeCode().then(({captureNotice})=>{
      const created=captureNotice()
      if(disposed){created.dispose();return created}
      notice=created
      return created
    },error=>{noticeLoading=null;throw error})
  }
  const cannotStart=(reason: string)=>{
    console.debug("[chariox:browser-diagnostic]",JSON.stringify({event:"capture_failed",reason}))
    const message="Screenshot not attached. Your draft is unchanged. Region capture could not start in this browser; attach an image with the file picker instead."
    void ensureNotice().then(
      loaded=>{if(!disposed)loaded.show(document.body,{origin:"user-action",message})},
      ()=>{if(!disposed)deps.report(message)},
    )
  }
  const arm=()=>{
    // Escape, a window blur, a lock-screen cancel or unmounting while the overlay's code loads drops this arm.
    const version=++arming
    const cancelVersion=screenshotCancelGeneration()
    Promise.all([regionCode(),ensureNotice()]).then(([{regionOverlay},loadedNotice])=>{
      if(disposed||version!==arming||cancelVersion!==screenshotCancelGeneration())return
      region??=regionOverlay(deps,loadedNotice)
      // A capture that cannot start says so; a half-built overlay would block every later attempt without a word.
      try{region.open()}catch(error){region.clear();cannotStart(error instanceof Error ? error.message : "capture could not start")}
    },error=>{if(!disposed&&version===arming&&cancelVersion===screenshotCancelGeneration())cannotStart(error instanceof Error ? error.message : "capture could not start")})
  }
  const keydown=(event: KeyboardEvent)=>{
    if(!event.isTrusted)return
    if(event.key==="Escape"){++arming;if(region?.active()){event.preventDefault();event.stopImmediatePropagation();region.cancel();return}}
    if(isCaptureShortcut(event)){event.preventDefault();event.stopImmediatePropagation();arm()}
  }
  // Focus moving into a page frame of this same document is not a lost window; only a real window blur cancels.
  const blur=()=>{if(document.hasFocus())return;if(region?.active())console.debug("[chariox:browser-diagnostic]",JSON.stringify({event:"capture_blur",document_focused:document.hasFocus()}));++arming;region?.cancel()}
  // The shortcut must also work while the focus is inside a same-origin page frame (the mirrored Browser page).
  const frames=new Map<Document,{frame: Element; root: Element; watcher: MutationObserver}>()
  const rehook=["load","pointerdown","focusin"]
  const unhook=(doc: Document)=>{
    doc.removeEventListener("keydown",keydown,true);for(const type of rehook)doc.removeEventListener(type,onActivity,true)
    frames.get(doc)?.watcher.disconnect();frames.delete(doc)
  }
  const hasRelevantMutation=(records: readonly MutationRecord[],doc: Document): boolean=>{
    for(const {frame} of frames.values())if(!frame.isConnected)return true
    if(doc.getElementsByTagName("iframe").length===0)return false
    for(const record of records){
      for(const node of record.addedNodes){
        if(node.nodeType!==1)continue
        const element=node as Element
        if(element.tagName.toUpperCase()==="IFRAME"||(element.childElementCount>0&&element.getElementsByTagName("iframe").length>0))return true
      }
    }
    return false
  }
  // Child frames are separate documents: walk into every accessible one (nested mirrored iframes included).
  const hook=(root: Document=document)=>{
    // Mirror navigation replaces frame documents: let go of those that no longer back their frame. A document written anew
    // (document.open, a page without a doctype) is the same object without its listeners: its new root element tells.
    if(frames.size>0)for(const [doc,{frame,root}] of frames){let current: Document | null=null;try{current=(frame as HTMLIFrameElement).contentDocument}catch{ /* cross-origin iframe documents are unreadable */ };if(!frame.isConnected||current!==doc||doc.documentElement!==root)unhook(doc)}
    const iframes=root.getElementsByTagName("iframe")
    for(let index=0;index<iframes.length;index++){
      const frame=iframes[index]!
      let doc: Document | null=null
      try{doc=frame.contentDocument}catch{ /* cross-origin iframe documents are unreadable */ }
      // A document still being created has no root element to observe; the next load re-walks it.
      if(!doc||!doc.documentElement)continue
      if(!frames.has(doc)){
        doc.addEventListener("keydown",keydown,true)
        for(const type of rehook)doc.addEventListener(type,onActivity,{capture:true,passive:true})
        const childDoc=doc
        const watcher=new MutationObserver(records=>{if(hasRelevantMutation(records,childDoc))hook(childDoc)})
        watcher.observe(doc.documentElement,{childList:true,subtree:true});frames.set(doc,{frame,root: doc.documentElement,watcher})
      }
      hook(doc)
    }
  }
  const onActivity=()=>{if(frames.size===0&&document.getElementsByTagName("iframe").length===0)return;hook()}
  const observer=new MutationObserver(records=>{if(hasRelevantMutation(records,document))hook()});observer.observe(document.documentElement,{childList:true,subtree:true})
  for(const type of rehook)document.addEventListener(type,onActivity,{capture:true,passive:true})
  hook()
  armRequest=arm;registerScreenshotCancel(()=>{++arming;region?.cancel()});for(const listener of armListeners)listener()
  window.addEventListener("keydown",keydown,true);window.addEventListener("blur",blur)
  return ()=>{
    disposed=true;armRequest=null;registerScreenshotCancel(null);for(const listener of armListeners)listener()
    notice?.dispose();notice=null;++arming;region?.cancel();window.removeEventListener("keydown",keydown,true);window.removeEventListener("blur",blur)
    observer.disconnect();for(const type of rehook)document.removeEventListener(type,onActivity,true)
    for(const doc of Array.from(frames.keys()))unhook(doc)
  }
}
