// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
import assert from "node:assert/strict"
import test from "node:test"
import { decodeDisplayEvent } from "./relay-display-event.js"

function encode(frame: unknown, payload: number[] = []) {
  const header=new TextEncoder().encode(JSON.stringify({event:"kernel_browser_frame",subscription_id:"s",frame}))
  const bytes=new Uint8Array(8+header.length+payload.length)
  bytes.set([0x43,0x58,0x44,0x31]);new DataView(bytes.buffer).setUint32(4,header.length)
  bytes.set(header,8);bytes.set(payload,8+header.length);return bytes
}
test("CXD1 offsets honour the source view and retain contiguous payload views",()=>{
  const packet=encode({tiles:[{data:[0,2]},{data:[2,1]}]},[255,0,128])
  const slab=new Uint8Array(packet.length+17);slab.set(packet,9)
  const event=decodeDisplayEvent(slab.subarray(9,9+packet.length))!
  const tiles=(event.frame as {tiles:{data:Uint8Array}[]}).tiles
  assert.deepEqual([...tiles[0]!.data],[255,0]);assert.deepEqual([...tiles[1]!.data],[128])
  assert.equal(tiles[0]!.data.buffer,slab.buffer)
  assert.equal(decodeDisplayEvent(new TextEncoder().encode('{"event":"terminal_output"}')),null)
})
test("CXD1 rejects gaps, overlaps, invalid lengths and uncovered payload bytes",()=>{
  for(const [segments,payload] of [
    [[{data:[1,1]}],[1,2]],[[{data:[0,1]},{data:[0,1]}],[1,2]],
    [[{data:[0,0]}],[]],[[{data:[0,-1]}],[1]],[[{data:[0,1.5]}],[1,2]],
    [[{data:[0,3]}],[1,2]],[[{data:[0,1]}],[1,2]],
  ] as const)assert.throws(()=>decodeDisplayEvent(encode({tiles:segments},[...payload])),/display/)
})
test("CXD1 bounds header length and rejects non-display event headers",()=>{
  for(const length of [0,1,65537,0xffffffff]){
    const bytes=encode({});new DataView(bytes.buffer).setUint32(4,length)
    assert.throws(()=>decodeDisplayEvent(bytes),/display event header/)
  }
  const bad=encode({});bad[8]=0x5b // Invalid JSON header
  assert.throws(()=>decodeDisplayEvent(bad))
  assert.throws(()=>decodeDisplayEvent(encode(null)),/invalid display event/)
})
