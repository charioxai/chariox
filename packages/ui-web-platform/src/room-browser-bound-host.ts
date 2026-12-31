// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { type KernelId, type RoomBrowserBinding } from "@chariox/terminal-domain"
import { getSliceDisplayEndpointRequest } from "@chariox/terminal-domain/slices"
import { getRoomEnvironmentSliceRequest, parseRoomEnvironmentSliceResponse } from "@chariox/kernel-transport/room-environment-requests"
import { RoomBrowserPage, RoomBrowserControl } from "@chariox/kernel-transport/room-browser-page"
import type { BrowserRoomDisplayEndpoint, BrowserRoomDisplaySession, BrowserRoomDisplaySessionState } from "@chariox/kernel-transport/browser-room-display-client"
import type { browserKernelLinks } from "./browser-kernel-links.js"
import {controlReconnectDelayMs,controlReconnectCeilingMs} from "./browser-kernel-link.js"

export type BoundRoomBrowserContext = { readonly roomId: string; readonly attachment: () => string | null }
export type BoundRoomBrowser = {
  readonly page: Promise<RoomBrowserPage>
  display(canvas: HTMLCanvasElement, onState: (state: BrowserRoomDisplaySessionState) => void, onFrame: (size: {width:number;height:number}) => void): Promise<BrowserRoomDisplaySession>
  close(): Promise<void>
}

/** Uses the same home link, native viewer identity and FullTerminal attachment as the Room. */
export function openBoundRoomBrowser(links: Pick<ReturnType<typeof browserKernelLinks>, "open" | "display">, kernelId: KernelId, binding: RoomBrowserBinding, tabId: string, context: BoundRoomBrowserContext, control=new RoomBrowserControl()): BoundRoomBrowser {
  if (binding.session_id !== context.roomId) throw Error("The card belongs to another Room")
  const link = links.open(kernelId)
  let closed = false,controller:RoomBrowserPage|undefined,closing:Promise<void>|undefined
  const displays = new Set<BrowserRoomDisplaySession>()
  const preparing=new Set<Promise<BrowserRoomDisplaySession>>()
  const page = link.client.then(client => controller=new RoomBrowserPage(client, binding, tabId, context.roomId, () => !closed,control))
  const retryCleanup=(delayMs:number)=>new Promise<void>(resolve=>{
    let settled=false,off=()=>{}
    const ready=()=>{if(settled)return;settled=true;clearTimeout(timer);off();resolve()}
    const timer=setTimeout(ready,delayMs)
    off=link.onStatus(state=>{if(state.state==="ready")ready()})
    if(settled)off()
  })
  return {
    page,
    display(canvas, onState, onFrame) {
      if(closed)return Promise.reject(Error("The Room browser view closed"))
      const opening=(async()=>{
      const [client, controller] = await Promise.all([link.client, page])
      // Display admission is read-only. Only an explicit person action may activate this Tab.
      const environment = await controller.read()
      if(environment.focused_tab_id!==tabId)throw Error("Show this Room Tab before opening its display")
      const slice = parseRoomEnvironmentSliceResponse(await client.send(getRoomEnvironmentSliceRequest(binding.session_id, client.localDaemonProtocolVersion)), binding.session_id)
      const attachmentId = context.attachment()
      if (!slice || !attachmentId) throw Error("The Room's browser attachment is not ready")
      const viewer = await links.display.binding(kernelId)
      const response = await client.send<{SliceDisplayEndpoint:{endpoint:{slice_id:string;url:string;stream_protocol:string;stream_id:string;peer_public_key:string;shared_display?:BrowserRoomDisplayEndpoint["sharedDisplay"]}}}>(getSliceDisplayEndpointRequest(slice, {sessionId:binding.session_id,attachmentId,viewerPublicKey:viewer.viewerPublicKey,sharedDisplay:{codecs:["avc1.420033","vp8"],bitrate:8_000_000,device_scale_factor:canvas.ownerDocument.defaultView!.devicePixelRatio>=2?2:1}}))
      const endpoint = response.SliceDisplayEndpoint?.endpoint
      if (!endpoint || endpoint.slice_id !== slice || !endpoint.shared_display || endpoint.stream_protocol !== "CXD1" || !endpoint.stream_id || !endpoint.peer_public_key || new URL(endpoint.url).protocol !== "wss:") throw Error("The Room returned no admitted shared browser display")
      try {
        const current = await controller.read()
        if (closed || context.attachment() !== attachmentId || current.focused_tab_id !== tabId || JSON.stringify(controller.frame(current)) !== JSON.stringify(controller.frame(environment))) throw Error("The Room display binding changed while opening")
        const display = links.display.connect({canvas,endpoint:{url:endpoint.url,streamProtocol:"CXD1",streamId:endpoint.stream_id,peerPublicKey:endpoint.peer_public_key,sharedDisplay:endpoint.shared_display},sharedClient:()=>link.client,onState,onFrame},kernelId)
        displays.add(display)
        return {close:async()=>{await display.close();displays.delete(display)}}
      } catch(error) {
        // This opaque subscription is a Room display, so the existing display-control adapter retires it in its own scope.
        try { await client.send({KernelBrowser:{command:{op:"unsubscribe",subscription_id:endpoint.shared_display.subscription_id,generation:endpoint.shared_display.generation}}}) }
        catch(cleanup){throw new AggregateError([error,cleanup],"The Room display could not open or release its prepared subscription")}
        throw error
      }

      })()
      preparing.add(opening)
      void opening.then(()=>preparing.delete(opening),()=>preparing.delete(opening))
      return opening
    },
    close:()=>closing??=(async()=>{
      closed = true
      // A late endpoint is retired by its preparation before this control link can close.
      await Promise.allSettled([...preparing])
      // The view, its link and its shared-control entry outlive an unmounted component until its control settles.
      // A page not constructed yet cannot have acquired control; closing its link cancels preparation normally.
      const retiring=controller
      let delay=controlReconnectDelayMs
      for(;;){
        try{await retiring?.release();await Promise.all([...displays].map(display=>display.close()));break}
        catch(error){console.error("Room browser cleanup pending; retaining its control link for retry",error)}
        await retryCleanup(delay)
        delay=Math.min(controlReconnectCeilingMs,delay*2)
      }
      displays.clear();await link.close()
    })(),
  }
}

/** All bound views on this page share their Room control lifetime, including crop to full-tab transfer. */
export function boundRoomBrowserHost(links:Pick<ReturnType<typeof browserKernelLinks>,"open"|"display">) {
  const controls=new Map<string,{control:RoomBrowserControl;views:number}>()
  return (kernelId:KernelId,binding:RoomBrowserBinding,tabId:string,context:BoundRoomBrowserContext):BoundRoomBrowser=>{
    if(binding.session_id!==context.roomId)throw Error("The card belongs to another Room")
    const key=JSON.stringify([kernelId,binding.session_id,binding.environment_id])
    const shared=controls.get(key)??{control:new RoomBrowserControl(),views:0}
    shared.views++;controls.set(key,shared)
    const held=openBoundRoomBrowser(links,kernelId,binding,tabId,context,shared.control)
    let closing:Promise<void>|undefined
    return {...held,close:()=>closing??=held.close().finally(()=>{if(!--shared.views)controls.delete(key)})}
  }
}
