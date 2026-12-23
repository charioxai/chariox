// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
import assert from "node:assert/strict"
import test from "node:test"
import { BrowserKernelRequestSender } from "./browser-kernel-request-sender.js"
import { BrowserKernelRequestCorrelation } from "./browser-kernel-request-correlation.js"
import { BrowserKernelDisplayEvents } from "./browser-kernel-display-events.js"
import { createRelayKeypair, decryptRelayPayload, encryptRelayPayloadWithKeypair } from "./relay-crypto.js"
import type { RelayEventFrame } from "./browser-kernel-transport.js"

const request={KernelBrowser:{command:{op:"display_next",subscription_id:"display",generation:1,after_sequence:0}}}
async function harness() {
  const kernel=await createRelayKeypair(),pending=new BrowserKernelRequestCorrelation(),seen:unknown[]=[],frames:any[]=[]
  const events=new BrowserKernelDisplayEvents(e=>seen.push(e))
  let serial=0,failWrite=false,denyReplay=false
  // Each replay follows a reconnect: a new socket (replay skips the live one).
  const socket=()=>({readyState:WebSocket.OPEN,send:(frame:string)=>{if(failWrite)throw Error("write failed");frames.push(JSON.parse(frame))}}) as WebSocket
  const sender=new BrowserKernelRequestSender({ensureControlSocket:async()=>socket(),controlDaemonPublicKey:()=>kernel.publicKeyBase64,requireRelayTarget:()=>({daemon_id:"kernel",daemon_alias:null}),supportsCommandEnvelope:()=>true,pendingRequests:pending,logTransport:()=>{},requestId:()=>String(++serial),requestPrepared:(r,k)=>events.prepared(r,k)})
  const frameFor=async(publicKey:string):Promise<RelayEventFrame>=>({kind:"client_event",subscription_id:"display",event_id:1,encrypted_event:await encryptRelayPayloadWithKeypair(publicKey,kernel,JSON.stringify({event:"kernel_browser_frame",subscription_id:"display",frame:{subscription_id:"display",sequence:1}}))})
  const start=async(guarded=false)=>{
    const response=sender.send(request,{beforeSend:guarded?()=>{if(denyReplay)throw Error("binding retired")}:undefined})
    // Attach a handler now, including tests which reject the pending request.
    void response.catch(()=>{})
    for(let i=0;i<100&&!frames.length;i++)await new Promise(resolve=>setTimeout(resolve,5))
    assert.equal(frames.length,1)
    return {response,original:pending.list()[0]!}
  }
  return {sender,pending,events,seen,frames,kernel,frameFor,start,fail:()=>{failWrite=true},retire:()=>{denyReplay=true}}
}

test("replayed display credit decrypts the cached transient frame with the original response key",async()=>{
  const h=await harness(),{response,original}=await h.start()
  try {
    assert.equal(await h.sender.replayPendingControlRequests(),1)
    const replay=h.pending.list()[0]!
    assert.equal(replay.relayPrivateKey,original.relayPrivateKey)
    const payload=h.frames[1].encrypted_request
    assert.equal(payload.sender_public_key,h.frames[0].encrypted_request.sender_public_key)
    const event=await h.frameFor(payload.sender_public_key)
    assert.match(await decryptRelayPayload(original.relayPrivateKey!,event.encrypted_event),/kernel_browser_frame/)
    // Deliver the cached original-key event as well as control success.
    h.pending.take(replay.requestId)!.resolve({KernelBrowser:{result:{frame_sent:true}}})
    await response
    await h.events.handle(event,h.kernel.publicKeyBase64)
    assert.equal(h.seen.length,1)
    await h.events.handle(event,h.kernel.publicKeyBase64);assert.equal(h.seen.length,1)
  } finally {h.pending.rejectAll("test finished");h.events.clear()}
})

test("failed replay write restores the prior pending request and display event key",async()=>{
  const h=await harness(),{response,original}=await h.start()
  try {
    h.fail();await assert.rejects(h.sender.replayPendingControlRequests(),/write failed/)
    assert.equal(h.pending.list()[0]!.requestId,original.requestId)
    assert.equal(h.pending.list()[0]!.relayPrivateKey,original.relayPrivateKey)
    await h.events.handle(await h.frameFor(h.frames[0].encrypted_request.sender_public_key),h.kernel.publicKeyBase64)
    assert.equal(h.seen.length,1)
    h.pending.take(original.requestId)!.resolve({});await response
  } finally {h.pending.rejectAll("test finished");h.events.clear()}
})

test("refused replay discards the retired credit key as well as its pending request",async()=>{
  const h=await harness(),{response}=await h.start(true)
  try {
    h.retire();assert.equal(await h.sender.replayPendingControlRequests(),0)
    await assert.rejects(response,/binding retired/);assert.equal(h.pending.count(),0)
    await h.events.handle(await h.frameFor(h.frames[0].encrypted_request.sender_public_key),h.kernel.publicKeyBase64)
    assert.equal(h.seen.length,0)
  } finally {h.pending.rejectAll("test finished");h.events.clear()}
})

test("failed initial write leaves no usable display credit",async()=>{
  const h=await harness()
  // Capture its freshly prepared public key even though the wire write fails.
  const key=await createRelayKeypair()
  h.events.prepared(request,key.privateKey)
  const sender=new BrowserKernelRequestSender({ensureControlSocket:async()=>({readyState:WebSocket.OPEN,send:()=>{throw Error("initial write failed")}} as unknown as WebSocket),controlDaemonPublicKey:()=>h.kernel.publicKeyBase64,requireRelayTarget:()=>({daemon_id:"kernel",daemon_alias:null}),supportsCommandEnvelope:()=>true,pendingRequests:h.pending,logTransport:()=>{},requestPrepared:(r,k)=>h.events.prepared(r,k)})
  await assert.rejects(sender.send(request),/initial write failed/)
  assert.equal(h.pending.count(),0)
  await h.events.handle(await h.frameFor(key.publicKeyBase64),h.kernel.publicKeyBase64)
  assert.equal(h.seen.length,0)
})
