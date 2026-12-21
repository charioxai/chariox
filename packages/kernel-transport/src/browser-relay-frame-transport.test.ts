// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
import test from "node:test"
import assert from "node:assert/strict"
import { createHash } from "node:crypto"
import { RelayFrameReceiver, relayTransportUrl, relayMaxMessageBytes } from "./browser-relay-frame-transport.js"
const chunk = (id: number, offset: number, total: number, payload: string) => JSON.stringify({kind:"transport_chunk",transfer_id:id,offset,total_bytes:total,payload})
test("UTF-8 reassembly preserves correlation and interleaved small frames", () => {
  const receiver = new RelayFrameReceiver(), receipts: string[] = []
  const text = JSON.stringify({kind:"client_response",request_id:"large",payload:"🙂".repeat(8000)})
  let completed: ReturnType<RelayFrameReceiver["receive"]> = null, offset = 0
  const points = Array.from(text)
  const pieces = Array.from({length: Math.ceil(points.length/2000)}, (_,n) => points.slice(n*2000,(n+1)*2000).join(""))
  for (const payload of pieces) {
    if (!payload) continue
    completed = receiver.receive(chunk(1,offset,new TextEncoder().encode(text).length,payload), frame => receipts.push(frame))
    offset += new TextEncoder().encode(payload).length
    assert.equal(receiver.receive('{"kind":"client_response","request_id":"small"}', () => assert.fail()), '{"kind":"client_response","request_id":"small"}')
  }
  assert.equal(completed,text)
  assert.equal(JSON.parse(receipts.at(-1)!).offset,new TextEncoder().encode(text).length)
})
test("forged bounds, overlapping and cross-transfer chunks fail without receipts or secret output", () => {
  const secret = "private-canary", receiver = new RelayFrameReceiver(), receipt = () => assert.fail("invalid chunks cannot advance credit")
  for (const value of [chunk(0,0,17000,secret), chunk(1,0,relayMaxMessageBytes+1,secret), chunk(1,0,17000,"x".repeat(17000)),chunk(1,1,17000,secret)]) {
    assert.throws(() => receiver.receive(value,receipt), error => error instanceof Error && !error.message.includes(secret))
  }
  receiver.receive(chunk(1,0,17000,secret),() => {})
  for (const value of [chunk(1,0,17000,secret),chunk(2,secret.length,17000,secret),chunk(1,secret.length,18000,secret)]) assert.throws(() => receiver.receive(value,receipt))
})
test("transport wire snapshot requires protocol 532", () => {
  assert.equal(relayTransportUrl("wss://example.test/socket?existing=1"),"wss://example.test/socket?existing=1&chariox_transport=chunks-v2")
  assert.equal(createHash("sha256").update(chunk(1,0,17000,"public")).digest("hex"),"63f2c15eb230dffa4358b314b5c798c07ac7d6c726781fd09314f6e2810b9e05")
})

// completion order differs from transfer-start order.
test("multiplex medium reply completes before catalog without replay", () => {
  const receiver = new RelayFrameReceiver(), receipt = () => {}
  const catalog = JSON.stringify({kind:"client_response",request_id:"catalog",payload:"x".repeat(40000)})
  const mirror = JSON.stringify({kind:"client_response",request_id:"mirror",payload:"y".repeat(18000)})
  assert.equal(receiver.receive(chunk(1,0,catalog.length,catalog.slice(0,8000)),receipt),null)
  assert.equal(receiver.receive(chunk(2,0,mirror.length,mirror.slice(0,8000)),receipt),null)
  assert.equal(receiver.receive(chunk(2,8000,mirror.length,mirror.slice(8000)),receipt),mirror)
  let complete: ReturnType<RelayFrameReceiver["receive"]> = null
  for (let offset=8000;offset<catalog.length;offset+=8000) complete=receiver.receive(chunk(1,offset,catalog.length,catalog.slice(offset,offset+8000)),receipt)
  assert.equal(complete,catalog)
  assert.throws(()=>receiver.receive(chunk(1,0,catalog.length,"x"),receipt))
})
test("v2 small transfer and binary delivery checkpoint release wire credit", () => {
  const receiver = new RelayFrameReceiver(), receipts: string[] = []
  const text = '{"kind":"client_event","event_id":1}'
  assert.equal(receiver.receive(chunk(1,0,text.length,text), ack=>receipts.push(ack)),text)
  assert.equal(receiver.receive(chunk(2,0,0,""), ack=>receipts.push(ack)),null)
  assert.equal(receipts.length,2)
  assert.throws(()=>receiver.receive(chunk(2,0,0,""),()=>assert.fail()))
})

test("multiplex receiver bounds simultaneous streams and reserved bytes", () => {
  const receipt=()=>{}, excess=()=>assert.fail("invalid admission cannot release credit")
  const receiver=new RelayFrameReceiver()
  for(let id=1;id<=4;id++) receiver.receive(chunk(id,0,17000,"x"),receipt)
  assert.throws(()=>receiver.receive(chunk(5,0,17000,"x"),excess))
  const budget=new RelayFrameReceiver()
  budget.receive(chunk(1,0,relayMaxMessageBytes,"x"),receipt)
  budget.receive(chunk(2,0,relayMaxMessageBytes,"x"),receipt)
  assert.throws(()=>budget.receive(chunk(3,0,17000,"x"),excess))
  const nested=new RelayFrameReceiver(), text=JSON.stringify({kind:"transport_ack",transfer_id:1,offset:0})
  assert.throws(()=>nested.receive(chunk(1,0,text.length,text),excess))
  for(const invalid of [chunk(2,1,0,""),chunk(2,0,0,"x"),chunk(2,0,2,"")]) assert.throws(()=>nested.receive(invalid,excess))
})

// 535 delivery uses the existing opaque relay96 event wire.
const binaryEvent = (header:Record<string,unknown>,payload=new Uint8Array(32).fill(0xfe)) => {
 const metadata=new TextEncoder().encode(JSON.stringify(header)),bytes=new Uint8Array(8+metadata.length+payload.length);
 bytes.set(new TextEncoder().encode('CXR1'));new DataView(bytes.buffer).setUint32(4,metadata.length);bytes.set(metadata,8);bytes.set(payload,8+metadata.length);return bytes.buffer;
};
const eventHeader={kind:'client_event',subscription_id:'room-display-one',event_id:7,sender_public_key:'public-key',nonce:'AAAAAAAAAAAAAAAA'};
const binaryChunk = (id:number, offset:number, total:number, payload:Uint8Array) => {
 const bytes=new Uint8Array(16+payload.length),header=new DataView(bytes.buffer);
 bytes.set(new TextEncoder().encode('CXB1'));header.setUint32(4,id);header.setUint32(8,offset);header.setUint32(12,total);bytes.set(payload,16);return bytes.buffer;
};
test('large opaque events use bounded raw chunks with ordered receipts',()=>{
 const payload=new Uint8Array(100*1024).map((_,n)=>n%256),original=new Uint8Array(binaryEvent(eventHeader,payload));
 const receiver=new RelayFrameReceiver(),receipts:string[]=[];let result:ReturnType<RelayFrameReceiver['receive']>=null;
 for(let offset=0;offset<original.length;offset+=16368){
  const wire=binaryChunk(1,offset,original.length,original.subarray(offset,offset+16368));assert(wire.byteLength<=16384);
  result=receiver.receive(wire,s=>receipts.push(s));
  if(offset+16368<original.length)assert.equal(result,null,'a fragment cannot reach event decryption');
 }
 assert.deepEqual(result,{kind:eventHeader.kind,subscription_id:eventHeader.subscription_id,event_id:eventHeader.event_id,encrypted_event:{sender_public_key:eventHeader.sender_public_key,nonce:eventHeader.nonce,ciphertext:payload}});
 assert.equal(JSON.parse(receipts.at(-1)!).offset,original.length);
 assert.equal(receipts.length,Math.ceil(original.length/16368));
 assert.equal(receiver.receiving(),false);
 assert.equal(createHash('sha256').update(new Uint8Array(binaryChunk(1,0,6,new TextEncoder().encode('public')))).digest('hex'),'fa5b707d03b00e85bbdecf394f2c67be1bbac50dac8c64aa30e37a051aa96816');
});
test('raw chunks share text transfer identities, slots and reserved bytes',()=>{
 const receiver=new RelayFrameReceiver(),receipt=()=>{},invalid=()=>assert.fail('invalid bytes cannot acknowledge delivery');
 receiver.receive(binaryChunk(1,0,20000,new Uint8Array(16368)),receipt);
 assert.throws(()=>receiver.receive(chunk(1,16368,20000,'x'),invalid),/payload type/);
 for(let id=2;id<=4;id++)receiver.receive(chunk(id,0,20000,'x'),receipt);
 assert.throws(()=>receiver.receive(binaryChunk(5,0,20000,new Uint8Array(16368)),invalid),/transfer start/);
 const budget=new RelayFrameReceiver();
 for(let id=1;id<=2;id++)budget.receive(binaryChunk(id,0,relayMaxMessageBytes,new Uint8Array(16368)),receipt);
 assert.throws(()=>budget.receive(chunk(3,0,1,'x'),invalid),/transfer start/);
});
test('malformed raw chunks refuse without receipts or ciphertext in errors',()=>{
 const invalid=()=>assert.fail('invalid bytes cannot acknowledge delivery');
 for(const wire of [binaryChunk(0,0,20000,new Uint8Array(16368)),binaryChunk(1,0,relayMaxMessageBytes+1,new Uint8Array(16368)),binaryChunk(1,0,20000,new Uint8Array(1)),binaryChunk(1,1,20000,new Uint8Array(16368)),binaryChunk(1,0,0,new Uint8Array(1)),binaryChunk(1,0,20000,new Uint8Array(16369)),binaryChunk(1,0,20000,new Uint8Array())])
  assert.throws(()=>new RelayFrameReceiver().receive(wire,invalid),error=>error instanceof Error&&!error.message.includes('private-canary'));
 const receiver=new RelayFrameReceiver();receiver.receive(binaryChunk(1,0,20000,new Uint8Array(16368)),()=>{});
 assert.throws(()=>receiver.receive(binaryChunk(1,0,20000,new Uint8Array(16368)),invalid),/contiguous/);
 assert.throws(()=>receiver.receive(binaryChunk(1,16368,20001,new Uint8Array(3633)),invalid),/contiguous/);
 const nested=new TextEncoder().encode('CXB1private-canary');
 assert.throws(()=>new RelayFrameReceiver().receive(binaryChunk(1,0,nested.length,nested),invalid),/nested transport/);
});
test('receives existing CXR1 without per64KiB text chunk receipts',()=>{
 const r=new RelayFrameReceiver(),data=r.receive(binaryEvent(eventHeader),()=>assert.fail('opaque event is not a text transfer'));
 assert.deepEqual(data,{kind:'client_event',subscription_id:'room-display-one',event_id:7,encrypted_event:{sender_public_key:'public-key',nonce:'AAAAAAAAAAAAAAAA',ciphertext:new Uint8Array(32).fill(0xfe)}});
 const receipts:string[]=[];assert.equal(r.receive(chunk(1,0,0,''),s=>receipts.push(s)),null);assert.equal(receipts.length,1);
});
test('CXR1 bounds and header validation fail without emitting ciphertext',()=>{
 for(const header of [{...eventHeader,kind:'daemon_event'},{...eventHeader,event_id:-1},{...eventHeader,event_id:2**53},{...eventHeader,subscription_id:''},{...eventHeader,nonce:'bad'},{...eventHeader,unknown:'private-canary'}]){
  assert.throws(()=>new RelayFrameReceiver().receive(binaryEvent(header) as unknown as string,()=>assert.fail()),e=>e instanceof Error&&!e.message.includes('private-canary'));
 }
 for(const payload of [new Uint8Array(15),new Uint8Array(1024*1024+1)])assert.throws(()=>new RelayFrameReceiver().receive(binaryEvent(eventHeader,payload) as unknown as string,()=>assert.fail()));
 const bad=binaryEvent(eventHeader);new DataView(bad).setUint32(4,4097);assert.throws(()=>new RelayFrameReceiver().receive(bad as unknown as string,()=>assert.fail()));
});

test('CXR1 retains ciphertext bytes without a local base64/JSON round trip',()=>{
 const payload=new Uint8Array(100*1024).fill(0xfe),received:unknown=new RelayFrameReceiver().receive(binaryEvent(eventHeader,payload),()=>assert.fail())
 assert.equal(typeof received,'object')
 const frame=received as {encrypted_event:{ciphertext:Uint8Array}}
 assert(frame.encrypted_event.ciphertext instanceof Uint8Array)
 assert.deepEqual(frame.encrypted_event.ciphertext,payload)
})
