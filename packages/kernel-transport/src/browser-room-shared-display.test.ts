// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
// shared presenter placement, not another Room input/decoder path.
import test from "node:test"
import assert from "node:assert/strict"
import { connectRoomSharedDisplay } from "./browser-room-shared-display.js"
import type { RoomSharedDisplayBinding } from "./room-display-types.js"
const binding:RoomSharedDisplayBinding={generation:1,subscription_id:"room-display-old",codec:"avc1.420033",bitrate:8000000,device_scale_factor:2,source:{kind:"desktop",surface_id:"slice:one",generation:"desktop-one",width:1920,height:1080}}
const settle=async(check:()=>boolean)=>{for(let i=0;i<100&&!check();i++)await new Promise(resolve=>setTimeout(resolve,2));assert(check())}
for(const protocol of [525,535])test(`Room protocol${protocol} uses the home-admitted binding and pins its worker on the existing shared relay subscription`,async()=>{
 const requests:any[]=[],registrations:any[]=[],states:any[]=[],frames:any[]=[],listeners=new Set<(event:any)=>void>(),attachments:any[]=[]
 const timings:any[]=[]
 let retired=0,closed=0
 let resumedRegistration=0,activated=0
 const client={localDaemonProtocolVersion:protocol,...(protocol>=535?{resumeBrowserDisplay:async(id:string,generation:number)=>{assert.equal(id,binding.subscription_id);resumedRegistration++;return {binding:{...binding,subscription_id:"room-display-new",resumed:true},release:async()=>{retired++},activate:async()=>{activated++}}}}:{}),send:async<T>(request:any):Promise<T>=>{requests.push(request);return {KernelBrowser:{result:{...binding,subscription_id:"room-display-new",resumed:true}}} as T},onKernelEvent:(fn:(event:any)=>void)=>{listeners.add(fn);return()=>listeners.delete(fn)},registerBrowserDisplay:async(...args:any[])=>{registrations.push(args);return async()=>{retired++;if(retired===1)await new Promise(()=>{})}}}
 const canvas={dataset:{},dispatchEvent:(event:CustomEvent)=>{timings.push(event.detail);return true},ownerDocument:{location:{href:"https://app.example/"}}} as unknown as HTMLCanvasElement
 const load=async()=>({attachBrowserDisplay:async(_canvas:any,transport:any,target:any,options:any)=>{
  attachments.push({transport,target,options})
  options.onTiming?.("client_decode",performance.timeOrigin+performance.now(),{sequence:1,decodedAt:1,committedAt:2,writtenAt:1.5,mediaTimestamp:35,private_payload:"must-not-project"})
  const resumed=!!options.resumeHint
  const reply=await transport.request({KernelBrowser:{command:resumed?{op:"display_resume",subscription_id:options.resumeHint.subscription_id,generation:1}:{op:"computer",command:{op:"display_subscribe"}}}})
  const current=reply.KernelBrowser.result
  await transport.subscribeDisplay(current)
  return {error:null,start(){options.onPresented({width:1920,height:1080,sequence:1,subscription_id:current.subscription_id,kind:"video"})},async close(settings?:{preserveFrame?:boolean}){
   closed++
   options.onResumeHint(settings?.preserveFrame?{subscription_id:current.subscription_id,generation:1,targetKey:JSON.stringify([binding.source.surface_id,binding.source.generation]),desktop:true,device_scale_factor:2,expiresAt:performance.now()+5000}:null)
   await transport.request({KernelBrowser:{command:{op:settings?.preserveFrame?"display_suspend":"unsubscribe",subscription_id:current.subscription_id,generation:1}}})
   await transport.unsubscribeDisplay()
  }}
 }})
 const session=connectRoomSharedDisplay({endpoint:{url:"wss://relay.example/",streamProtocol:"CXD1",streamId:binding.subscription_id,peerPublicKey:"worker-key",sharedDisplay:binding},sharedClient:async()=>client,canvas,onState:state=>states.push(state),onFrame:frame=>frames.push(frame)},load)
 try{
  await settle(()=>frames.length===1)
  assert.equal(requests.length,0,"the existing admitted stream is used without a replacement open")
  assert.equal(registrations[0][2].peerPublicKey,"worker-key");assert.equal(registrations[0][2].requireResumeAfterDisconnect,true)
  for(const listener of listeners)listener({event:"display_transport_lost",message:"closed"})
  await settle(()=>frames.length===2)
  assert.equal(attachments[1].options.resumeHint.subscription_id,binding.subscription_id)
  if(protocol>=535){assert.equal(resumedRegistration,1);assert.equal(activated,1);assert.equal(registrations.length,1)}else assert.equal(registrations[1][0],"room-display-new")
  assert.deepEqual(requests.map(request=>request.KernelBrowser.command.op),protocol>=535?[]:["display_resume"])
  assert.equal(timings.length,2,"Room must expose the previously missing decode/presenter phase")
  assert.equal(timings[0].stage,"client_decode");assert.equal(timings[0].sequence,1);assert.equal(timings[0].private_payload,undefined);assert.equal(timings[0].writtenAt,1.5);assert.equal(timings[0].mediaTimestamp,35)
  assert(states.every(state=>state.retry==="none"),"Room resumption never asks the View coordinator for a replacement endpoint")
 }finally{await session.close()}
 assert.equal(closed,2);assert.equal(listeners.size,0)
})
test("an older kernel refuses Room carry before loading a decoder",async()=>{
 const states:any[]=[];let loads=0
 const session=connectRoomSharedDisplay({endpoint:{url:"wss://relay.example/",streamProtocol:"CXD1",streamId:binding.subscription_id,peerPublicKey:"worker-key",sharedDisplay:binding},sharedClient:async()=>({localDaemonProtocolVersion:524,send:async<T>()=>({}) as T}),canvas:{} as HTMLCanvasElement,onState:state=>states.push(state)},async()=>{loads++;throw Error("unexpected presenter")})
 await settle(()=>states.some(state=>state.status==="error"));await session.close()
 assert.equal(loads,0);assert.match(states.find(state=>state.status==="error").message,/525/);assert.equal(states.find(state=>state.status==="error").retry,"none","an unsupported protocol is not transient startup")
})
// Review c#368 @253754c84 P2: a resume refused (or timed out) after the first frame must not leave the Room on
// "Reconnecting screen…" for good: the View coordinator is asked for a fresh kernel-admitted endpoint (its store retries with backoff).
test("a Room display that cannot resume asks for a fresh endpoint",async()=>{
 const states:any[]=[],frames:any[]=[],listeners=new Set<(event:any)=>void>()
 const client={localDaemonProtocolVersion:525,send:async<T>():Promise<T>=>{throw Error("kernel request timed out")},onKernelEvent:(fn:(event:any)=>void)=>{listeners.add(fn);return()=>listeners.delete(fn)},registerBrowserDisplay:async()=>async()=>{}}
 const canvas={dataset:{},ownerDocument:{location:{href:"https://app.example/"}}} as unknown as HTMLCanvasElement
 const load=async()=>({attachBrowserDisplay:async(_canvas:any,transport:any,_target:any,options:any)=>{
  const reply=await transport.request({KernelBrowser:{command:options.resumeHint?{op:"display_resume",subscription_id:options.resumeHint.subscription_id,generation:1}:{op:"computer",command:{op:"display_subscribe"}}}})
  const current=reply.KernelBrowser.result
  return {error:null,start(){options.onPresented({width:1920,height:1080,sequence:1,subscription_id:current.subscription_id,kind:"video"})},async close(settings?:{preserveFrame?:boolean}){
   options.onResumeHint(settings?.preserveFrame?{subscription_id:current.subscription_id,generation:1,targetKey:"k",desktop:true,device_scale_factor:2,expiresAt:performance.now()+5000}:null)}}
 }})
 const session=connectRoomSharedDisplay({endpoint:{url:"wss://relay.example/",streamProtocol:"CXD1",streamId:binding.subscription_id,peerPublicKey:"worker-key",sharedDisplay:binding},sharedClient:async()=>client,canvas,onState:state=>states.push(state),onFrame:frame=>frames.push(frame)},load)
 try{
  await settle(()=>frames.length===1)
  for(const listener of listeners)listener({event:"display_transport_lost",message:"closed"})
  await settle(()=>states.some(state=>state.retry==="fresh_endpoint"))
  assert.equal(states.at(-1).status,"disconnected")
 }finally{await session.close()}
})

for (const seam of ["client", "presenter"] as const) test(`close during ${seam} startup leaves no listener or timer`, async () => {
 let resolveClient!: (value:any)=>void, resolvePresenter!: (value:any)=>void
 const pendingClient = new Promise<any>(resolve=>{resolveClient=resolve})
 const pendingPresenter = new Promise<any>(resolve=>{resolvePresenter=resolve})
 const listeners = new Set<unknown>(), timers = new Set<ReturnType<typeof setInterval>>()
 const states:any[]=[];let attachments=0,starts=0,closes=0
 const client={localDaemonProtocolVersion:525,send:async<T>()=>({} as T),onKernelEvent:(fn:unknown)=>{listeners.add(fn);return()=>listeners.delete(fn)},registerBrowserDisplay:async()=>async()=>{}}
 const originalSet=globalThis.setInterval,originalClear=globalThis.clearInterval
 globalThis.setInterval=((...args:Parameters<typeof setInterval>)=>{const timer=originalSet(...args);timers.add(timer);return timer}) as typeof setInterval
 globalThis.clearInterval=((timer:ReturnType<typeof setInterval>)=>{timers.delete(timer);originalClear(timer)}) as typeof clearInterval
 const session=connectRoomSharedDisplay({endpoint:{url:"wss://relay.example/",streamProtocol:"CXD1",streamId:binding.subscription_id,peerPublicKey:"worker-key",sharedDisplay:binding},sharedClient:()=>pendingClient,canvas:{ownerDocument:{location:{href:"https://app.example/"}}} as HTMLCanvasElement,onState:state=>states.push(state)},async()=>({attachBrowserDisplay:async()=>{attachments++;return pendingPresenter}}))
 try {
  if(seam==="presenter"){resolveClient(client);await settle(()=>attachments===1)}
  const closing=session.close()
  resolveClient(client)
  resolvePresenter({error:null,start(){starts++},async close(){closes++}})
  await closing
  assert.equal(listeners.size,0,"no listener installed after close")
  assert.equal(timers.size,0,"no health timer installed after close")
  assert.equal(starts,0,"no display started after close")
  assert.equal(attachments,seam==="client"?0:1)
  assert.equal(closes,seam==="client"?0:1,"a late presenter is retired exactly once")
  assert.equal(states.at(-1).status,"closed")
 } finally {
  await session.close();for(const timer of timers)originalClear(timer)
  globalThis.setInterval=originalSet;globalThis.clearInterval=originalClear
 }
})

for(const seam of ["module","registration"])test(`temporary Room presenter ${seam} startup failure requests a fresh endpoint`,async()=>{
 const states:any[]=[],requests:unknown[]=[],listeners=new Set<unknown>()
 const client={localDaemonProtocolVersion:1020,send:async<T>(request:unknown)=>{requests.push(request);return{} as T},onKernelEvent:(fn:unknown)=>{listeners.add(fn);return()=>listeners.delete(fn)},registerBrowserDisplay:async()=>{throw Error("registration temporarily unavailable")}}
 const load=async()=>{if(seam==="module")throw Error("presenter module temporarily unavailable");return{attachBrowserDisplay:async(_canvas:unknown,transport:any)=>{await transport.subscribeDisplay({subscription_id:binding.subscription_id,generation:1});throw Error("registration unexpectedly succeeded")}}}
 const session=connectRoomSharedDisplay({endpoint:{url:"wss://relay.example/",streamProtocol:"CXD1",streamId:binding.subscription_id,peerPublicKey:"worker-key",sharedDisplay:binding},sharedClient:async()=>client,canvas:{ownerDocument:{location:{href:"https://app.example/"}}} as HTMLCanvasElement,onState:state=>states.push(state)},load)
 try{await settle(()=>states.some(state=>state.status==="error"));assert.equal(states.at(-1).retry,"fresh_endpoint")}finally{await session.close()}
 assert.deepEqual(requests,[{KernelBrowser:{command:{op:"unsubscribe",subscription_id:binding.subscription_id,generation:binding.generation}}}],"the exact admitted endpoint is retired once, even without a presenter")
 assert.equal(listeners.size,0)
})

test("closing while the presenter module is pending retires only its admitted endpoint before late resolution",async()=>{
 const requests:unknown[]=[],states:any[]=[]
 let resolveModule!:(module:any)=>void,loads=0,attachments=0
 const module=new Promise<any>(resolve=>{resolveModule=resolve})
 const client={localDaemonProtocolVersion:1020,send:async<T>(request:unknown)=>{requests.push(request);return{} as T},onKernelEvent:()=>()=>{},registerBrowserDisplay:async()=>async()=>{}}
 const session=connectRoomSharedDisplay({endpoint:{url:"wss://relay.example/",streamProtocol:"CXD1",streamId:binding.subscription_id,peerPublicKey:"worker-key",sharedDisplay:binding},sharedClient:async()=>client,canvas:{} as HTMLCanvasElement,onState:state=>states.push(state)},()=>{loads++;return module})
 await settle(()=>loads===1);const closing=session.close();await settle(()=>requests.length===1)
 resolveModule({attachBrowserDisplay:async()=>{attachments++;throw Error("closed view must not attach")}})
 await closing;await session.close()
 assert.equal(attachments,0);assert.deepEqual(requests,[{KernelBrowser:{command:{op:"unsubscribe",subscription_id:binding.subscription_id,generation:binding.generation}}}])
 assert.equal(states.at(-1).status,"closed")
})
