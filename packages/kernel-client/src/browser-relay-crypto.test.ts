import assert from 'node:assert/strict';
import test from 'node:test';
import * as browser from './browser-relay-crypto.js';
import * as native from './relay-crypto.js';
import { decodeTerminalOutput } from './terminal-output-wire.js';

test('terminal output rejects malformed ranges before exposing any records', () => {
  const frame = (header: unknown, payload = Buffer.alloc(3)) => {
    const json = Buffer.from(JSON.stringify(header)), length = Buffer.alloc(4);
    length.writeUInt32BE(json.length);
    return Buffer.concat([Buffer.from('CXT1'), length, json, payload]);
  };
  for (const bytes of [
    Buffer.from('CXT1'), Buffer.from('CXT1\0\0\0\xff'),
    frame(null), frame({event: 'runtime_notices', records: []}),
    frame({event: 'terminal_output', records: [null]}),
    ...[[1, 2], [0, -1], [0, 4], [0, 1.5], [0, 3, 0], [0, 2]].map(bytes =>
      frame({event: 'terminal_output', records: [{bytes}]})),
    frame({event: 'terminal_output', records: [{bytes: [0, 2]}, {bytes: [1, 1]}]}),
  ]) assert.throws(() => decodeTerminalOutput(bytes));
});

test('terminal output crosses encrypted browser and native relay boundaries as raw bytes', async () => {
  const data = Buffer.from('terminal: café ✓\u001b[31m\r\n'.repeat(256));
  const header = Buffer.from(JSON.stringify({event: 'terminal_output', records: [
    {kind: 'provider_output', bytes: [0, data.length]},
    {kind: 'provider_status', bytes: [data.length, 0]},
  ]}));
  const length = Buffer.alloc(4); length.writeUInt32BE(header.length);
  const wire = Buffer.concat([Buffer.from('CXT1'), length, header, data]);
  const expected = {event: 'terminal_output', records: [
    {kind: 'provider_output', bytes: Array.from(data)},
    {kind: 'provider_status', bytes: []},
  ]};
  const recipient = await browser.createRelayKeypair();
  const encrypted = native.encryptRelayPayload(recipient.publicKeyBase64, wire);
  assert.deepEqual(await browser.decryptRelayEvent(recipient.privateKey, encrypted.payload,
    encrypted.payload.sender_public_key), expected);
  const nativeRecipient = native.createRelayKeypair();
  const nativeEncrypted = native.encryptRelayPayload(nativeRecipient.publicKeyBase64, wire);
  assert.deepEqual(JSON.parse(native.decryptRelayPayload(nativeRecipient.privateKey, nativeEncrypted.payload)), expected);
  assert(wire.length < data.length + 256);
});

test('browser pairing fingerprints match the kernel encoded-key contract', async () => {
  // Literal shared with terminal_pairings.rs, not a locally recomputed hash.
  assert.equal(await browser.relayPublicKeyThumbprint('public-key'),
    '43a46f1d081d270130e2210a1de59f9715de033307d068edc65a335b27e95d3d');
});

test('a paired browser sender keeps its identity across consent requests', async () => {
  const sender = await browser.createRelayKeypair();
  const recipient = native.createRelayKeypair();
  const first = await browser.encryptRelayPayload(recipient.publicKeyBase64, 'prepare', sender);
  const second = await browser.encryptRelayPayload(recipient.publicKeyBase64, 'approve', sender);

  assert.equal(first.payload.sender_public_key, sender.publicKeyBase64);
  assert.equal(second.payload.sender_public_key, sender.publicKeyBase64);
  assert.notEqual(first.payload.nonce, second.payload.nonce);
  assert.equal(native.decryptRelayPayload(recipient.privateKey, first.payload), 'prepare');
  assert.equal(native.decryptRelayPayload(recipient.privateKey, second.payload), 'approve');
});

test('browser relay private keys cannot be exported for storage or logging', async () => {
  const sender = await browser.createRelayKeypair();
  assert.equal(Buffer.from(sender.publicKeyBase64, 'base64').length, 65);
  assert.equal(sender.privateKey.extractable, false);
  await assert.rejects(crypto.subtle.exportKey('jwk', sender.privateKey));
  await assert.rejects(crypto.subtle.exportKey('pkcs8', sender.privateKey));
});

test('ordinary requests keep independent ephemeral sender identities', async () => {
  const recipient = native.createRelayKeypair();
  const first = await browser.encryptRelayPayload(recipient.publicKeyBase64, 'first');
  const second = await browser.encryptRelayPayload(recipient.publicKeyBase64, 'second');
  assert.notEqual(first.payload.sender_public_key, second.payload.sender_public_key);
  assert.equal(native.decryptRelayPayload(recipient.privateKey, first.payload), 'first');
  assert.equal(native.decryptRelayPayload(recipient.privateKey, second.payload), 'second');
});

test('concurrent paired requests use fresh nonces and decrypt native replies', async () => {
  const sender = await browser.createRelayKeypair();
  const recipient = native.createRelayKeypair();
  const requests = await Promise.all(Array.from({ length: 32 }, (_, index) =>
    browser.encryptRelayPayload(recipient.publicKeyBase64, `request-${index}`, sender)));

  assert.equal(new Set(requests.map(({ payload }) => payload.nonce)).size, 32);
  for (const [index, { keypair, payload }] of requests.entries()) {
    assert.equal(payload.sender_public_key, sender.publicKeyBase64);
    assert.equal(Buffer.from(payload.nonce, 'base64').length, 12);
    assert.equal(native.decryptRelayPayload(recipient.privateKey, payload), `request-${index}`);
    const reply = native.encryptRelayPayload(payload.sender_public_key, Buffer.from(`reply-${index}`));
    assert.equal(await browser.decryptRelayPayload(keypair.privateKey, reply.payload), `reply-${index}`);
  }
});

test('browser encryption and native decryption preserve the existing relay envelope', async () => {
  const recipient = native.createRelayKeypair();
  const encrypted = await browser.encryptRelayPayload(recipient.publicKeyBase64, 'fixture: café ✓');
  assert.deepEqual(Object.keys(encrypted.payload).sort(), ['ciphertext','nonce','sender_public_key']);
  assert.equal(native.decryptRelayPayload(recipient.privateKey,encrypted.payload),'fixture: café ✓');
});

test('native encryption and browser decryption use the same relay contract', async () => {
  const recipient = await browser.createRelayKeypair();
  const encrypted = native.encryptRelayPayload(recipient.publicKeyBase64,Buffer.from('fixture-response'));
  assert.equal(await browser.decryptRelayPayload(recipient.privateKey,encrypted.payload),'fixture-response');
});

test('paired decryption rejects an authentic envelope from a different sender', async () => {
  const client = await browser.createRelayKeypair();
  const kernel = await browser.createRelayKeypair();
  const impostor = native.encryptRelayPayload(client.publicKeyBase64, Buffer.from('forged-consent'));
  // Valid encryption to the client's public key alone is not kernel identity.
  await assert.rejects(browser.decryptRelayPayload(client.privateKey, impostor.payload,
    kernel.publicKeyBase64), { message: 'relay sender identity mismatch' });
  const legitimate = await browser.encryptRelayPayload(client.publicKeyBase64, 'source_authorized', kernel);
  assert.equal(await browser.decryptRelayPayload(client.privateKey, legitimate.payload,
    kernel.publicKeyBase64), 'source_authorized');
  // Claiming the trusted public key without its private key must still fail GCM.
  await assert.rejects(browser.decryptRelayPayload(client.privateKey,
    { ...impostor.payload, sender_public_key: kernel.publicKeyBase64 }, kernel.publicKeyBase64));
});

test('ciphertext modification and wrong recipient keys are rejected', async () => {
  const recipient = await browser.createRelayKeypair();
  const encrypted = await browser.encryptRelayPayload(recipient.publicKeyBase64,'fixture-secret');
  const bytes = Buffer.from(encrypted.payload.ciphertext,'base64');
  bytes[0] = bytes[0]! ^ 1;
  await assert.rejects(browser.decryptRelayPayload(recipient.privateKey,{
    ...encrypted.payload,ciphertext:bytes.toString('base64'),
  }));
  const other = await browser.createRelayKeypair();
  await assert.rejects(browser.decryptRelayPayload(other.privateKey,encrypted.payload));
});

test('MP-08/MP-10 protocol 466 display events expose raw contiguous payload views', () => {
  const encode = (header: unknown, payload: number[]) => {
    const json = new TextEncoder().encode(JSON.stringify(header))
    const bytes = new Uint8Array(8 + json.length + payload.length)
    bytes.set([0x43, 0x58, 0x44, 0x31])
    new DataView(bytes.buffer).setUint32(4, json.length)
    bytes.set(json, 8)
    bytes.set(payload, 8 + json.length)
    return bytes
  }
  const frame = (tiles: unknown[]) => ({ event: 'kernel_browser_frame', subscription_id: 's', frame: { kind: 'tiles', moves: [[0, 1, 4, 1, -1]], tiles } })
  const event = browser.decodeDisplayEvent(encode(frame([{ format: 'webp', data: [0, 3] }, { format: 'png', data: [3, 1] }]), [1, 2, 3, 4]))
  const tiles = (event?.frame as { tiles: { data: Uint8Array }[] }).tiles
  assert.deepEqual([...tiles[0]!.data], [1, 2, 3])
  assert.deepEqual([...tiles[1]!.data], [4])
  assert.equal(browser.decodeDisplayEvent(new TextEncoder().encode('{"event":"terminal_output"}')), null)
  for (const [tiles, payload] of [
    [[{ data: [1, 2] }], [0, 1, 2]],
    [[{ data: [0, 2] }], [0, 1, 2]],
    [[{ data: [0, 4] }], [0, 1, 2]],
    [[{ data: [0, 0] }], []],
  ] as const) {
    assert.throws(() => browser.decodeDisplayEvent(encode(frame([...tiles]), [...payload])), /display/)
  }
  assert.throws(() => browser.decodeDisplayEvent(encode({ event: 'other', frame: {} }, [])), /display event/)
})


test('MP-08/MP-10/MP-11 peer96 binary relay events retain authenticated ciphertext and reject bad bounds', async () => {
  const receiver = await browser.createRelayKeypair();
  const sender = native.createRelayKeypair();
  const payload = new native.RelayClientIdentity(sender.privateKey).encrypt(receiver.publicKeyBase64, Buffer.from('{"event":"terminal_output"}'));
  const raw = Buffer.from(payload.ciphertext, 'base64');
  const header = Buffer.from(JSON.stringify({ kind:'client_event', subscription_id:'s', event_id:17, sender_public_key:payload.sender_public_key, nonce:payload.nonce }));
  const prefix = Buffer.alloc(8); prefix.write('CXR1'); prefix.writeUInt32BE(header.length, 4);
  const wire = Buffer.concat([prefix, header, raw]);
  const decoded = browser.decodeBinaryRelayEvent(wire);
  assert.equal(decoded.event_id, 17);
  assert.equal(decoded.encrypted_event.ciphertext instanceof Uint8Array, true);
  assert.deepEqual(await browser.decryptRelayEvent(receiver.privateKey, decoded.encrypted_event, sender.publicKeyBase64), { event:'terminal_output' });
  await assert.rejects(browser.decryptRelayEvent(receiver.privateKey, decoded.encrypted_event, 'wrong-sender'), /sender identity/);
  const corrupted = wire.slice(); corrupted[corrupted.length-1] = corrupted[corrupted.length-1]! ^ 1;
  await assert.rejects(browser.decryptRelayEvent(receiver.privateKey, browser.decodeBinaryRelayEvent(corrupted).encrypted_event, sender.publicKeyBase64));
  const excessive = wire.slice(); excessive.writeUInt32BE(4097,4);
  assert.throws(() => browser.decodeBinaryRelayEvent(excessive), /bounds/);
  assert.throws(() => browser.decodeBinaryRelayEvent(wire.subarray(0,8+header.length+15)), /bounds/);
});


test('MP-08/MP-10 binary negotiation failure propagates without silently changing transport', async () => {
  const original = globalThis.WebSocket;
  const offers: unknown[][] = [];
  class Socket {
    onopen?: () => void; onerror?: () => void; binaryType=''; protocol=''; closed=false;
    constructor(url:string, protocols?:string[]) {
      offers.push([url,protocols]);
      queueMicrotask(() => { if(protocols)this.onerror?.();else this.onopen?.() });
    }
    close(){this.closed=true}
  }
  globalThis.WebSocket = Socket as unknown as typeof WebSocket;
  try {
    await assert.rejects(browser.connectRelaySocket('wss://example/relay'),/relay handshake failed/);
    assert.deepEqual(offers, [['wss://example/relay?chariox_transport=chunks-v2',['chariox-relay-binary-v98']]]);
  } finally { globalThis.WebSocket=original }
});


test('MP-08/MP-09/MP-10/MP-11 negotiated browser connections reassemble and acknowledge raw events before decoding', async()=>{
 const originalSocket=globalThis.WebSocket,receipts:string[]=[];
 class Socket {
  onopen?:()=>void;onerror?:()=>void;binaryType='';
  constructor(url:string,protocols?:string[]){assert.equal(url,'wss://example/relay?chariox_transport=chunks-v2');assert.deepEqual(protocols,['chariox-relay-binary-v98']);queueMicrotask(()=>this.onopen?.())}
  close(){} send(frame:string){receipts.push(frame)}
 }
 globalThis.WebSocket=Socket as unknown as typeof WebSocket;
 try{
  const connection=await browser.connectRelaySocket('wss://example/relay');assert.equal(connection.socket.binaryType,'arraybuffer');
  const header={kind:'client_event',subscription_id:'display',event_id:1,sender_public_key:'opaque',nonce:'AAAAAAAAAAAAAAAA'},metadata=new TextEncoder().encode(JSON.stringify(header)),payload=new Uint8Array(100*1024).fill(0xfe),event=new Uint8Array(8+metadata.length+payload.length);
  event.set(new TextEncoder().encode('CXR1'));new DataView(event.buffer).setUint32(4,metadata.length);event.set(metadata,8);event.set(payload,8+metadata.length);
  let complete:ReturnType<typeof connection.receive>=null;
  for(let offset=0;offset<event.length;offset+=16368){
   const part=event.subarray(offset,offset+16368),wire=new Uint8Array(16+part.length),view=new DataView(wire.buffer);
   wire.set(new TextEncoder().encode('CXB1'));view.setUint32(4,1);view.setUint32(8,offset);view.setUint32(12,event.length);wire.set(part,16);
   complete=connection.receive(wire.buffer);
   if(offset+part.length<event.length)assert.equal(complete,null);
  }
  assert(complete&&typeof complete==='object'&&complete.kind==='client_event');assert.deepEqual(complete.encrypted_event.ciphertext,payload);
  assert.equal(JSON.parse(receipts.at(-1)!).offset,event.length);
 }finally{globalThis.WebSocket=originalSocket}
});

test('MP08 MP09 MP10 MP11 connection reassembles raw RPC response and decrypts its correlated payload',async()=>{
 const original=globalThis.WebSocket,acks:string[]=[];
 class FakeSocket {
  binaryType='';onopen:(()=>void)|null=null;onerror:(()=>void)|null=null;
  constructor(url:string,protocols?:string[]){assert.equal(url,'wss://example/relay?chariox_transport=chunks-v2');assert.deepEqual(protocols,['chariox-relay-binary-v98']);queueMicrotask(()=>this.onopen?.())}
  send(text:string){acks.push(text)}close(){}
 }
 globalThis.WebSocket=FakeSocket as unknown as typeof WebSocket;
 try{
  const client=await browser.createRelayKeypair(),daemon=await browser.createRelayKeypair(),plain=JSON.stringify({KernelBrowser:{result:{packet:'public-'.repeat(20000)}}});
  const encrypted=(await browser.encryptRelayPayload(client.publicKeyBase64,plain,daemon)).payload;
  const header=Buffer.from(JSON.stringify({kind:'client_response',request_id:'mirror-request',sender_public_key:encrypted.sender_public_key,nonce:encrypted.nonce})),wire=Buffer.concat([Buffer.from('CXR2'),Buffer.alloc(4),header,Buffer.from(encrypted.ciphertext,'base64')]);wire.writeUInt32BE(header.length,4);
  const connection=await browser.connectRelaySocket('wss://example/relay');let received:ReturnType<typeof connection.receive>=null;
  for(let offset=0;offset<wire.length;offset+=16368){const part=wire.subarray(offset,offset+16368),chunk=Buffer.concat([Buffer.from('CXB1'),Buffer.alloc(12),part]);chunk.writeUInt32BE(1,4);chunk.writeUInt32BE(offset,8);chunk.writeUInt32BE(wire.length,12);received=connection.receive(Uint8Array.from(chunk).buffer);}
  assert(received&&typeof received!=='string'&&received.kind==='client_response');assert.equal(received.request_id,'mirror-request');assert.equal(await browser.decryptRelayPayload(client.privateKey,received.encrypted_response,daemon.publicKeyBase64),plain);assert.equal(JSON.parse(acks.at(-1)!).offset,wire.length);
 }finally{globalThis.WebSocket=original}
});

 test('MP08 MP09 MP10 MP11 CXR2 protocol722 snapshot and strict routing header', async()=>{
 const metadata=Buffer.from(JSON.stringify({kind:'client_response',request_id:'request',sender_public_key:'opaque-key',nonce:'abcdefghijklmnop'}));
 const wire=Buffer.concat([Buffer.from('CXR2'),Buffer.alloc(4),metadata,Buffer.alloc(16,0xfe)]);wire.writeUInt32BE(metadata.length,4);
 const {createHash}=await import('node:crypto');assert.equal(createHash('sha256').update(wire).digest('hex'),'1e9f9c294223a05c70682865f1740e9812b62316ca82c048a7fd9be2c92f4889');
 assert.equal(browser.decodeBinaryRelayResponse(wire).request_id,'request');
 for(const broken of [wire.subarray(0,wire.length-1),Buffer.from(wire)]) { if(broken.length===wire.length)broken[3]=49;assert.throws(()=>browser.decodeBinaryRelayResponse(broken)); }
 });


test('MP-08 polled terminal replies also cross the native and browser decrypt boundaries as raw bytes', async () => {
  const data = Buffer.from([0, 255, 27, 10]);
  const header = Buffer.from(JSON.stringify({TerminalOutput: {records: [{bytes: [0, data.length]}]}}));
  const length = Buffer.alloc(4); length.writeUInt32BE(header.length);
  const wire = Buffer.concat([Buffer.from('CXT1'), length, header, data]);
  const expected = {TerminalOutput: {records: [{bytes: Array.from(data)}]}};
  const recipient = await browser.createRelayKeypair();
  const encrypted = native.encryptRelayPayload(recipient.publicKeyBase64, wire);
  assert.deepEqual(JSON.parse(await browser.decryptRelayPayload(recipient.privateKey, encrypted.payload)), expected);
  const nativeRecipient = native.createRelayKeypair();
  const sealed = native.encryptRelayPayload(nativeRecipient.publicKeyBase64, wire);
  assert.deepEqual(JSON.parse(native.decryptRelayPayload(nativeRecipient.privateKey, sealed.payload)), expected);
});

test('MP-11 binary relay and display event decoders reject null/non-object headers, bad UTF-8, and malformed segment lists cleanly', () => {
  const mk = (magic: string, headerBytes: Uint8Array, payload = new Uint8Array(16)) => {
    const out = new Uint8Array(8 + headerBytes.length + payload.length);
    out.set(new TextEncoder().encode(magic));
    new DataView(out.buffer).setUint32(4, headerBytes.length);
    out.set(headerBytes, 8);
    out.set(payload, 8 + headerBytes.length);
    return out;
  };
  for (const bad of [
    new TextEncoder().encode('null'),
    new TextEncoder().encode('[]'),
    new TextEncoder().encode('{bad'),
    new Uint8Array([0xff, 0xfe, 0xfd]),
  ]) {
    assert.throws(() => browser.decodeBinaryRelayEvent(mk('CXR1', bad)), /invalid binary relay event header/);
  }
  for (const bad of [
    new TextEncoder().encode('null'),
    new TextEncoder().encode('[]'),
    new TextEncoder().encode('{bad'),
    new Uint8Array([0xff, 0xfe, 0xfd]),
  ]) {
    assert.throws(() => browser.decodeDisplayEvent(mk('CXD1', bad, new Uint8Array(0))), /invalid display event/);
  }
  assert.throws(() => browser.decodeDisplayEvent(mk('CXD1', new TextEncoder().encode(JSON.stringify({ event: 'kernel_browser_frame', frame: [] })), new Uint8Array(0))), /invalid display event/);
  assert.throws(() => browser.decodeDisplayEvent(mk('CXD1', new TextEncoder().encode(JSON.stringify({ event: 'kernel_browser_frame', frame: { tiles: 'not-array' } })), new Uint8Array(0))), /invalid display segment/);
  assert.throws(() => browser.decodeDisplayEvent(mk('CXD1', new TextEncoder().encode(JSON.stringify({ event: 'kernel_browser_frame', frame: { tiles: [[]] } })), new Uint8Array(0))), /invalid display segment/);
  assert.throws(() => browser.decodeDisplayEvent(mk('CXD1', new TextEncoder().encode(JSON.stringify({ event: 'kernel_browser_frame', frame: { data: [0, 2, 99] } })), new Uint8Array([1, 2]))), /invalid display segment/);
});

test('MP-11 decodeTerminalOutput rejects bad UTF-8, invalid JSON, and malformed RoomTerminal/KernelBrowser shapes with invalid terminal output event', () => {
  const mk = (headerBytes: Uint8Array, payload = new Uint8Array(0)) => {
    const out = new Uint8Array(8 + headerBytes.length + payload.length);
    out.set(new TextEncoder().encode('CXT1'));
    new DataView(out.buffer).setUint32(4, headerBytes.length);
    out.set(headerBytes, 8);
    out.set(payload, 8 + headerBytes.length);
    return out;
  };
  for (const bad of [
    mk(new TextEncoder().encode('{bad')),
    mk(new Uint8Array([0xff, 0xfe, 0xfd])),
    mk(new TextEncoder().encode(JSON.stringify({ RoomTerminal: { result: { result: 'snapshot', snapshot: { screen_ansi_base64: [0, 0], screen_text: [0, 2], scrollback_text: [2, 0] } } } })), new Uint8Array([0xff, 0xfe])),
    mk(new TextEncoder().encode(JSON.stringify({ KernelBrowser: { result: { resources: 'not-array' } } }))),
  ]) {
    assert.throws(() => decodeTerminalOutput(bad), /invalid terminal output event/);
  }
});
