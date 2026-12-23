// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
// exercise the real browser client's socket-close boundary.
// This local relay fixture is supplementary; actual hosted Room drills own acceptance.
import test from "node:test"
import assert from "node:assert/strict"
import {createRequire} from "node:module"
import {setTimeout as delay} from "node:timers/promises"
import {BrowserKernelClient, type KernelEvent} from "./browser-kernel-client.js"
import {createRelayKeypair, decryptRelayPayload, encryptRelayPayloadWithKeypair} from "./relay-crypto.js"
const {WebSocketServer}=createRequire(import.meta.url)("ws")

async function fixture() {
 const previousWindow=globalThis.window
 ;(globalThis as unknown as {window:unknown}).window={location:{hostname:"127.0.0.1",protocol:"http:",href:"http://127.0.0.1/"},setTimeout,clearTimeout,setInterval,clearInterval}
 const kernel=await createRelayKeypair(),clientKey=await createRelayKeypair(),server=new WebSocketServer({host:"127.0.0.1",port:0}),sockets=new Set<any>(),errors:unknown[]=[],requests:Array<{op:string;socket:any;display:boolean}>=[],displaySockets=new Set<any>();let holdAcks=false
 await new Promise<void>(resolve=>server.once("listening",resolve))
 const reply=async(socket:any,frame:any,response:unknown)=>socket.send(JSON.stringify({kind:"client_response",request_id:frame.request_id,encrypted_response:await encryptRelayPayloadWithKeypair(frame.client_public_key,kernel,JSON.stringify(response)),error:null}))
 server.on("connection",(socket:any)=>{
  sockets.add(socket);socket.on("close",()=>sockets.delete(socket))
  socket.on("message",(bytes:Buffer)=>{void(async()=>{
   const frame=JSON.parse(String(bytes))
   if(frame.kind==="client_connect")socket.send(JSON.stringify({kind:"client_connected",target:frame.target,daemon_public_key:kernel.publicKeyBase64}))
   else if(frame.kind==="client_subscribe"){
    assert.equal(frame.subscription_scope,"kernel_browser_display");displaySockets.add(socket)
    await reply(socket,frame,{ok:true,display_attached:true})
   }else if(frame.kind==="client_unsubscribe")await reply(socket,frame,{ok:true})
   else if(frame.kind==="client_request"){
    const envelope=JSON.parse(await decryptRelayPayload(kernel.privateKey,frame.encrypted_request)),command=(envelope.request??envelope).KernelBrowser?.command
    if(!command)return
    requests.push({op:command.op,socket,display:displaySockets.has(socket)})
    if(command.op==="display_ack"&&holdAcks)return
    await reply(socket,{...frame,client_public_key:frame.encrypted_request.sender_public_key},{KernelBrowser:{result:{acknowledged:true,push:"running"}}})
   }
  })().catch(error=>errors.push(error))})
 })
 const client=new BrowserKernelClient({relayUrl:`ws://127.0.0.1:${server.address().port}`,relayToken:"display-disconnect-fixture",relayTokenExpiresAt:"2999-01-01T00:00:00.000Z",target:{kernelRef:"kernel",daemonId:"kernel",status:"online",localDaemonProtocolVersion:525}},{relayKeypair:async()=>clientKey})
 return {client,errors,requests,holdAcks:(hold:boolean)=>{holdAcks=hold},cutDisplay:()=>{for(const socket of displaySockets)socket.terminate();displaySockets.clear()},cut:()=>{for(const socket of sockets)socket.terminate()},close:async()=>{client.close();for(const socket of sockets)socket.terminate();await new Promise<void>(resolve=>server.close(resolve));(globalThis as unknown as {window:unknown}).window=previousWindow}}
}

test("a control-only display receives socket loss without a session event cursor",async()=>{
 const h=await fixture(),events:KernelEvent[]=[]
 try{
  h.client.onKernelEvent(event=>events.push(event))
  await h.client.registerBrowserDisplay("room-display-control-only",1,{requireResumeAfterDisconnect:true})
  h.cut()
  for(let n=0;n<50&&!events.some(e=>e.event==="display_transport_lost");n++)await delay(5)
  assert(events.some(e=>e.event==="display_transport_lost"),"Room resumption must wake at socket loss even while the producer is idle")
  // Review c#368 P2-1: the session event lane is intact; sudo, passkeys and other session consumers keep running.
  assert.equal(events.filter(e=>e.event==="transport_closed").length,0,"a control-only display loss is not a session transport loss")
  assert.deepEqual(h.errors,[])
 }finally{await h.close()}
})

test("permanent client retirement does not start a display resume",async()=>{
 const h=await fixture(),events:KernelEvent[]=[];let losses=0
 try{
  h.client.onControlTransportLost(()=>losses++)
  h.client.onKernelEvent(event=>events.push(event))
  await h.client.registerBrowserDisplay("room-display-retiring",1,{requireResumeAfterDisconnect:true})
  h.client.close();await delay(20)
  assert.equal(losses,0)
  assert.equal(events.filter(e=>e.event==="transport_closed"||e.event==="display_transport_lost").length,0)
  assert.deepEqual(h.errors,[])
 }finally{await h.close()}
})

// DOM mirroring has control RPCs, with no video or Room subscription.
test("sessionless mirror control loss reaches its local lifecycle listener",async()=>{
 const h=await fixture();let losses=0
 try{
  Reflect.get(h.client,"onControlTransportLost")?.call(h.client,()=>losses++)
  await h.client.connect()
  h.cut()
  for(let n=0;n<50&&!losses;n++)await delay(5)
  assert.equal(losses,1)
 }finally{await h.close()}
})

// Row 1448: a click must not wait behind the small messages a video needs.
test("clicks and keys never share a socket with a display's pictures and acks; losing that socket alone repeats the ack on the next",async()=>{
 const h=await fixture(),events:KernelEvent[]=[]
 const ack={KernelBrowser:{command:{op:"display_ack",subscription_id:"page-display",generation:1,sequence:3,lost:false}}}
 const click={KernelBrowser:{command:{op:"display_input",tab_id:"tab",generation:1,document_id:"document",input:{kind:"click",x:1,y:1}}}}
 try{
  h.client.onKernelEvent(event=>events.push(event))
  let controlLost=0;h.client.onControlTransportLost(()=>controlLost++)
  await h.client.registerBrowserDisplay("page-display",1)
  await h.client.send(ack);await h.client.send(click)
  assert.deepEqual(h.requests.map(r=>[r.op,r.display]),[["display_ack",true],["display_input",false]])
  h.holdAcks(true)
  const waiting=h.client.send(ack)
  for(let n=0;n<100&&h.requests.length<3;n++)await delay(5)
  h.holdAcks(false);h.cutDisplay()
  assert.deepEqual(await waiting,{KernelBrowser:{result:{acknowledged:true,push:"running"}}})
  assert.equal(h.requests.at(-1)?.display,true,"the display registered again on its new socket")
  assert(events.some(e=>e.event==="display_transport_lost"))
  assert.equal(controlLost,0,"clicks keep their connection")
  assert.deepEqual(h.errors,[])
 }finally{await h.close()}
})
