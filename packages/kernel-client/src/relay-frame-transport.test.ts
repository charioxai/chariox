import test from "node:test"
import assert from "node:assert/strict"
import { createHash } from "node:crypto"
import { RelayFrameReceiver, relayTransportUrl, relayMaxMessageBytes } from "./relay-frame-transport.js"
const binaryChunk = (id:number, offset:number, total:number, payload:Uint8Array) => {
 const bytes=new Uint8Array(16+payload.length),header=new DataView(bytes.buffer);
 bytes.set(new TextEncoder().encode('CXB1'));header.setUint32(4,id);header.setUint32(8,offset);header.setUint32(12,total);bytes.set(payload,16);return bytes.buffer;
};
test('MP-08 MP-09 MP-10 MP-11 protocol 721 raw chunks preserve non-UTF8 ciphertext and receipt order',()=>{
 const original=new Uint8Array(50000).map((_,n)=>n%256),receiver=new RelayFrameReceiver(),receipts:string[]=[];
 let complete:ArrayBuffer|null=null;
 for(let offset=0;offset<original.length;offset+=16368){
  const wire=binaryChunk(1,offset,original.length,original.subarray(offset,offset+16368));assert(wire.byteLength<=16384);
  complete=receiver.receiveBinary(wire,s=>receipts.push(s));
  if(offset===0){assert.equal(complete,null);assert.equal(receiver.receiving(),true);assert.equal(receiver.receive(chunk(2,0,2,'{}'),()=>{}),'{}');}
 }
 assert.deepEqual(new Uint8Array(complete!),original);assert.equal(receiver.receiving(),false);
 assert.equal(JSON.parse(receipts.at(-1)!).offset,original.length);
 assert.throws(()=>receiver.receiveBinary(binaryChunk(1,0,original.length,original.subarray(0,16368)),()=>assert.fail()),/transfer start/);
 assert.equal(createHash('sha256').update(new Uint8Array(binaryChunk(1,0,6,new TextEncoder().encode('public')))).digest('hex'),'fa5b707d03b00e85bbdecf394f2c67be1bbac50dac8c64aa30e37a051aa96816');
});
import { LOCAL_DAEMON_PROTOCOL_VERSION } from "./kernel-types.js"
const chunk = (id: number, offset: number, total: number, payload: string) => JSON.stringify({kind:"transport_chunk",transfer_id:id,offset,total_bytes:total,payload})
test("MP-08 MP-10 MP-11 UTF-8 reassembly preserves correlation and interleaved small frames", () => {
  const receiver = new RelayFrameReceiver(), receipts: string[] = []
  const text = JSON.stringify({kind:"client_response",request_id:"large",payload:"🙂".repeat(8000)})
  let completed: string | null = null, offset = 0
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
test("MP-08 MP-10 MP-11 forged bounds, overlapping and cross-transfer chunks fail without receipts or secret output", () => {
  const secret = "private-canary", receiver = new RelayFrameReceiver(), receipt = () => assert.fail("invalid chunks cannot advance credit")
  for (const value of [chunk(0,0,17000,secret), chunk(1,0,relayMaxMessageBytes+1,secret), chunk(1,0,17000,"x".repeat(17000)),chunk(1,1,17000,secret)]) {
    assert.throws(() => receiver.receive(value,receipt), error => error instanceof Error && !error.message.includes(secret))
  }
  receiver.receive(chunk(1,0,17000,secret),() => {})
  for (const value of [chunk(1,0,17000,secret),chunk(2,secret.length,17000,secret),chunk(1,secret.length,18000,secret)]) assert.throws(() => receiver.receive(value,receipt))
})
test("MP-08 MP-10 MP-11 transport wire snapshot requires protocol 532", () => {
  assert.ok(LOCAL_DAEMON_PROTOCOL_VERSION >= 532)
  assert.equal(relayTransportUrl("wss://example.test/socket?existing=1"),"wss://example.test/socket?existing=1&chariox_transport=chunks-v2")
  assert.equal(createHash("sha256").update(chunk(1,0,17000,"public")).digest("hex"),"63f2c15eb230dffa4358b314b5c798c07ac7d6c726781fd09314f6e2810b9e05")
})

// MP-08 / MP-10 / MP-11: completion order differs from transfer-start order.
test("MP-08 MP-10 MP-11 multiplex medium reply completes before catalog without replay", () => {
  const receiver = new RelayFrameReceiver(), receipt = () => {}
  const catalog = JSON.stringify({kind:"client_response",request_id:"catalog",payload:"x".repeat(40000)})
  const mirror = JSON.stringify({kind:"client_response",request_id:"mirror",payload:"y".repeat(18000)})
  assert.equal(receiver.receive(chunk(1,0,catalog.length,catalog.slice(0,8000)),receipt),null)
  assert.equal(receiver.receive(chunk(2,0,mirror.length,mirror.slice(0,8000)),receipt),null)
  assert.equal(receiver.receive(chunk(2,8000,mirror.length,mirror.slice(8000)),receipt),mirror)
  let complete: string | null = null
  for (let offset=8000;offset<catalog.length;offset+=8000) complete=receiver.receive(chunk(1,offset,catalog.length,catalog.slice(offset,offset+8000)),receipt)
  assert.equal(complete,catalog)
  assert.throws(()=>receiver.receive(chunk(1,0,catalog.length,"x"),receipt))
})
test("MP-08 MP-10 MP-11 v2 small transfer and binary delivery checkpoint release wire credit", () => {
  const receiver = new RelayFrameReceiver(), receipts: string[] = []
  const text = '{"kind":"client_event","event_id":1}'
  assert.equal(receiver.receive(chunk(1,0,text.length,text), ack=>receipts.push(ack)),text)
  assert.equal(receiver.receive(chunk(2,0,0,""), ack=>receipts.push(ack)),null)
  assert.equal(receipts.length,2)
  assert.throws(()=>receiver.receive(chunk(2,0,0,""),()=>assert.fail()))
})

test("MP-08 MP-10 MP-11 multiplex receiver bounds simultaneous streams and reserved bytes", () => {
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

test("MP-08 MP-10 MP-11 rejected chunks and assembled frames release transfer slots and reserved byte budget", () => {
  const receipt = () => {}
  // 1. Oversized first text chunk (bytes > total) must not leak a slot or reserved budget.
  const firstChunk = new RelayFrameReceiver()
  assert.throws(() => firstChunk.receive(chunk(1, 0, 2, "toolong"), receipt), /transfer start|non-contiguous/)
  assert.equal(firstChunk.receiving(), false)
  // Full 4 slots + full 128 MiB budget remain available.
  assert.equal(firstChunk.receive(chunk(2, 0, relayMaxMessageBytes, "a"), receipt), null)
  assert.equal(firstChunk.receive(chunk(3, 0, relayMaxMessageBytes, "b"), receipt), null)

  // 2. Rejected assembled text frame (nested transport_ack or invalid JSON) must free slot & budget.
  const assembledText = new RelayFrameReceiver()
  const badNested = JSON.stringify({ kind: "transport_ack", transfer_id: 1, offset: 0 })
  assert.throws(() => assembledText.receive(chunk(1, 0, badNested.length, badNested), receipt), /invalid assembled relay frame/)
  assert.throws(() => assembledText.receive(chunk(2, 0, 4, "{bad"), receipt), /invalid assembled relay frame/)
  assert.equal(assembledText.receiving(), false)
  for (let id = 3; id <= 6; id++) assert.equal(assembledText.receive(chunk(id, 0, 17000, "x"), receipt), null)

  // 3. Rejected nested CXB1 binary transfer must free its binary slot & reserved budget.
  const assembledBin = new RelayFrameReceiver()
  const nestedBin = new Uint8Array([67, 88, 66, 49, 0, 0, 0, 1])
  assert.throws(() => assembledBin.receiveBinary(binaryChunk(1, 0, nestedBin.length, nestedBin), receipt), /nested transport frame/)
  assert.equal(assembledBin.receiving(), false)
  for (let id = 2; id <= 5; id++) assert.equal(assembledBin.receive(chunk(id, 0, 17000, "x"), receipt), null)
})

test('MP-10: validated chunk progress suppresses recovery only while the transfer advances', async () => {
  const receiver = new RelayFrameReceiver()
  receiver.receive(JSON.stringify({kind:'transport_chunk',transfer_id:1,offset:0,total_bytes:700_000,payload:'x'}), () => {})
  assert.equal(receiver.receiving(), true)
  await new Promise(resolve => setTimeout(resolve, 1100))
  assert.equal(receiver.receiving(), false, 'a stalled response cannot keep recovery paused')
  assert.throws(() => receiver.receive(JSON.stringify({kind:'transport_chunk',transfer_id:1,offset:0,total_bytes:700_000,payload:'x'}), () => {}))
  assert.equal(receiver.receiving(), false, 'invalid bytes cannot refresh progress')
})
