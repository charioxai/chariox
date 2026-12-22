import { createHash, randomUUID } from "node:crypto"
import { mkdtemp, writeFile, rm } from "node:fs/promises"
import os from "node:os"
import path from "node:path"
import { captureVisibleRegionRequest, visibleRegionCaptureMinimumProtocolVersion, type ScreenshotSurface, type VisibleRegionCapture } from "@chariox/kernel-client/ipc-requests"
import { sendWithProtocolMinimum } from "./protocol-minimum-diagnostic.js"

function isPlainRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value)
}

function ownRecord(value: unknown, key: string): Record<string, unknown> | undefined {
  if (!isPlainRecord(value) || !Object.hasOwn(value, key)) return undefined
  const child = value[key]
  return isPlainRecord(child) ? child : undefined
}

/** Terminal coordinate equivalent: desktop pixels, no inferred terminal-to-video
 * scale. Existing intake stores the verified PNG through StoreTransferredFile. */
export async function withRegionScreenshot(input: {
  args: string[]; sessionId: string; attachmentId: string
  send<T>(request: unknown): Promise<T>; check(): void
  attach(file: {path: string; filename: string; mime: string; kind: "image"}): Promise<void>
}): Promise<void> {
  const [kind, ...rest] = input.args
  const id = kind === "room" ? input.sessionId : rest.shift()
  if(!id?.trim() || !["room","tab"].includes(kind??"") || rest.length!==4 || !rest.every(n=>/^\d+$/.test(n)))throw new Error("usage: /attach region room | tab <id> <x> <y> <width> <height>")
  const [x,y,width,height]=rest.map(Number)
  if(![x,y,width,height].every(Number.isSafeInteger) || width!<=0 || height!<=0)throw new Error("Invalid capture coordinates")
  let surface: ScreenshotSurface, frameWidth: number, frameHeight: number
  input.check()
  if(kind === "room") {
    const state=await input.send<unknown>({GetRoomEnvironmentState:{session_id:id}})
    const environment=ownRecord(ownRecord(state,"RoomEnvironmentState"),"environment")
    const viewport=ownRecord(environment,"viewport")
    const runtimeGen=environment && Object.hasOwn(environment,"runtime_generation") ? environment.runtime_generation : undefined
    const revision=viewport && Object.hasOwn(viewport,"revision") ? viewport.revision : undefined
    const deskW=viewport && Object.hasOwn(viewport,"desktop_pixel_width") ? viewport.desktop_pixel_width : undefined
    const deskH=viewport && Object.hasOwn(viewport,"desktop_pixel_height") ? viewport.desktop_pixel_height : undefined
    if(
      !environment || !viewport
      || typeof runtimeGen!=="number" || !Number.isSafeInteger(runtimeGen)
      || typeof revision!=="number" || !Number.isSafeInteger(revision)
      || typeof deskW!=="number" || !Number.isSafeInteger(deskW) || deskW<=0
      || typeof deskH!=="number" || !Number.isSafeInteger(deskH) || deskH<=0
    )throw new Error("Room environment is unavailable")
    surface={kind:"room",session_id:id,attachment_id:input.attachmentId,runtime_generation:runtimeGen,viewport_revision:revision}
    frameWidth=deskW;frameHeight=deskH
  } else {
    const response=await input.send<unknown>({KernelBrowser:{command:{op:"state"}}})
    const state=ownRecord(ownRecord(response,"KernelBrowser"),"result")
    const generation=state && Object.hasOwn(state,"generation") ? state.generation : undefined
    if(!state || typeof generation!=="number" || !Number.isSafeInteger(generation))throw new Error("Kernel browser is unavailable")
    const tabId = id
    surface={kind:"kernel_browser",tab_id:id,generation}
    // Display negotiation keeps a per-tab DPR even after the viewer closes.
    // The existing protected screenshot seam reports that tab's native pixels;
    // state.viewport describes CSS layout and cannot size a region attachment.
    const observed=await input.send<unknown>({KernelBrowser:{command:{op:"screenshot",tab_id:tabId,generation}}})
    const frame=ownRecord(ownRecord(observed,"KernelBrowser"),"result")
    const fw=frame && Object.hasOwn(frame,"width") ? frame.width : undefined
    const fh=frame && Object.hasOwn(frame,"height") ? frame.height : undefined
    if(!frame || frame.tab_id!==tabId || frame.generation!==generation
      || typeof fw!=="number" || typeof fh!=="number"
      || !Number.isSafeInteger(fw) || !Number.isSafeInteger(fh)
      || fw<=0 || fh<=0 || fw*fh>16*1024*1024)throw new Error("Native capture geometry is unavailable")
    frameWidth=fw;frameHeight=fh
  }
  const captureId=randomUUID()
  const response=await sendWithProtocolMinimum<unknown>(input.send,captureVisibleRegionRequest(captureId,surface,{x:x!,y:y!,width:width!,height:height!,viewport_width:frameWidth,viewport_height:frameHeight,frame_width:frameWidth,frame_height:frameHeight}),{capability:"Visible region capture",requestVariant:"CaptureVisibleRegion",minimumProtocolVersion:visibleRegionCaptureMinimumProtocolVersion})
  const captureRecord=ownRecord(ownRecord(response,"VisibleRegionCaptured"),"capture")
  const captureSurface=ownRecord(captureRecord,"surface")
  const dataBase64=captureRecord && Object.hasOwn(captureRecord,"data_base64") ? captureRecord.data_base64 : undefined
  const capturedAtMs=captureRecord && Object.hasOwn(captureRecord,"captured_at_ms") ? captureRecord.captured_at_ms : undefined
  if(
    !captureRecord || !captureSurface
    || captureRecord.capture_id!==captureId || captureRecord.media_type!=="image/png"
    || typeof dataBase64!=="string" || dataBase64.length>6*1024*1024
    || typeof capturedAtMs!=="number" || !Number.isSafeInteger(capturedAtMs) || capturedAtMs<0
    || !Object.entries(surface).every(([key,value])=>Object.hasOwn(captureSurface,key) && captureSurface[key]===value)
  )throw new Error("Capture identity mismatch")
  const capture=captureRecord as unknown as VisibleRegionCapture
  const bytes=Buffer.from(dataBase64,"base64")
  if(bytes.length<24 || bytes.subarray(0,8).toString("hex")!=="89504e470d0a1a0a" || bytes.readUInt32BE(16)!==capture.width || bytes.readUInt32BE(20)!==capture.height || capture.width!==width || capture.height!==height || createHash("sha256").update(bytes).digest("hex")!==capture.sha256)throw new Error("Capture digest mismatch")
  input.check()
  const root=await mkdtemp(path.join(os.tmpdir(),"chariox-region-capture-"))
  try {
    const filename=`chariox-${kind}-${id.replace(/[^a-zA-Z0-9-]/g,"-").slice(0,64)}-${capturedAtMs}.png`
    const file=path.join(root,filename)
    await writeFile(file,bytes,{mode:0o600})
    input.check()
    await input.attach({path:file,filename,mime:"image/png",kind:"image"})
  } finally { await rm(root,{recursive:true,force:true}) }
}
