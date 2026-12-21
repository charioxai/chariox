// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
// ephemeral numeric phase diagnostics, never pixels or identities.
const stages=new Set(["client_receive","client_frame_bytes","client_region_present","client_region_present_unmatched","client_decode","client_present","client_present_total","client_event_wait","client_recover_request","client_present_drop","frame_credit_round_trip"])
export function roomDisplayTiming(canvas:HTMLCanvasElement,stage:string,started:number,metadata?:Record<string,unknown>):void {
 emitDisplayTiming(canvas,"chariox:room-display-timing",stage,started,metadata)
}
export function browserDisplayTiming(canvas:HTMLCanvasElement,stage:string,started:number,metadata?:Record<string,unknown>):void {
 emitDisplayTiming(canvas,"chariox:browser-display-timing",stage,started,metadata)
}
function emitDisplayTiming(canvas:HTMLCanvasElement,event:string,stage:string,started:number,metadata?:Record<string,unknown>):void {
 if(!stages.has(stage)||!Number.isFinite(started))return
 const ended=performance.timeOrigin+performance.now()
 const detail:Record<string,string|number>={stage,started_ms:started,ended_ms:ended,duration_ms:Math.max(0,ended-started)}
 for(const key of ["stream","encodedBytes","bootstrap","sequence","receivedAt","decodeSubmittedAt","decodedAt","writtenAt","committedAt","expectedDisplayAt","mediaTimestamp","presentedFrames"]){const value=metadata?.[key];if(typeof value==="number"&&Number.isFinite(value))detail[key]=value}
 // opaque-region drivers are detached trusted canvases.
 // Their numeric diagnostics cannot bubble to the app document on their own.
 const detached=canvas.isConnected===false&&typeof canvas.ownerDocument?.dispatchEvent==='function'
 if(detached)detail.detached=1
 const EventCtor=canvas.ownerDocument?.defaultView?.CustomEvent??globalThis.CustomEvent
 if(typeof EventCtor!=='function')return
 ;(detached?canvas.ownerDocument:canvas).dispatchEvent?.(new EventCtor(event,{bubbles:true,detail}))
}
