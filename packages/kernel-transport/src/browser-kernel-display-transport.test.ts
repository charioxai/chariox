// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
import assert from "node:assert/strict"
import test from "node:test"
import { BrowserKernelDisplayTransport } from "./browser-kernel-display-transport.js"
import { BrowserKernelDisplayEvents } from "./browser-kernel-display-events.js"
import { BrowserKernelRequestSender } from "./browser-kernel-request-sender.js"
import { BrowserKernelRequestCorrelation } from "./browser-kernel-request-correlation.js"
import { createRelayKeypair, decryptRelayPayload, encryptRelayPayloadWithKeypair } from "./relay-crypto.js"
import type { RelayEventFrame } from "./browser-kernel-transport.js"

const credit={KernelBrowser:{command:{op:"display_next",subscription_id:"host-display",generation:1,after_sequence:0}}}
async function fixture() {
 const kernel=await createRelayKeypair(),pending=new BrowserKernelRequestCorrelation(),seen:unknown[]=[],frames:any[]=[],errors:unknown[]=[]
 const registered=new Map<WebSocket,{publicKey:string;relayId:string}>(),events=new BrowserKernelDisplayEvents(e=>seen.push(e))
 let target={daemon_id:"kernel"},holdRegistration=false,holdUnsubscribe=false,pushFirst=false
 let sequence=0,heldRequests=0
 let current:WebSocket,hold=false,lastEvent:RelayEventFrame|undefined
 const reply=async(requestId:string,response:unknown,publicKey:string)=>{
  const encrypted=await encryptRelayPayloadWithKeypair(publicKey,kernel,JSON.stringify(response))
  const p=pending.take(requestId);if(p)p.resolve(JSON.parse(await decryptRelayPayload(p.relayPrivateKey!,encrypted)))
 }
 const receive=async(socket:WebSocket,f:any)=>{
  if(f.kind==="client_subscribe"){
   assert.equal(f.subscription_scope,"kernel_browser_display");assert.equal(f.session_id,"host-display");assert.equal(f.attachment_id,"1");assert.equal(f.resume_from_event_id,null)
   registered.set(socket,{publicKey:f.client_public_key,relayId:f.subscription_id});if(holdRegistration)return
   // PERF_AUDIT 4.2.3: a 540 kernel's pump may push its first frame right behind the registration response.
   const first=pushFirst&&{kind:"client_event",subscription_id:f.subscription_id,event_id:++sequence,encrypted_event:await encryptRelayPayloadWithKeypair(f.client_public_key,kernel,JSON.stringify({event:"kernel_browser_frame",subscription_id:"host-display",frame:{subscription_id:"host-display",sequence}}))}
   const replied=reply(f.request_id,{ok:true,display_attached:true},f.client_public_key)
   if(first)await transport.handle(first as RelayEventFrame,kernel.publicKeyBase64)
   await replied;return
  }
  if(f.kind==="client_unsubscribe"){
   if(holdUnsubscribe)return
   registered.delete(socket);await reply(f.request_id,{ok:true},f.client_public_key);return
  }
  const envelope=JSON.parse(await decryptRelayPayload(kernel.privateKey,f.encrypted_request)),c=envelope.request.KernelBrowser.command
  const route=registered.get(socket)
  if(!route||route.publicKey!==f.encrypted_request.sender_public_key){pending.take(f.request_id)!.reject(Error("display_subscription_required"));return}
  if(c.op==="display_ack"){if(hold)return;await reply(f.request_id,{KernelBrowser:{result:{acknowledged:true,push:"running"}}},route.publicKey);return}
  assert.equal(c.op,"display_next")
  if(hold){heldRequests++;return}
  lastEvent={kind:"client_event",subscription_id:route.relayId,event_id:++sequence,encrypted_event:await encryptRelayPayloadWithKeypair(route.publicKey,kernel,JSON.stringify({event:"kernel_browser_frame",subscription_id:"host-display",frame:{subscription_id:"host-display",sequence}}))}
  Object.defineProperty(lastEvent,Symbol.for("chariox.display.receivedAt"),{value:1234})
  await transport.handle(lastEvent,kernel.publicKeyBase64)
  await reply(f.request_id,{KernelBrowser:{result:{frame_sent:true}}},route.publicKey)
 }
 const socket=()=>({readyState:WebSocket.OPEN,send:(raw:string)=>{const f=JSON.parse(raw);frames.push(f);void receive(current,f).catch(e=>{errors.push(e);pending.rejectAll(String(e))})}} as unknown as WebSocket)
 current=socket()
 const released:string[]=[]
 const transport=new BrowserKernelDisplayTransport({ensureSocket:async()=>current,daemonPublicKey:()=>kernel.publicKeyBase64,target:()=>target,pending,handleEvent:(f,p,key)=>events.handle(f,p,key),released:id=>{released.push(id);events.retire(id)}})
 const sender=new BrowserKernelRequestSender({ensureControlSocket:async()=>current,controlDaemonPublicKey:()=>kernel.publicKeyBase64,requireRelayTarget:()=>target,supportsCommandEnvelope:()=>true,pendingRequests:pending,logTransport:()=>{},requestPrepared:(r,k)=>events.prepared(r,k),prepareRequestKeypair:(r,s,g)=>transport.keyForRequest(r,s,g)})
 return {sender,transport,frames,seen,pending,errors,kernel,released,oldEvent:()=>lastEvent!,replaceTarget:()=>{target={daemon_id:"replacement"}},holdRegistration:()=>{holdRegistration=true},holdUnsubscribe:()=>{holdUnsubscribe=true},pushFirst:()=>{pushFirst=true},hold:()=>{hold=true},heldRequests:()=>heldRequests,recover:()=>{(current as any).readyState=WebSocket.CLOSED;transport.disconnected();current=socket();hold=false},clear:()=>{transport.clear();events.clear();pending.rejectAll("finished")}}
}
test("relay registration precedes credits and keeps one sender identity across polls",async()=>{
 const h=await fixture()
 try {
  const release=await h.transport.register("host-display",1)
  await h.sender.send(credit);await h.sender.send(credit)
  assert.equal(h.frames[0].kind,"client_subscribe")
  assert(h.frames.slice(1).every(f=>f.encrypted_request.sender_public_key===h.frames[0].client_public_key))
  assert.equal((h.seen[0] as any).frame[Symbol.for("chariox.display.receivedAt")],1234)
  assert.equal(h.seen.length,2);assert.notEqual(h.oldEvent().subscription_id,"host-display","outer relay ID is distinct from host stream")
  await release();assert.equal(h.frames.at(-1).kind,"client_unsubscribe");assert.equal(h.pending.count(),0)
  assert.deepEqual(h.released,["host-display"],"review c#368 P2: the event registry entry is retired with the registration")
  await assert.rejects(h.sender.send(credit),/registration required/)
  assert.deepEqual(h.errors,[])
 }finally{h.clear()}
})
test("recovery re-registers before replay using the original sender key and a fresh route",async()=>{
 const h=await fixture()
 try {
  await h.transport.register("host-display",1);await h.sender.send(credit)
  const old=h.oldEvent(),key=h.frames[0].client_public_key,oldRoute=h.frames[0].subscription_id
  h.hold();const response=h.sender.send(credit);void response.catch(()=>{})
  for(let i=0;i<100&&h.heldRequests()===0;i++)await new Promise(resolve=>setTimeout(resolve,5))
  h.recover();assert.equal(await h.sender.replayPendingControlRequests(),1);await response
  const registration=h.frames.filter(f=>f.kind==="client_subscribe").at(-1)
  assert.equal(registration.client_public_key,key);assert.notEqual(registration.subscription_id,oldRoute)
  assert.equal(h.frames.at(-1).encrypted_request.sender_public_key,key)
  assert.equal(h.seen.length,2)
  await h.transport.handle(old,h.kernel.publicKeyBase64);assert.equal(h.seen.length,2,"old route cannot deliver after recovery")
  assert.deepEqual(h.errors,[])
 }finally{h.clear()}
})
test("registration guard rejects the wire write and leaves no credit usable",async()=>{
 const h=await fixture()
 try {
  await assert.rejects(h.transport.register("host-display",1,()=>{throw Error("view retired")}),/view retired/)
  assert(!h.frames.some(f=>f.kind==="client_subscribe"))
  assert.equal(h.pending.count(),0)
  await assert.rejects(h.sender.send(credit),/registration required/)
 }finally{h.clear()}
})

test("retired display registration and already-removed release are expected only for their lifecycle codes",async()=>{
 const h=await fixture()
 try{
  h.holdRegistration()
  const attaching=h.transport.register("host-display",1)
  void attaching.catch(()=>{})
  for(let i=0;i<100&&!h.pending.list().some(p=>p.requestKind==="BrowserDisplaySubscribe");i++)await new Promise(resolve=>setTimeout(resolve,5))
  const subscribe=h.pending.list().find(p=>p.requestKind==="BrowserDisplaySubscribe")!
  assert.equal(typeof subscribe.expectedFailure,"function")
  const subscribeExpected=subscribe.expectedFailure as (message:string,code?:string|null)=>boolean
  assert.equal(subscribeExpected("User-domain request refused","user_domain_stale_reference"),true)
  assert.equal(subscribeExpected("User-domain request refused","user_domain_not_granted"),false)
  h.clear();await attaching.catch(()=>{})

 }finally{h.clear()}
 const h2=await fixture()
 try{
  const release=await h2.transport.register("host-display",1)
  h2.holdUnsubscribe()
  const closing=release()
  for(let i=0;i<100&&!h2.pending.list().some(p=>p.requestKind==="BrowserDisplayUnsubscribe");i++)await new Promise(resolve=>setTimeout(resolve,5))
  const unsubscribe=h2.pending.list().find(p=>p.requestKind==="BrowserDisplayUnsubscribe")!
  assert.equal(typeof unsubscribe.expectedFailure,"function")
  const unsubscribeExpected=unsubscribe.expectedFailure as (message:string,code?:string|null)=>boolean
  assert.equal(unsubscribeExpected("relay subscription is not active","subscription_not_found"),true)
  assert.equal(unsubscribeExpected("User-domain request refused","user_domain_stale_reference"),false)
  h2.clear();await closing
 }finally{h2.clear()}
})

test("target replacement rejects pending display credit without sending it to the new kernel",async()=>{
 const h=await fixture()
 try {
  await h.transport.register("host-display",1);h.hold()
  const response=h.sender.send(credit);const rejected=assert.rejects(response,/target changed/)
  for(let i=0;i<100&&h.heldRequests()===0;i++)await new Promise(resolve=>setTimeout(resolve,5))
  const written=h.frames.length;h.replaceTarget()
  assert.equal(await h.sender.replayPendingControlRequests(),0);await rejected
  assert.equal(h.frames.length,written);assert.equal(h.pending.count(),0)
 }finally{h.clear()}
})
test("a disconnected registration is rejected instead of joining recovery on its old acknowledgement",async()=>{
 const h=await fixture()
 try {
  h.holdRegistration();const registration=h.transport.register("host-display",1)
  const rejected=assert.rejects(registration,/connection changed/)
  for(let i=0;i<100&&h.heldRequests()===0;i++)await new Promise(resolve=>setTimeout(resolve,5))
  assert.equal(h.pending.count(),1);h.recover();await rejected
  assert.equal(h.pending.count(),0);await assert.rejects(h.sender.send(credit),/registration required/)
 }finally{h.clear()}
})

// protocol 475 acks drive the kernel push pump bound to the
// subscription's sender key; a default-key ack would be refused.
test("push acknowledgements use the display subscription's sender key",async()=>{
 const h=await fixture()
 try {
  await h.transport.register("host-display",1)
  const reply=await h.sender.send<{KernelBrowser:{result:{push:string}}}>({KernelBrowser:{command:{op:"display_ack",subscription_id:"host-display",generation:1,sequence:0,lost:false}}})
  assert.equal(reply.KernelBrowser.result.push,"running")
  assert.equal(h.frames.at(-1).encrypted_request.sender_public_key,h.frames[0].client_public_key)
  await assert.rejects(h.sender.send({KernelBrowser:{command:{op:"display_ack",subscription_id:"other",generation:1,sequence:0,lost:false}}}),/registration required/)
  assert.deepEqual(h.errors,[])
 }finally{h.clear()}
})

// a retired push ACK must not poison control recovery.
test("closing a disconnected display rejects its pending push acknowledgement",async()=>{
 const h=await fixture()
 try {
  const release=await h.transport.register("host-display",1);h.hold()
  const response=h.sender.send({KernelBrowser:{command:{op:"display_ack",subscription_id:"host-display",generation:1,sequence:0,lost:false}}})
  const rejected=assert.rejects(response,/Browser display closed/)
  for(let i=0;i<100&&h.pending.count()===0;i++)await new Promise(resolve=>setTimeout(resolve,5))
  h.recover();await release()
  assert.equal(h.pending.count(),0,"retired ACK is removed before replay")
  await rejected;assert.equal(await h.sender.replayPendingControlRequests(),0)
 }finally{h.clear()}
})


test("actual display event adapter delivers a concurrent four-credit window", async () => {
 const h=await fixture()
 try {
  const release=await h.transport.register("host-display",1)
  await Promise.all(Array.from({length:4},()=>h.sender.send(structuredClone(credit))))
  assert.equal(h.seen.length,4)
  assert.deepEqual(h.seen.map((event:any)=>event.frame.sequence).sort(),[1,2,3,4])
  assert.equal(h.pending.count(),0)
  assert.deepEqual(h.errors,[])
  await h.transport.handle(h.oldEvent(),h.kernel.publicKeyBase64)
  assert.equal(h.seen.length,4)
  await release()

 }finally{h.clear()}
})

test("Room frames accept only the worker key pinned by the home lease",async()=>{
 const h=await fixture(),worker=await createRelayKeypair(),other=await createRelayKeypair()
 try{
  await h.transport.register("host-display",1,()=>{}, {peerPublicKey:worker.publicKeyBase64,requireResumeAfterDisconnect:true})
  const viewer=h.frames[0].client_public_key,relayId=h.frames[0].subscription_id
  const packet=async(signer:typeof worker,sequence:number):Promise<RelayEventFrame>=>({kind:"client_event",subscription_id:relayId,event_id:sequence,encrypted_event:await encryptRelayPayloadWithKeypair(viewer,signer,JSON.stringify({event:"kernel_browser_frame",subscription_id:"host-display",frame:{subscription_id:"host-display",sequence}}))})
  await h.transport.handle(await packet(h.kernel,1),h.kernel.publicKeyBase64)
  await h.transport.handle(await packet(other,1),h.kernel.publicKeyBase64)
  assert.equal(h.seen.length,0)
  await h.transport.handle(await packet(worker,1),h.kernel.publicKeyBase64)
  assert.equal(h.seen.length,1)
  h.recover()
  await assert.rejects(h.sender.send(credit),/resume required/)
  assert.equal(h.frames.filter(frame=>frame.kind==="client_subscribe").length,1,"network recovery cannot reattach the old Room delivery")
 }finally{h.clear()}
})

// authenticated535 registration does525 resume+attach+credit.
test("recovery keeps the first frame until the new presenter activates delivery",async()=>{
 const kernel=await createRelayKeypair(),pending=new BrowserKernelRequestCorrelation(),seen:any[]=[],frames:any[]=[]
 let transport:BrowserKernelDisplayTransport
 const socket={readyState:WebSocket.OPEN,send:(raw:string)=>{const frame=JSON.parse(raw);frames.push(frame);void(async()=>{
  if(frame.kind==='client_unsubscribe'){pending.take(frame.request_id)?.resolve({ok:true});return}
  assert.equal(frame.subscription_scope,'kernel_browser_display_resume');assert.equal(frame.resume_from_event_id,null)
  const packet:RelayEventFrame={kind:'client_event',subscription_id:frame.subscription_id,event_id:1,encrypted_event:await encryptRelayPayloadWithKeypair(frame.client_public_key,kernel,JSON.stringify({event:'kernel_browser_frame',subscription_id:'fresh-display',frame:{subscription_id:'fresh-display',sequence:1}}))}
  await transport.handle(packet,kernel.publicKeyBase64)
  pending.take(frame.request_id)?.resolve({display_attached:true,binding:{subscription_id:'fresh-display',generation:7,resumed:true}})
 })().catch(error=>pending.rejectAll(String(error)))}} as unknown as WebSocket
 const events=new BrowserKernelDisplayEvents(event=>seen.push(event))
 transport=new BrowserKernelDisplayTransport({ensureSocket:async()=>socket,daemonPublicKey:()=>kernel.publicKeyBase64,target:()=>({daemon_id:'kernel'}),pending,handleEvent:(frame,peer,key)=>events.handle(frame,peer,key)})
 try {
  const recovered=await (transport as any).resumeRegister('old-display',7,()=>{},{});
  assert.equal(recovered.binding.subscription_id,'fresh-display');assert.equal(seen.length,0,'no delivery before the presenter and binding are ready')
  await recovered.activate();assert.equal(seen.length,1);assert.equal(seen[0].frame.sequence,1)
  assert.equal(frames.filter(frame=>frame.kind==='client_subscribe').length,1,'one registration replaces three serial requests')
  const key=await transport.keyForRequest({KernelBrowser:{command:{op:'display_ack',subscription_id:'fresh-display',generation:7}}},socket,()=>{});
  assert.equal(key?.publicKeyBase64,frames[0].client_public_key)
  await recovered.release()
 }finally{transport.clear();pending.rejectAll('cleanup')}
})

test("recovery rejects missing, reused, or wrong-generation bindings and retires delivery",async()=>{
 for(const response of [{ok:true},{display_attached:true,binding:{subscription_id:'old-display',generation:7,resumed:true}},{display_attached:true,binding:{subscription_id:'fresh',generation:8,resumed:true}},{display_attached:true,binding:{subscription_id:'fresh',generation:7,resumed:false}}]){
  const kernel=await createRelayKeypair(),pending=new BrowserKernelRequestCorrelation()
  const socket={readyState:WebSocket.OPEN,send:(raw:string)=>{const frame=JSON.parse(raw);queueMicrotask(()=>pending.take(frame.request_id)?.resolve(frame.kind==='client_unsubscribe'?{ok:true}:response))}} as unknown as WebSocket
  const transport=new BrowserKernelDisplayTransport({ensureSocket:async()=>socket,daemonPublicKey:()=>kernel.publicKeyBase64,target:()=>({daemon_id:'kernel'}),pending,handleEvent:async()=>{throw Error('unexpected frame')}})
  try {
   await assert.rejects(transport.resumeRegister('old-display',7),/recovery registration refused/)
   await assert.rejects(transport.keyForRequest({KernelBrowser:{command:{op:'display_ack',subscription_id:'old-display',generation:7}}},socket,()=>{}),/registration required/)
   assert.equal(pending.count(),0)
  }finally{transport.clear();pending.rejectAll('cleanup')}
 }
})
test("a fresh registration keeps a frame the kernel pushes before its response is read (PERF_AUDIT 4.2.3)",async()=>{
 const h=await fixture()
 try {
  h.pushFirst()
  const release=await h.transport.register("host-display",1)
  assert.equal(h.seen.length,1,"the pump's unsolicited first frame is delivered, not dropped")
  assert.equal((h.seen[0] as any).frame.sequence,1)
  await release();assert.deepEqual(h.errors,[])
 }finally{h.clear()}
})
