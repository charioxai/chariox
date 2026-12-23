// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
// actual WebCrypto; cache reuse cannot bypass authentication.
import test from 'node:test'
import assert from 'node:assert/strict'
import {createRelayKeypair,encryptRelayPayloadWithKeypair,decryptRelayPayload} from './relay-crypto.js'

test('concurrent receive reuses one derived key and authenticates every nonce/ciphertext',async()=>{
 const receiver=await createRelayKeypair(),sender=await createRelayKeypair()
 const first=await encryptRelayPayloadWithKeypair(receiver.publicKeyBase64,sender,'first'),second=await encryptRelayPayloadWithKeypair(receiver.publicKeyBase64,sender,'second')
 const original=crypto.subtle.deriveBits,descriptor=Object.getOwnPropertyDescriptor(crypto.subtle,'deriveBits');let calls=0
 Object.defineProperty(crypto.subtle,'deriveBits',{configurable:true,value:(...args:Parameters<SubtleCrypto['deriveBits']>)=>{calls++;return Reflect.apply(original,crypto.subtle,args)}})
 try{
  assert.deepEqual(await Promise.all([decryptRelayPayload(receiver.privateKey,first),decryptRelayPayload(receiver.privateKey,second)]),['first','second'])
  assert.equal(calls,1,'same recipient/sender must coalesce even concurrent derivation')
  const corrupted=Buffer.from(first.ciphertext,'base64');corrupted[0]=corrupted[0]!^1
  await assert.rejects(decryptRelayPayload(receiver.privateKey,{...first,ciphertext:corrupted.toString('base64')}))
  assert.equal(await decryptRelayPayload(receiver.privateKey,second),'second');assert.equal(calls,1)
 }finally{if(descriptor)Object.defineProperty(crypto.subtle,'deriveBits',descriptor);else Reflect.deleteProperty(crypto.subtle,'deriveBits')}
})

// a cached peer must never cross recipient keys or retain failed derivations.
test('key cache isolates recipients and retries rejected peer material',async()=>{
 const first=await createRelayKeypair(),second=await createRelayKeypair(),sender=await createRelayKeypair()
 const payload=await encryptRelayPayloadWithKeypair(first.publicKeyBase64,sender,'recipient-one')
 assert.equal(await decryptRelayPayload(first.privateKey,payload),'recipient-one')
 await assert.rejects(decryptRelayPayload(second.privateKey,payload))
 const invalid={...payload,sender_public_key:'invalid-public-key'}
 await assert.rejects(decryptRelayPayload(first.privateKey,invalid))
 await assert.rejects(decryptRelayPayload(first.privateKey,invalid))
 const secondPayload=await encryptRelayPayloadWithKeypair(second.publicKeyBase64,sender,'recipient-two')
 assert.equal(await decryptRelayPayload(second.privateKey,secondPayload),'recipient-two')
})

// rotating senders cannot retain an unbounded recipient key cache.
test('recipient key cache evicts old peers without affecting authenticated delivery',async()=>{
 const receiver=await createRelayKeypair(),payloads=[]
 for(let n=0;n<9;n++)payloads.push(await encryptRelayPayloadWithKeypair(receiver.publicKeyBase64,await createRelayKeypair(),String(n)))
 const original=crypto.subtle.deriveBits,descriptor=Object.getOwnPropertyDescriptor(crypto.subtle,'deriveBits');let calls=0
 Object.defineProperty(crypto.subtle,'deriveBits',{configurable:true,value:(...args:Parameters<SubtleCrypto['deriveBits']>)=>{calls++;return Reflect.apply(original,crypto.subtle,args)}})
 try{
  for(let n=0;n<9;n++)assert.equal(await decryptRelayPayload(receiver.privateKey,payloads[n]!),String(n))
  assert.equal(calls,9)
  assert.equal(await decryptRelayPayload(receiver.privateKey,payloads[8]!),'8');assert.equal(calls,9)
  assert.equal(await decryptRelayPayload(receiver.privateKey,payloads[0]!),'0');assert.equal(calls,10,'oldest sender must derive again after the bounded cache fills')
 }finally{if(descriptor)Object.defineProperty(crypto.subtle,'deriveBits',descriptor);else Reflect.deleteProperty(crypto.subtle,'deriveBits')}
})
