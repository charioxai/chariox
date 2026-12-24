// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { connectRoomSharedDisplay } from "@chariox/kernel-transport/browser-room-shared-display"
import { openBoundRoomBrowser } from "./room-browser-bound-host.js"

function fixture() {
  let attachment="attachment",revision=1,focus="tab"
  const environment=()=>({session_id:"room",environment_id:"environment",runtime_generation:revision,lifecycle:"ready",health:[],viewport:{css_width:1280,css_height:800,device_scale_factor:1,desktop_pixel_width:1280,desktop_pixel_height:800,revision:1,last_actor_id:null},actors:[],tabs:[{tab_id:"tab",url:"https://example.test",title:"Page",document_revision:2,focused:true}],focused_tab_id:focus,actions:[],input_ownership:[],event_cursor:1})
  const requests:Record<string,unknown>[]=[],connections:unknown[]=[]
  let closes=0,changeAttachmentOnEndpoint=false,endpointGate:Promise<void>|null=null,releaseEndpoint=()=>{},cleanupBeforeClose=false
  const client={localDaemonProtocolVersion:1020,async send<T>(value:unknown):Promise<T>{
    const r=value as Record<string,unknown>;requests.push(r)
    if(r.GetRoomEnvironmentState)return {RoomEnvironmentState:{environment:environment()}} as T
    if(r.SubmitRoomEnvironmentBrowserAction)throw Error("input_takeover_required: BrowserTab ownership is required")
    if(r.GetRoomEnvironmentSlice)return {RoomEnvironmentSlice:{binding:{session_id:"room",slice_id:"slice"}}} as T
    if(r.KernelBrowser){cleanupBeforeClose=closes===0;return {} as T}
    if(r.GetSliceDisplayEndpoint){await endpointGate;if(changeAttachmentOnEndpoint)attachment="replacement";return {SliceDisplayEndpoint:{endpoint:{slice_id:"slice",url:"wss://relay.example.test/display",stream_protocol:"CXD1",stream_id:"stream",peer_public_key:"worker-key",shared_display:{generation:3,subscription_id:"stream",codec:"h264",bitrate:8000000,device_scale_factor:1,source:{kind:"desktop",surface_id:"desktop",generation:"3",width:1280,height:800}}}}} as T}
    throw Error("Unexpected request")
  }}
  const links={open:()=>({client:Promise.resolve(client),close:async()=>{closes++}}),display:{binding:async()=>({viewerPublicKey:"viewer-key"}),connect:(options:unknown)=>{connections.push(options);return{close:async()=>{}}}}}
  const open=()=>openBoundRoomBrowser(links as never,"kernel" as never,{session_id:"room",environment_id:"environment"},"tab",{roomId:"room",attachment:()=>attachment})
  return {links,requests,connections,open,set focus(value:string){focus=value},holdEndpoint:()=>{endpointGate=new Promise(resolve=>{releaseEndpoint=resolve})},releaseEndpoint:()=>releaseEndpoint(),get cleanupBeforeClose(){return cleanupBeforeClose},set changeAttachmentOnEndpoint(value:boolean){changeAttachmentOnEndpoint=value},set attachment(v:string){attachment=v},set revision(v:number){revision=v},get closes(){return closes}}
}
const canvas={ownerDocument:{defaultView:{devicePixelRatio:2}}} as HTMLCanvasElement

test("bound display uses the Room attachment and the same native viewer identity, never KernelBrowser",async()=>{
  const f=fixture(),held=f.open();await held.display(canvas,()=>{},()=>{})
  const request=f.requests.find(r=>r.GetSliceDisplayEndpoint)!.GetSliceDisplayEndpoint as Record<string,unknown>
  assert.equal(request.session_id,"room");assert.equal(request.attachment_id,"attachment");assert.equal(request.slice_ref,"slice");assert.equal(request.viewer_public_key,"viewer-key")
  assert.deepEqual(request.shared_display,{codecs:["avc1.420033","vp8"],bitrate:8000000,device_scale_factor:2})
  assert.equal(f.connections.length,1);assert(f.requests.every(r=>!r.KernelBrowser));await held.close();assert.equal(f.closes,1)
})

test("row 1536 (#423): bound display offers vp8 alongside H.264 and connects a VP8 slice display when H.264 is off",async()=>{
  const requests:Record<string,unknown>[]=[],connected:unknown[]=[]
  const client={localDaemonProtocolVersion:1020,async send<T>(value:unknown):Promise<T>{
    const r=value as Record<string,unknown>;requests.push(r)
    if(r.GetRoomEnvironmentState)return {RoomEnvironmentState:{environment:{session_id:"room",environment_id:"environment",runtime_generation:1,lifecycle:"ready",health:[],viewport:{css_width:1280,css_height:800,device_scale_factor:1,desktop_pixel_width:1280,desktop_pixel_height:800,revision:1,last_actor_id:null},actors:[],tabs:[{tab_id:"tab",url:"https://example.test",title:"Page",document_revision:2,focused:true}],focused_tab_id:"tab",actions:[],input_ownership:[],event_cursor:1}}} as T
    if(r.GetRoomEnvironmentSlice)return {RoomEnvironmentSlice:{binding:{session_id:"room",slice_id:"slice"}}} as T
    if(r.GetSliceDisplayEndpoint){
      const offered=(r.GetSliceDisplayEndpoint as {shared_display:{codecs:string[]}}).shared_display.codecs
      assert.deepEqual(offered,["avc1.420033","vp8"])
      // Home kernel strips H.264 when browser.h264 is false and admits vp8 from the slice.
      return {SliceDisplayEndpoint:{endpoint:{slice_id:"slice",url:"wss://relay.example.test/display",stream_protocol:"CXD1",stream_id:"stream-vp8",peer_public_key:"worker-key",shared_display:{generation:3,subscription_id:"stream-vp8",codec:"vp8",bitrate:8000000,device_scale_factor:1,source:{kind:"desktop",surface_id:"desktop",generation:"3",width:1280,height:800}}}}} as T
    }
    return {} as T
  }}
  const links={open:()=>({client:Promise.resolve(client),close:async()=>{}}),display:{binding:async()=>({viewerPublicKey:"viewer-key"}),connect:(options:unknown)=>{connected.push(options);return{close:async()=>{}}}}}
  const held=openBoundRoomBrowser(links as never,"kernel" as never,{session_id:"room",environment_id:"environment"},"tab",{roomId:"room",attachment:()=>"attachment"})
  await held.display(canvas,()=>{},()=>{})
  assert.equal(connected.length,1)
  assert.equal((connected[0] as {endpoint:{sharedDisplay:{codec:string}}}).endpoint.sharedDisplay.codec,"vp8")
  await held.close()
})
test("foreign Room is rejected before opening a kernel link",()=>{
  const f=fixture();assert.throws(()=>openBoundRoomBrowser(f.links as never,"kernel" as never,{session_id:"foreign",environment_id:"environment"},"tab",{roomId:"room",attachment:()=>"attachment"}),/another Room/);assert.equal(f.requests.length,0)
})
test("closing during preparation never activates the Room Tab or starts a display",async()=>{
  const f=fixture(),held=f.open();await held.close();await assert.rejects(()=>held.display(canvas,()=>{},()=>{}),/closed/)
  assert(!f.requests.some(r=>r.SubmitRoomEnvironmentBrowserAction||r.GetSliceDisplayEndpoint));assert.equal(f.connections.length,0)
})

test("an attachment change retires the prepared Room display before any renderer connects",async()=>{
  const f=fixture();f.changeAttachmentOnEndpoint=true;const held=f.open()
  await assert.rejects(()=>held.display(canvas,()=>{},()=>{}),/binding changed/)
  const cleanup=f.requests.find(r=>r.KernelBrowser)!.KernelBrowser as {command:unknown}
  assert.deepEqual(cleanup.command,{op:"unsubscribe",subscription_id:"stream",generation:3})
  assert.equal(f.connections.length,0);await held.close()
})

test("closing during endpoint recovery retains its control link until the late endpoint is retired",async()=>{
 const f=fixture();f.holdEndpoint();const held=f.open(),opening=held.display(canvas,()=>{},()=>{})
 void opening.catch(()=>{}) // The rejection is asserted below after the controlled endpoint settles.
 for(let i=0;i<50&&!f.requests.some(r=>r.GetSliceDisplayEndpoint);i++)await new Promise(resolve=>setTimeout(resolve,0))
 assert(f.requests.some(r=>r.GetSliceDisplayEndpoint))
 const closing=held.close();await new Promise(resolve=>setTimeout(resolve,0));const earlyCloses=f.closes
 f.releaseEndpoint();await assert.rejects(()=>opening,/binding changed|closed/);await closing
 assert.equal(earlyCloses,0);assert.equal(f.cleanupBeforeClose,true);assert.equal(f.closes,1);assert.equal(f.connections.length,0)
})

// A passive reconnect must not cancel an agent action on the card's background Tab.
test("passive display mount and reopening never take BrowserTab control after agent focus changes",async()=>{
 const f=fixture(),held=f.open();await held.display(canvas,()=>{},()=>{});f.focus="agent-tab"
 await assert.rejects(()=>held.display(canvas,()=>{},()=>{}),/Show this Room Tab/)
 assert(!f.requests.some(r=>r.RequestRoomEnvironmentInputTakeover||r.SubmitRoomEnvironmentBrowserAction))
 assert.equal(f.connections.length,1);await held.close()
})

test("a real failed Room display startup retires the old endpoint once and leaves its replacement current",async t=>{
 const f=fixture(),requests=f.requests;let attempts=0
 const client={localDaemonProtocolVersion:1020,onKernelEvent:()=>()=>{},registerBrowserDisplay:async()=>async()=>{},async send<T>(request:unknown):Promise<T>{
   const r=request as Record<string,unknown>;requests.push(r)
   if(r.GetRoomEnvironmentState)return{RoomEnvironmentState:{environment:{session_id:"room",environment_id:"environment",runtime_generation:1,lifecycle:"ready",health:[],viewport:{css_width:1280,css_height:800,device_scale_factor:1,desktop_pixel_width:1280,desktop_pixel_height:800,revision:1,last_actor_id:null},actors:[],tabs:[{tab_id:"tab",url:"https://example.test",title:"Page",document_revision:2,focused:true}],focused_tab_id:"tab",actions:[],input_ownership:[],event_cursor:1}}} as T
   if(r.GetRoomEnvironmentSlice)return{RoomEnvironmentSlice:{binding:{session_id:"room",slice_id:"slice"}}} as T
   if(r.GetSliceDisplayEndpoint){const id=++attempts===1?"old":"replacement";return{SliceDisplayEndpoint:{endpoint:{slice_id:"slice",url:"wss://relay.example.test/display",stream_protocol:"CXD1",stream_id:id,peer_public_key:"worker-key",shared_display:{generation:3,subscription_id:id,codec:"h264",bitrate:8000000,device_scale_factor:1,source:{kind:"desktop",surface_id:"desktop",generation:"3",width:1280,height:800}}}}} as T}
   if(r.KernelBrowser)return{} as T
   throw Error("unexpected input or fallback")
 }}
 const streams:ReturnType<typeof connectRoomSharedDisplay>[]=[],states:{status:string;retry:string}[]=[]
 const links={open:()=>({client:Promise.resolve(client),close:async()=>{}}),display:{binding:async()=>({viewerPublicKey:"viewer-key"}),connect:(options:Parameters<typeof connectRoomSharedDisplay>[0])=>{const first=options.endpoint.streamId==="old";const stream=connectRoomSharedDisplay(options,async()=>{if(first)throw Error("module temporarily unavailable");return{attachBrowserDisplay:async(_canvas:unknown,transport:any)=>{await transport.request({KernelBrowser:{command:{op:"computer"}}});return{error:null,start(){},close:async()=>{await transport.request({KernelBrowser:{command:{op:"unsubscribe",subscription_id:"replacement",generation:3}}})}}}}});streams.push(stream);return stream}}}
 const view=openBoundRoomBrowser(links as never,"kernel" as never,{session_id:"room",environment_id:"environment"},"tab",{roomId:"room",attachment:()=>"attachment"})
 t.after(async()=>view.close())
 const first=await view.display(canvas,state=>states.push(state),()=>{})
 for(let i=0;i<100&&!states.some(state=>state.retry==="fresh_endpoint");i++)await new Promise(resolve=>setTimeout(resolve,2))
 assert(states.some(state=>state.retry==="fresh_endpoint"));await first.close()
 const second=await view.display(canvas,state=>states.push(state),()=>{});await new Promise(resolve=>setTimeout(resolve,0))
 const retired=()=>requests.filter(r=>r.KernelBrowser).map(r=>(r.KernelBrowser as {command:unknown}).command)
 assert.deepEqual(retired(),[{op:"unsubscribe",subscription_id:"old",generation:3}]);assert.equal(streams.length,2)
 await second.close();await view.close()
 assert.deepEqual(retired(),[{op:"unsubscribe",subscription_id:"old",generation:3},{op:"unsubscribe",subscription_id:"replacement",generation:3}])
})
