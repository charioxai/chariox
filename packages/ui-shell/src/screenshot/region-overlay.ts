// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import {domPrimitives} from "./dom-primitives.js"
import {captureFailureMessage} from "./capture-failure.js"
import {exactCaptureError} from "./dom-geometry-guard.js"
import {excludeCaptureNode} from './capture-exclusions.js'
import type { captureTerminalRegion } from "./capture.js"
import { selection, intersection, type Rect } from "./geometry.js"
import { surfaceAtPoint, wholeViewRegion } from "./whole-view.js"
import { visibleScreenshotSurfaces } from "./registry.js"
import type { CaptureDeps, CaptureNotice } from "./overlay.js"

/** The DOM rasterizer is only needed once a region is chosen; opening the overlay starts loading it, so the drag hides the fetch. */
const captureCode=()=>import("./capture.js")

/** The region overlay: the drag, the click on a whole view and the capture they start. It loads when a capture is armed, not on a cold load. */
export function regionOverlay(deps: CaptureDeps, notice: CaptureNotice) {
  let overlay: HTMLDivElement | null=null, restore: HTMLElement|null=null, start: {x:number;y:number}|null=null, end: {x:number;y:number}|null=null, busy=false, cancelled=0
  let box: HTMLDivElement|null=null
  let abortActiveCapture: (() => void) | null = null
  let activeRun = 0
  // The top layer keeps the overlay above modal dialogs. Without the Popover API the fixed, top z-index overlay still works.
  // A popover attribute without a successful show would leave the overlay display:none, so it is set only together with the show.
  const showOnTop=(element: HTMLElement)=>{
    if(typeof element.showPopover!=="function")return
    element.popover="manual"
    try{element.showPopover()}catch{element.removeAttribute("popover")}
  }
  const hideFromTop=(element: HTMLElement)=>{if(typeof element.hidePopover==="function")try{element.hidePopover()}catch{ /* popover may already be closed or detached */ }}
  const clear=()=>{if(overlay)hideFromTop(overlay);overlay?.remove();overlay=null;box=null;start=null;end=null}
  const open=()=>{
    if(overlay||busy||document.querySelector(".screenshot-editor[open]"))return
    restore=document.activeElement instanceof HTMLElement ? document.activeElement : null
    // A failed early load is not reported here: the capture itself loads it again and reports its own failure.
    captureCode().catch(()=>{})
    overlay=document.createElement("div");overlay.className="screenshot-capture-overlay";overlay.dataset.screenshotOverlay="true"
    excludeCaptureNode(overlay)
    overlay.setAttribute("role","application");overlay.setAttribute("aria-label","Drag to capture a region. Escape cancels.");overlay.tabIndex=-1
    box=document.createElement("div");box.className="screenshot-capture-selection";overlay.append(box);(document.activeElement?.closest("dialog")??document.body).append(overlay);showOnTop(overlay)
    overlay.addEventListener("pointerdown",event=>{
      if(!event.isTrusted || event.button!==0)return
      // only committing to a region replaces text selection.
      const selected=domPrimitives?.selection(document)
      if(selected)domPrimitives!.clearSelection(selected)
      event.preventDefault();event.stopPropagation();overlay!.focus({preventScroll:true});start={x:event.clientX,y:event.clientY};end=start
      try { overlay!.setPointerCapture(event.pointerId) } catch { /* synthetic or ended pointers cannot be captured */ }
    })
    overlay.addEventListener("pointermove",event=>{
      if(!event.isTrusted||!start)return
      end={x:event.clientX,y:event.clientY}
      const rect=selection(start,end,{x:0,y:0,width:innerWidth,height:innerHeight})
      if(rect&&box){box.style.left=rect.x+"px";box.style.top=rect.y+"px";box.style.width=rect.width+"px";box.style.height=rect.height+"px"}
    },{passive:true})
    overlay.addEventListener("pointerup",event=>{
      if(!event.isTrusted||!start)return
      event.preventDefault();event.stopPropagation();end={x:event.clientX,y:event.clientY}
      const viewport={x:0,y:0,width:innerWidth,height:innerHeight}, binding=deps.binding(),client=deps.client(),version=cancelled
      const dragged=selection(start,end,viewport), clicked=!dragged||dragged.width<2||dragged.height<2
      // A click without a drag captures the whole visible view under the pointer.
      const point={x:end.x,y:end.y,width:1,height:1}
      clear()
      // Hit-test only once the capture overlay is gone: the view actually on top owns the click.
      const owner=clicked?surfaceAtPoint(visibleScreenshotSurfaces().filter(({surface})=>intersection(surface.bounds,viewport)),point,document.elementFromPoint(point.x,point.y)):undefined
      let rect:Rect=clicked?(owner?intersection(owner.surface.bounds,viewport)!:viewport):dragged!
      if(owner)rect=wholeViewRegion(rect,(x,y)=>{const top=document.elementFromPoint(x,y);return top!==null&&(owner.element===top||owner.element.contains(top))})
      // keep host focus while capture awaits its pixels. A mirror
      // may restore its source control's focus when the removed overlay leaves
      // the body active, triggering the window-blur cancellation below.
      restore?.focus({preventScroll:true})
      const run=++activeRun
      busy=true
      let timedOut=false
      let pendingSettled=false
      const pending=deps.begin?.({width:Math.max(1,Math.round(rect.width)),height:Math.max(1,Math.round(rect.height))},()=>{if(activeRun===run)cancel()})
      const cancelPending=()=>{if(pendingSettled)return;pendingSettled=true;pending?.cancel()}
      const check=()=>{
        const reason=version!==cancelled||timedOut ? "cancelled" : binding!==deps.binding() ? "target" : client!==deps.client() ? "connection" : null
        if(reason){console.debug("[chariox:browser-diagnostic]",JSON.stringify({event:"capture_invalidated",reason}));throw new Error("Capture cancelled or prompt target changed")}
      }
      // A capture always ends: an image, or an error the person can read. A stuck one is cancelled after a bound.
      const bounded=new Promise<Awaited<ReturnType<typeof captureTerminalRegion>>>((resolve,reject)=>{
        const timer=setTimeout(()=>{timedOut=true;cancelPending();reject(new Error("The capture took too long."))},30000)
        const cancelCapture=()=>{clearTimeout(timer);cancelPending();reject(new Error("Capture cancelled or prompt target changed"))}
        abortActiveCapture=cancelCapture
        const capture=async()=>{
          const loaded=captureCode()
          // Let the browser paint the cleared overlay and the pending prompt placeholder before synchronous DOM cloning starts.
          if(pending&&typeof requestAnimationFrame==="function")await new Promise<void>(done=>requestAnimationFrame(()=>done()))
          check()
          const {captureTerminalRegion}=await loaded
          try { return await captureTerminalRegion(rect,{client,attachmentId:deps.attachmentId(),check}) }
          catch(error) {
            if(!(error instanceof Error)||error.message!==exactCaptureError)throw error
            // Output can reflow while PNG encoding yields. Rebuild once under
            // the same binding; every observation check runs again.
            check()
            await new Promise<void>(done=>requestAnimationFrame(()=>requestAnimationFrame(()=>done())))
            check()
            return captureTerminalRegion(rect,{client,attachmentId:deps.attachmentId(),check})
          }
        }
        capture().then(resolve,reject).finally(()=>{clearTimeout(timer);if(abortActiveCapture===cancelCapture)abortActiveCapture=null})
      })
      void bounded.then(async capture=>{
        const checkCapture=()=>{check();capture.check()}
        checkCapture()
        let attached: boolean | void
        if(pending){pendingSettled=true;attached=await pending.finish(capture.file,capture.sourceUrl,checkCapture)}
        else attached=await deps.attach(capture.file,capture.sourceUrl,checkCapture)
        if(version!==cancelled)return
        if(attached===false)deps.report("Screenshot could not be attached")
        else if(capture.omissions.length)notice.show(document.body,{origin:"user-action",message:"Some parts of the window could not be captured. Try again."},'warning')
      }).catch(error=>{
        cancelPending()
        const reason=error instanceof Error ? error.message : "Screenshot capture failed"
        console.debug("[chariox:browser-diagnostic]",JSON.stringify({event:"capture_failed",reason}))
        if(version!==cancelled)return
        notice.show(document.body,{origin:"user-action",message:captureFailureMessage(reason)})
      }).finally(()=>{if(activeRun===run)busy=false})
    })
    // The browser took the pointer away mid-drag (not Escape): say so instead of silently dropping the capture.
    overlay.addEventListener("pointercancel",()=>{const dragging=start!==null;++cancelled;clear();if(dragging)notice.show(document.body,{origin:"user-action",message:"Screenshot not attached. The drag was interrupted; try again."})})

  }
  const cancel=()=>{++cancelled;const abort=abortActiveCapture;abortActiveCapture=null;busy=false;abort?.();clear()}
  return {open,cancel,clear,active:()=>overlay!==null||busy}
}
export type RegionOverlay=ReturnType<typeof regionOverlay>
