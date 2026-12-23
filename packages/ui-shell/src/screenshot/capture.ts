// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { multidomainMinimumProtocol } from "@chariox/kernel-transport/multidomain-protocol"
import type { UserAppKernelClient } from "../user-app-views/contract.js"
import { protectedCaptureRects, paintProtection } from "./protection.js"
import { renderVisibleDomBitmap,type CaptureOmission,type SurfacePicture } from "./dom-raster.js"
import { intersection, type Rect } from "./geometry.js"
import { pauseScreenshotSurfaces, visibleScreenshotSurfaces, type CaptureSurface } from "./registry.js"
import {coversCapture} from './surface-coverage.js'
import {hiddenPaint} from './transparent-box.js'
import {DomCaptureChanged,exactCaptureError} from "./dom-geometry-guard.js"
import {assertCompositedSurface} from './dom-paint-policy.js'

export type CaptureProvenance = {capture_id: string; captured_at_ms: number; sources: unknown[]}
function canvasBlob(canvas: HTMLCanvasElement): Promise<Blob> {
  return new Promise((resolve,reject)=>canvas.toBlob(blob=>blob ? resolve(blob) : reject(new Error("Screenshot encoding failed")),"image/png"))
}
function dataUrl(blob: Blob): Promise<string> {
  return new Promise((resolve,reject)=>{const reader=new FileReader();reader.onload=()=>resolve(reader.result as string);reader.onerror=()=>reject(reader.error);reader.readAsDataURL(blob)})
}
class CaptureChanged extends Error {}
// A surface that is briefly unreadable (its page swaps paint mode) is still the same source: retry it.
// Another client or source behind the selection is final.
function sameSource(current:CaptureSurface|undefined,expected:CaptureSurface):asserts current is CaptureSurface {
  if(!current)throw new CaptureChanged("Capture changed; select the region again. Your draft is unchanged.")
  if(current.client!==expected.client || JSON.stringify(current.source)!==JSON.stringify(expected.source))throw new Error("Capture surface changed; select the region again. Your draft is unchanged.")
}
type SurfaceEntry = ReturnType<typeof visibleScreenshotSurfaces>[number]
function findCoveringSurface(surfaces: readonly SurfaceEntry[], region: Rect): SurfaceEntry | undefined {
  for (let i = 0; i < surfaces.length; i++) {
    const entry = surfaces[i]!
    if (coversCapture(entry.element, region, entry.surface.bounds)) return entry
  }
  return undefined
}
function findSurfaceByElement(surfaces: readonly SurfaceEntry[], element: Element): CaptureSurface | undefined {
  for (let i = 0; i < surfaces.length; i++) {
    const entry = surfaces[i]!
    if (entry.element === element) return entry.surface
  }
  return undefined
}
function sameRect(a: Rect, b: Rect): boolean {
  return a.x === b.x && a.y === b.y && a.width === b.width && a.height === b.height
}
function matchesSourceFields(expected: Record<string, unknown>, actual: Record<string, unknown>): boolean {
  for (const key in expected) {
    if (Object.prototype.hasOwnProperty.call(expected, key) && actual[key] !== expected[key]) return false
  }
  return true
}
function decodeBase64Bytes(encoded: string): Uint8Array<ArrayBuffer> {
  const raw = atob(encoded)
  const bytes = new Uint8Array(raw.length)
  for (let i = 0; i < raw.length; i++) bytes[i] = raw.charCodeAt(i)
  return bytes
}
function hexDigest(buffer: ArrayBuffer): string {
  const bytes = new Uint8Array(buffer)
  let out = ""
  for (let i = 0; i < bytes.length; i++) {
    const byte = bytes[i]!
    out += (byte < 16 ? "0" : "") + byte.toString(16)
  }
  return out
}
type CaptureDeps={client:UserAppKernelClient|null;attachmentId:string|null;check():void}
export async function captureTerminalRegion(region:Rect,deps:CaptureDeps) {
  const surfaces=visibleScreenshotSurfaces()
  const complete=findCoveringSurface(surfaces,region)
  // One proved owner covers the selection. A Room behind it contributes no pixels or capture dependency.
  const expected:SurfaceEntry[]=complete?[complete]:[]
  if(!complete){
    for(let i=0;i<surfaces.length;i++){
      const entry=surfaces[i]!
      if(intersection(region,entry.surface.bounds))expected.push(entry)
    }
  }
  const checkSources=()=>{
    deps.check()
    const current=visibleScreenshotSurfaces()
    for(let i=0;i<expected.length;i++){
      const entry=expected[i]!
      sameSource(findSurfaceByElement(current,entry.element),entry.surface)
    }
  }
  // A page that is still laying out (a resize, a tab switch, a paint-mode swap) changes under the capture: try the fresh frame again before giving up.
  for(let attempt=0;attempt<3;attempt++){
    let resume=()=>{}
    try {
      checkSources()
      resume=await pauseScreenshotSurfaces(region)
      checkSources()
      const result=await captureRegionAttempt(region,deps)
      checkSources()
      return {...result,check:checkSources}
    }
    catch(error){
      // Image decoding yields to live transcript updates. Rebuild that snapshot,
      // while keeping deterministic clone mismatches and unsupported paint errors final.
      // The kernel also marks resized native frames retryable.
      const transient=error instanceof Error&&error.message.includes("retryable=true")
      if(attempt===2||!(error instanceof CaptureChanged||error instanceof DomCaptureChanged||transient))throw error
      await new Promise(resolve=>setTimeout(resolve,700))
    }
    finally {resume()}
  }
  throw new Error("Capture changed; select the region again. Your draft is unchanged.")
}
async function captureRegionAttempt(region: Rect, deps: {
  client: UserAppKernelClient | null; attachmentId: string | null; check(): void
}): Promise<{file: File; sourceUrl: string; provenance: CaptureProvenance;omissions:CaptureOmission[]}> {
  deps.check()
  if (!Number.isFinite(region.x) || !Number.isFinite(region.y) || !Number.isFinite(region.width) || !Number.isFinite(region.height)
    || region.width <= 0 || region.height <= 0
    || region.width*region.height>16*1024*1024) throw new Error("Capture region exceeds limit")
  const masks = protectedCaptureRects()
  const captureId=crypto.randomUUID(), timestamp=Date.now(), sources: unknown[]=[{kind:"web_native",captured_at_ms:timestamp}]
  const scale=window.devicePixelRatio
  const canvas=document.createElement("canvas");canvas.width=Math.ceil(region.width*scale);canvas.height=Math.ceil(region.height*scale)
  if(canvas.width*canvas.height>16*1024*1024)throw new Error("Capture region exceeds limit")
  const context=canvas.getContext("2d")!
  context.scale(scale,scale)
  context.fillStyle=getComputedStyle(document.body).backgroundColor;context.fillRect(0,0,region.width,region.height)
  const recheckSurfaces:(()=>void)[]=[]
  const omissions:CaptureOmission[]=[]
  const surfaces=visibleScreenshotSurfaces()
  const complete=findCoveringSurface(surfaces,region)
  const pictures=new Map<Element,SurfacePicture & {bitmap?: ImageBitmap; directBlob?: Blob}>()
  const closeBitmaps=()=>{for(const picture of pictures.values()){picture.bitmap?.close();picture.bitmap=undefined}}
  try {
    for (const {element,surface} of complete?[complete]:surfaces) {
      const overlap=intersection(region,surface.bounds)
      if (!overlap || hiddenPaint(element)) continue
      const paintContext=assertCompositedSurface(element)
      const checkSurface=()=>{
        deps.check()
        const current=findSurfaceByElement(visibleScreenshotSurfaces(),element)
        sameSource(current,surface)
        if(current.frameWidth!==surface.frameWidth || current.frameHeight!==surface.frameHeight
          || !sameRect(current.bounds,surface.bounds))throw new CaptureChanged("Capture changed; select the region again. Your draft is unchanged.")
        if(complete&&!coversCapture(element,overlap,surface.bounds))throw new Error(exactCaptureError)
        if(assertCompositedSurface(element)!==paintContext)throw new CaptureChanged("Capture changed; select the region again. Your draft is unchanged.")
      }
      checkSurface()
      recheckSurfaces.push(checkSurface)
      if(surface.source.kind === "native_app") {
        const blob=await surface.capture!(),image=await createImageBitmap(blob),{width,height}=image
        if(width !== surface.frameWidth || height !== surface.frameHeight){image.close();throw new Error("App viewport changed during capture")}
        try { checkSurface() } catch (error) { image.close(); throw error }
        if(complete) pictures.set(element,{url:"",bitmap:image,x:0,y:0,width:surface.bounds.width,height:surface.bounds.height})
        else { image.close(); pictures.set(element,{url:await dataUrl(blob),x:0,y:0,width:surface.bounds.width,height:surface.bounds.height}) }
        sources.push({...surface.source,captured_at_ms:Date.now()})
      } else {
        const client=surface.client??deps.client
        if(!client || (client.localDaemonProtocolVersion??0)<multidomainMinimumProtocol)throw new Error("Update the connected kernel for region capture (protocol 443)")
        const source=surface.source.kind === "room" ? {...surface.source,attachment_id:deps.attachmentId} : surface.source
        if(source.kind === "room" && !source.attachment_id)throw new Error("Room capture requires the user's attached prompt")
        const viewportWidth=Math.round(surface.bounds.width),viewportHeight=Math.round(surface.bounds.height)
        const x=Math.max(0,Math.floor((overlap.x-surface.bounds.x)*viewportWidth/surface.bounds.width))
        const y=Math.max(0,Math.floor((overlap.y-surface.bounds.y)*viewportHeight/surface.bounds.height))
        const right=Math.min(viewportWidth,Math.ceil((overlap.x+overlap.width-surface.bounds.x)*viewportWidth/surface.bounds.width))
        const bottom=Math.min(viewportHeight,Math.ceil((overlap.y+overlap.height-surface.bounds.y)*viewportHeight/surface.bounds.height))
        const response=await client.send<{VisibleRegionCaptured?:{capture:{capture_id:string;surface:unknown;sha256:string;data_base64:string;media_type:string;captured_at_ms:number;width:number;height:number}}}>({CaptureVisibleRegion:{capture_id:captureId,surface:source,region:{x,y,width:right-x,height:bottom-y,viewport_width:viewportWidth,viewport_height:viewportHeight,frame_width:surface.frameWidth,frame_height:surface.frameHeight}}},{beforeSend:checkSurface,retryOnTimeout:false})
        const capture=response.VisibleRegionCaptured?.capture
        if(!capture || capture.capture_id!==captureId || capture.media_type!=="image/png" || capture.data_base64.length>6*1024*1024
          || !matchesSourceFields(source as Record<string,unknown>,capture.surface as Record<string,unknown>))throw new Error("Kernel refused or mismatched the capture")
        // Bounds are CSS coordinates; kernel crop dimensions are native device
        // pixels, independent of the preview or the viewer's fractional DPR.
        const left=Math.floor(x*surface.frameWidth/viewportWidth),top=Math.floor(y*surface.frameHeight/viewportHeight)
        const expectedWidth=Math.ceil(right*surface.frameWidth/viewportWidth)-left
        const expectedHeight=Math.ceil(bottom*surface.frameHeight/viewportHeight)-top
        if(capture.width!==expectedWidth||capture.height!==expectedHeight)throw new Error("Screenshot dimensions did not match the verified region")
        const bytes=decodeBase64Bytes(capture.data_base64)
        const digest=hexDigest(await crypto.subtle.digest("SHA-256",bytes))
        if(digest!==capture.sha256)throw new Error("Screenshot digest mismatch")
        const imageBlob=new Blob([bytes],{type:"image/png"})
        const image=await createImageBitmap(imageBlob),{width,height}=image
        if(width!==capture.width || height!==capture.height || width*height>16*1024*1024){image.close();throw new Error("Invalid screenshot dimensions")}
        try { checkSurface() } catch (error) { image.close(); throw error }
        const scaleX=surface.bounds.width/surface.frameWidth,scaleY=surface.bounds.height/surface.frameHeight
        if(complete) pictures.set(element,{url:"",bitmap:image,directBlob:sameRect(overlap,region)&&bytes.byteLength<=4*1024*1024?imageBlob:undefined,x:left*scaleX,y:top*scaleY,width:width*scaleX,height:height*scaleY})
        else { image.close(); pictures.set(element,{url:`data:image/png;base64,${capture.data_base64}`,x:left*scaleX,y:top*scaleY,width:width*scaleX,height:height*scaleY}) }
        sources.push({surface:capture.surface,captured_at_ms:capture.captured_at_ms,sha256:capture.sha256})
      }
    }
    let directBlob: Blob | undefined
    if(complete) {
      const picture=pictures.get(complete.element)!,{bounds}=complete.surface
      const activeMasks=[...masks,...protectedCaptureRects()]
      if(picture.directBlob && activeMasks.length===0) {
        directBlob=picture.directBlob
      } else {
        context.fillStyle=getComputedStyle(complete.element).backgroundColor;context.fillRect(0,0,region.width,region.height)
        if(picture.bitmap) {
          context.drawImage(picture.bitmap,bounds.x+picture.x-region.x,bounds.y+picture.y-region.y,picture.width,picture.height)
        } else {
          const image=new Image();image.src=picture.url;await image.decode()
          context.drawImage(image,bounds.x+picture.x-region.x,bounds.y+picture.y-region.y,picture.width,picture.height)
        }
      }
    } else {
      // The page's own copy holds each surface's picture in its place, so shadows, blurs and menus above it paint over it as on screen.
      const native=await renderVisibleDomBitmap(region,{surfacePicture:element=>pictures.get(element),onOmission:omission=>{omissions.push(omission);sources.push({kind:'omitted',...omission})}})
      try { context.drawImage(native,0,0,region.width,region.height) } finally { native.close() }
    }
    deps.check()
    if(window.devicePixelRatio!==scale)throw new CaptureChanged("Capture changed; select the region again. Your draft is unchanged.")
    let blob: Blob
    if(directBlob && protectedCaptureRects().length===0) {
      blob=directBlob
    } else {
      if(directBlob && complete) {
        const picture=pictures.get(complete.element)!,{bounds}=complete.surface
        context.fillStyle=getComputedStyle(complete.element).backgroundColor;context.fillRect(0,0,region.width,region.height)
        if(picture.bitmap) context.drawImage(picture.bitmap,bounds.x+picture.x-region.x,bounds.y+picture.y-region.y,picture.width,picture.height)
      }
      // Stream/native-App pixels must never overwrite host protection masks. Keep
      // both pre-await and current masks when a protected panel moves mid-capture.
      paintProtection(context, region, [...masks, ...protectedCaptureRects()])
      blob=await canvasBlob(canvas)
    }
    deps.check()
    for(const check of recheckSurfaces)check()
    if(blob.size>4*1024*1024)throw new Error("Selected image exceeds attachment capture limit")
    const provenance={capture_id:captureId,captured_at_ms:timestamp,sources}
    let rawLabels=""
    for(let i=1;i<sources.length;i++){
      const value=sources[i] as {kind?: string;view_id?: string;surface?: {kind?:string;view_id?:string;session_id?:string;tab_id?:string}}
      const surface=value.surface??value
      const id=surface.view_id??("session_id" in surface?surface.session_id:undefined)??("tab_id" in surface?surface.tab_id:undefined)
      const part=(surface.kind&&id?`${surface.kind}-${id}`:surface.kind||id||"").replace(/[^a-zA-Z0-9-]/g,"-")
      rawLabels=i===1?part:`${rawLabels}-${part}`
    }
    const labels=rawLabels.slice(0,120)||"web-native"
    return {file:new File([blob],`chariox-${labels}-${timestamp}.png`,{type:"image/png"}),
      sourceUrl:`chariox-terminal://screenshot/${captureId}?source=${encodeURIComponent(JSON.stringify(provenance))}`,provenance,omissions}
  } finally { closeBitmaps() }
}
