// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
import assert from "node:assert/strict"
import test from "node:test"
import { createECDH, hkdfSync, createCipheriv, randomBytes } from "node:crypto"
import { createRelayKeypair, encryptRelayPayloadWithKeypair, type EncryptedRelayPayload } from "./relay-crypto.js"
import { BrowserKernelDisplayEvents } from "./browser-kernel-display-events.js"
import type { RelayEventFrame } from "./browser-kernel-transport.js"
const request={KernelBrowser:{command:{op:"display_next",subscription_id:"display",generation:1,after_sequence:0}}}
const frame:RelayEventFrame={kind:"client_event",subscription_id:"display",event_id:1,encrypted_event:{sender_public_key:"kernel",nonce:"",ciphertext:""}}
test("transient control display event binds to request key and never a session cursor",async()=>{
 const seen:unknown[]=[],key={} as CryptoKey
 const handler=new BrowserKernelDisplayEvents(e=>seen.push(e),async privateKey=>{assert.equal(privateKey,key);return JSON.stringify({event:"kernel_browser_frame",subscription_id:"display",frame:{subscription_id:"display",sequence:1}})})
 handler.prepared(request,key)
 await handler.handle(frame,"other-kernel");assert.equal(seen.length,0)
 await handler.handle({...frame,subscription_id:"foreign"},"kernel");assert.equal(seen.length,0)
 await handler.handle(frame,"kernel");assert.equal(seen.length,1)
 await handler.handle(frame,"kernel");assert.equal(seen.length,1)
 handler.prepared(request,key);handler.prepared({KernelBrowser:{command:{op:"unsubscribe",subscription_id:"display"}}},key)
 await handler.handle(frame,"kernel");assert.equal(seen.length,1)
})
test("the notice that a stream is over reaches the view: it names its stream and its place like a frame",async()=>{
 const seen:{frame?:unknown}[]=[],ended={ended:true,subscription_id:"display",sequence:1}
 const handler=new BrowserKernelDisplayEvents(event=>seen.push(event as {frame?:unknown}),async()=>JSON.stringify({event:"kernel_browser_frame",subscription_id:"display",frame:ended}))
 handler.prepared(request,{} as CryptoKey);await handler.handle(frame,"kernel");assert.deepEqual(seen.map(event=>event.frame),[ended])
})
test("display frame sequence and stream identity are validated before delivery",async()=>{
 const handler=new BrowserKernelDisplayEvents(()=>assert.fail(),async()=>JSON.stringify({event:"kernel_browser_frame",subscription_id:"display",frame:{subscription_id:"display",sequence:2}}))
 handler.prepared(request,{} as CryptoKey);await assert.rejects(handler.handle(frame,"kernel"),/Invalid/);handler.clear()
})
test("a registered display key decrypts all pipelined events, not only the first credit",async()=>{
 const seen:unknown[]=[],key={} as CryptoKey
 const handler=new BrowserKernelDisplayEvents(e=>seen.push(e),async(privateKey,payload)=>{
  assert.equal(privateKey,key)
  const sequence=Number(payload.ciphertext)
  return JSON.stringify({event:"kernel_browser_frame",subscription_id:"display",frame:{subscription_id:"display",sequence}})
 })
 handler.prepared(request,key)
 await Promise.all([1,2,3,4].map(sequence=>handler.handle({...frame,event_id:sequence,encrypted_event:{...frame.encrypted_event,ciphertext:String(sequence)}},"kernel",key)))
 assert.equal(seen.length,4)
 handler.clear()
})

// Encrypt native CXD1 bytes using Node crypto independently of the web decoder.
function encryptedBinary(recipient: string, header: unknown, data: number[]) {
 const sender=createECDH("prime256v1");sender.generateKeys()
 const key=hkdfSync("sha256",sender.computeSecret(Buffer.from(recipient,"base64")),Buffer.alloc(0),Buffer.from("chariox-relay-v1"),32)
 const json=Buffer.from(JSON.stringify(header)),length=Buffer.alloc(4);length.writeUInt32BE(json.length)
 const plaintext=Buffer.concat([Buffer.from("CXD1"),length,json,Buffer.from(data)]),nonce=randomBytes(12)
 const cipher=createCipheriv("aes-256-gcm",Buffer.from(key),nonce)
 const payload:EncryptedRelayPayload={sender_public_key:sender.getPublicKey().toString("base64"),nonce:nonce.toString("base64"),ciphertext:Buffer.concat([cipher.update(plaintext),cipher.final(),cipher.getAuthTag()]).toString("base64")}
 return payload
}
for(const kind of ["png","video","tiles","stripes"])test(`protocol 466 decrypts and delivers encrypted CXD1 ${kind} without UTF-8 conversion`,async()=>{
 const client=await createRelayKeypair(),seen:any[]=[]
 const parts=[{data:[0,3]},{data:[3,2]}]
 const header={event:"kernel_browser_frame",subscription_id:"display",frame:{subscription_id:"display",sequence:1,kind,...(kind==="tiles"||kind==="stripes"?{[kind]:parts}:{data:[0,5]})}}
 const encrypted_event=encryptedBinary(client.publicKeyBase64,header,[0,255,128,65,0])
 const handler=new BrowserKernelDisplayEvents(e=>seen.push(e))
 for(const protocol of [466,467]){
  handler.clear()
  handler.prepared(request,client.privateKey)
  await handler.handle({...frame,encrypted_event},encrypted_event.sender_public_key,client.privateKey,protocol)
 }
 assert.equal(seen.length,2)
 const decoded=seen[0].frame
 if(kind==="tiles"||kind==="stripes"){
  assert.deepEqual([...decoded[kind][0].data],[0,255,128]);assert.deepEqual([...decoded[kind][1].data],[65,0])
  assert.equal(decoded[kind][0].data.buffer,decoded[kind][1].data.buffer)
 }else assert.deepEqual([...decoded.data],[0,255,128,65,0])
})
test("protocol 465 and unknown kernels preserve encrypted JSON display delivery",async()=>{
 const client=await createRelayKeypair(),kernel=await createRelayKeypair(),seen:any[]=[]
 const event={event:"kernel_browser_frame",subscription_id:"display",frame:{subscription_id:"display",sequence:1,kind:"png",data_base64:"AP+AQQA="}}
 const encrypted_event=await encryptRelayPayloadWithKeypair(client.publicKeyBase64,kernel,JSON.stringify(event))
 const handler=new BrowserKernelDisplayEvents(e=>seen.push(e))
 for(const protocol of [undefined,443,447,465]){
  handler.clear()
  handler.prepared(request,client.privateKey)
  await handler.handle({...frame,encrypted_event},kernel.publicKeyBase64,client.privateKey,protocol)
 }
 assert.deepEqual(seen,[event,event,event,event])
})
test("binary display delivery preserves sender, stream and sequence fences",async()=>{
 const client=await createRelayKeypair(),seen:unknown[]=[]
 const encrypted_event=encryptedBinary(client.publicKeyBase64,{event:"kernel_browser_frame",subscription_id:"display",frame:{subscription_id:"display",sequence:2,data:[0,1]}},[255])
 const handler=new BrowserKernelDisplayEvents(e=>seen.push(e))
 await handler.handle({...frame,encrypted_event},"foreign",client.privateKey,466)
 assert.equal(seen.length,0)
 await assert.rejects(handler.handle({...frame,encrypted_event},encrypted_event.sender_public_key,client.privateKey,466),/Invalid browser display event/)
 assert.equal(seen.length,0)
 await assert.rejects(handler.handle({...frame,encrypted_event,event_id:2},encrypted_event.sender_public_key,client.privateKey,465))
 assert.equal(seen.length,0)
})



test("four simultaneous display credits survive concurrent and reordered decryption", async () => {
  const seen: number[] = [], releases = new Map<number, () => void>(), key = {} as CryptoKey
  const handler = new BrowserKernelDisplayEvents(e => seen.push((e as any).frame.sequence), async (privateKey, payload) => {
    assert.equal(privateKey, key)
    const sequence = Number(payload.ciphertext)
    await new Promise<void>(resolve => releases.set(sequence, resolve))
    return JSON.stringify({event: "kernel_browser_frame", subscription_id: "display", frame: {subscription_id: "display", sequence}})
  })
  for (let i = 0; i < 4; i++) handler.prepared(structuredClone(request), key)
  const frames = [1,2,3,4].map(sequence => ({...frame, event_id: sequence, encrypted_event: {...frame.encrypted_event, ciphertext: String(sequence)}}))
  const handling = frames.map(f => handler.handle(f, "kernel"))
  for (const sequence of [2,1,4,3]) { releases.get(sequence)!(); await handling[sequence-1] }
  assert.deepEqual(seen, [2,1,4,3])
  await handler.handle(frames[0]!, "kernel"); assert.equal(seen.length, 4)
  handler.clear()
})

test("a failed display credit write preserves other outstanding credits", async () => {
  const seen: unknown[] = [], key = {} as CryptoKey
  const handler = new BrowserKernelDisplayEvents(e => seen.push(e), async () => JSON.stringify({event:"kernel_browser_frame",subscription_id:"display",frame:{subscription_id:"display",sequence:1}}))
  handler.prepared(structuredClone(request), key)
  const undo = handler.prepared(structuredClone(request), key)
  if (undo) undo(false)
  await handler.handle(frame, "kernel")
  assert.equal(seen.length, 1)
})


test("display credits reject duplicates, unsolicited sequences and retired decryptions", async () => {
  const seen: number[] = [], key = {} as CryptoKey
  let release!: () => void
  const handler = new BrowserKernelDisplayEvents(e => seen.push((e as any).frame.sequence), async (_key, payload) => {
    if (payload.ciphertext === "held") await new Promise<void>(resolve => {release = resolve})
    return JSON.stringify({event:"kernel_browser_frame",subscription_id:"display",frame:{subscription_id:"display",sequence:1}})
  })
  for (let i=0;i<100;i++) handler.prepared(structuredClone(request), key)
  await handler.handle({...frame,event_id:9}, "kernel"); assert.equal(seen.length,0)
  const held = handler.handle({...frame,encrypted_event:{...frame.encrypted_event,ciphertext:"held"}},"kernel")
  handler.prepared({KernelBrowser:{command:{op:"unsubscribe",subscription_id:"display"}}},key)
  release(); await held; assert.equal(seen.length,0)
  handler.prepared(structuredClone(request), key)
  await Promise.all([handler.handle(frame,"kernel"),handler.handle(frame,"kernel")])
  assert.deepEqual(seen,[1])
  await handler.handle(frame,"kernel");assert.deepEqual(seen,[1])

})

// the registered native push path shares duplicate admission.
test("registered native routes admit one duplicate and fence retired decryption", async () => {
  const key = {} as CryptoKey, seen: unknown[] = []
  let release!: () => void, current = true
  const handler = new BrowserKernelDisplayEvents(event => seen.push(event), async (_key, payload) => {
    if (payload.ciphertext === "held") await new Promise<void>(resolve => { release = resolve })
    return JSON.stringify({event: "kernel_browser_frame", subscription_id: "display", frame: {subscription_id: "display", sequence: 1}})
  })
  await Promise.all([handler.handle(frame, "kernel", key), handler.handle(frame, "kernel", key)])
  assert.equal(seen.length, 1)
  handler.clear()
  const pending = handler.handle({...frame, encrypted_event: {...frame.encrypted_event, ciphertext: "held"}}, "kernel", key, undefined, () => current)
  current = false; release(); await pending
  assert.equal(seen.length, 1)
})

// Review c#368 @da177bfe4 P2: every control-only reconnect resumes a Room display under a fresh
// subscription and releases the previous registration; the registry must not run out after eight.
test("released display registrations free their event entries across many resumes", async () => {
  const key = {} as CryptoKey, seen: string[] = []
  let id = ""
  const handler = new BrowserKernelDisplayEvents(event => seen.push((event as any).subscription_id), async () =>
    JSON.stringify({event: "kernel_browser_frame", subscription_id: id, frame: {subscription_id: id, sequence: 1}}))
  for (let n = 0; n < 12; n++) {
    id = `room-${n}`
    await handler.handle({...frame, subscription_id: id}, "kernel", key)
    handler.retire(id) // the transport released this registration (control-only reconnect)
  }
  assert.equal(seen.length, 12)
  const kept = new BrowserKernelDisplayEvents(() => {}, async () => JSON.stringify({event: "kernel_browser_frame", subscription_id: id, frame: {subscription_id: id, sequence: 1}}))
  for (let n = 0; n < 8; n++) { id = `live-${n}`; await kept.handle({...frame, subscription_id: id}, "kernel", key) }
  id = "live-8"
  await assert.rejects(kept.handle({...frame, subscription_id: id}, "kernel", key), /registration limit/, "eight live registrations remain the bound")
})

// local socket timing survives authentication, never wire JSON.
test('authenticated display preserves local receive timestamp without serializing it',async()=>{
 const received=Symbol.for('chariox.display.receivedAt'),seen:any[]=[];
 const incoming={...frame};Object.defineProperty(incoming,received,{value:1234});
 const event={event:'kernel_browser_frame',subscription_id:'display',frame:{subscription_id:'display',sequence:1}};
 const handler=new BrowserKernelDisplayEvents(e=>seen.push(e),async()=>JSON.stringify(event));
 handler.prepared(request,{} as CryptoKey);
 await handler.handle(incoming,'foreign');assert.equal(seen.length,0);
 await handler.handle(incoming,'kernel');
 assert.equal(seen.length,1);assert.equal(seen[0].frame[received],1234);
 assert.deepEqual(seen[0],event);assert.equal(JSON.stringify(seen[0]),JSON.stringify(event));
});

// raw CXR1 goes through the real sender/registration/replay fences.
test('raw CXR1 authenticates before publishing a timed display frame',async()=>{
 const {RelayFrameReceiver}=await import('./browser-relay-frame-transport.js')
 const {BrowserKernelFrameRouter}=await import('./browser-kernel-frame-router.js')
 const client=await createRelayKeypair(),seen:any[]=[]
 const payload=encryptedBinary(client.publicKeyBase64,{event:'kernel_browser_frame',subscription_id:'display',frame:{subscription_id:'display',sequence:1,kind:'video',data:[0,5]}},[0,255,128,65,0])
 const metadata=new TextEncoder().encode(JSON.stringify({kind:'client_event',subscription_id:'display',event_id:1,sender_public_key:payload.sender_public_key,nonce:payload.nonce}))
 const body=Buffer.from(payload.ciphertext,'base64'),bytes=new Uint8Array(8+metadata.length+body.length)
 bytes.set(new TextEncoder().encode('CXR1'));new DataView(bytes.buffer).setUint32(4,metadata.length);bytes.set(metadata,8);bytes.set(body,8+metadata.length)
 const handler=new BrowserKernelDisplayEvents(event=>seen.push(event));let current=true,sender='foreign'
 const router=new BrowserKernelFrameRouter({handleRelayEvent:frame=>handler.handle(frame,sender,client.privateKey,536,()=>current),handleRelayResponse:async()=>assert.fail(),handleSocketClosed:()=>assert.fail(),rejectPending:()=>assert.fail(),pendingCount:()=>0,logTransport:()=>{}})
 const received=()=>new RelayFrameReceiver().receive(bytes.buffer.slice(0),()=>assert.fail())
 await router.handle(received(),'event',1000);assert.equal(seen.length,0)
 sender=payload.sender_public_key;current=false
 await router.handle(received(),'event',1001);assert.equal(seen.length,0)
 current=true
 const corrupt=bytes.slice();corrupt[corrupt.length-1]=corrupt[corrupt.length-1]!^1
 await assert.rejects(router.handle(new RelayFrameReceiver().receive(corrupt.buffer,()=>assert.fail()),'event',1002));assert.equal(seen.length,0)
 await router.handle(received(),'event',1003);assert.equal(seen.length,1)
 assert.deepEqual([...seen[0].frame.data],[0,255,128,65,0])
 assert.equal(seen[0].frame[Symbol.for('chariox.display.receivedAt')],1003)
 await router.handle(received(),'event',1004);assert.equal(seen.length,1,'replayed sequence remains refused')
 handler.retire('display');current=false
 await router.handle(received(),'event',1005);assert.equal(seen.length,1)
})
