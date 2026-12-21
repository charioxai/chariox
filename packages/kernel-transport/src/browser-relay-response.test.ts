// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
import test from 'node:test'
import assert from 'node:assert/strict'
import {RelayFrameReceiver,relayBinaryPayloadBytes} from './browser-relay-frame-transport.js'
import {BrowserKernelFrameRouter} from './browser-kernel-frame-router.js'
import {createRelayKeypair,encryptRelayPayloadWithKeypair,decryptRelayPayload} from './relay-crypto.js'

test('MP08 MP09 MP10 MP11 raw reply chunks correlate and decrypt through the frame router',async()=>{
 const client=await createRelayKeypair(),daemon=await createRelayKeypair(),plaintext=JSON.stringify({KernelBrowser:{result:{packet:'public-'.repeat(20000)}}});
 const encrypted=await encryptRelayPayloadWithKeypair(client.publicKeyBase64,daemon,plaintext),payload=Buffer.from(encrypted.ciphertext,'base64');
 const header=Buffer.from(JSON.stringify({kind:'client_response',request_id:'mirror-request',sender_public_key:encrypted.sender_public_key,nonce:encrypted.nonce})),wire=Buffer.concat([Buffer.from('CXR2'),Buffer.alloc(4),header,payload]);wire.writeUInt32BE(header.length,4);
 const receiver=new RelayFrameReceiver(),acks:string[]=[],delivered:string[]=[];
 const router=new BrowserKernelFrameRouter({handleRelayEvent:async()=>assert.fail('reply cannot enter event admission'),handleRelayResponse:async frame=>{assert.equal(frame.request_id,'mirror-request');assert.equal(frame.encrypted_response!.sender_public_key,daemon.publicKeyBase64);delivered.push(await decryptRelayPayload(client.privateKey,frame.encrypted_response!));},handleSocketClosed:()=>assert.fail(),rejectPending:()=>assert.fail('raw reply must retain response correlation'),pendingCount:()=>1,logTransport:()=>{}});
 for(let offset=0;offset<wire.length;offset+=relayBinaryPayloadBytes){const payload=wire.subarray(offset,offset+relayBinaryPayloadBytes),chunk=Buffer.concat([Buffer.from('CXB1'),Buffer.alloc(12),payload]);chunk.writeUInt32BE(1,4);chunk.writeUInt32BE(offset,8);chunk.writeUInt32BE(wire.length,12);const received=receiver.receive(Uint8Array.from(chunk).buffer,ack=>acks.push(ack));if(received!==null)await router.handle(received,'control');}
 assert.deepEqual(delivered,[plaintext]);assert.equal(JSON.parse(acks.at(-1)!).offset,wire.length);
});
