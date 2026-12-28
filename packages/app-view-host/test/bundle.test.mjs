// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import test from 'node:test';
import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import { createPrivateKey, createPublicKey } from 'node:crypto';
import { base64, canonical, digest, encodeView, signingBytes, unbase64, verifyView } from '../bundle.mjs';
import { renderAppDocument } from '../document.mjs';
import { packView } from '../pack.mjs';

const manifest = { schema: 'chariox.app.v2', appContractVersion: 3, publisher: { id: 'com.example', keyId: 'test' }, ui: { entry: 'ui/index.html' } };
const source = { schema: 'chariox.app-view-source.v1', rootId: 'root', script: 'globalThis.executed = true;', style: '' };
const keyPair = await crypto.subtle.generateKey('Ed25519', true, ['sign', 'verify']);

test('browser signing subject and signature agree with the real Rust package golden vector', async () => {
  const vector = JSON.parse(await readFile(new URL('../../app-package/tests/vectors/v2/package.json', import.meta.url)));
  const expected = vector.cases[0].expected;
  const manifest = JSON.parse(expected.manifestBytes), inventory = JSON.parse(expected.inventoryBytes);
  const subject = signingBytes(manifest, inventory);
  assert.equal(new TextDecoder().decode(subject), expected.signingSubject);
  assert.equal(await digest(subject), expected.contentDigest);
  // Public test seed from the Rust vector producer, never a product identity.
  const privateKey = createPrivateKey({ key: Buffer.concat([Buffer.from('302e020100300506032b657004220420', 'hex'), Buffer.alloc(32, 7)]), format: 'der', type: 'pkcs8' });
  const publicBytes = createPublicKey(privateKey).export({ format: 'der', type: 'spki' }).subarray(-32);
  const publicKey = await crypto.subtle.importKey('raw', publicBytes, 'Ed25519', false, ['verify']);
  assert(await crypto.subtle.verify('Ed25519', publicKey, Buffer.from(expected.signatureValue, 'base64'), subject));
});

test('only the authenticated publisher, signing subject and exact signed entry are executable', async () => {
  const packed = await packView(manifest, source, keyPair);
  assert.deepEqual(await verifyView(packed.bundle, packed.trust), source);
  const cases = [
    ['entry bytes', p => { p.bundle.files[0].body_base64 = base64(encodeView({ ...source, script: 'globalThis.attacker = true;' })); }],
    ['signature', p => { p.bundle.signature.value = base64(new Uint8Array(64)); }],
    ['publisher', p => { p.bundle.manifest = canonical({ ...manifest, publisher: { ...manifest.publisher, id: 'attacker' } }); }],
    ['self-asserted key', p => { p.bundle.publicKey = p.trust.publicKey; p.trust.publicKey = base64(new Uint8Array(32)); }],
    ['inventory', p => { const i = JSON.parse(p.bundle.inventory); i.files[0].digest = 'sha256:' + '0'.repeat(64); p.bundle.inventory = canonical(i); }],
    ['missing entry', p => { p.bundle.files = []; }],
    ['extra entry', p => { p.bundle.files.push(p.bundle.files[0]); }],
    ['duplicate control key', p => { p.bundle.manifest = p.bundle.manifest.replace('"appContractVersion":3', '"appContractVersion":1,"appContractVersion":2'); }],
  ];
  for (const [name, corrupt] of cases) {
    const p = structuredClone(packed); corrupt(p);
    await assert.rejects(verifyView(p.bundle, p.trust), undefined, name);
  }
  await assert.rejects(verifyView(packed.bundle, null), /authenticated/);
});

test('source carrier cannot terminate a raw-text HTML element', () => {
  const bytes = encodeView({ ...source, script: 'console.log("</script><script>alert(1)</script>");', style: 'body:before{content:"</style><img src=x>"}' });
  const text = new TextDecoder().decode(bytes);
  assert.equal((text.match(/<script/g) ?? []).length, 1);
  assert.equal((text.match(/<\/script/g) ?? []).length, 1);
});

test('reference-size source verifies without regular-expression stack exhaustion', async () => {
  const large = { ...source, script: '// ' + 'x'.repeat(4 * 1024 * 1024) };
  const packed = await packView(manifest, large, keyPair);
  assert.equal((await verifyView(packed.bundle, packed.trust)).script.length, large.script.length);
});

test('canonical controls reject malformed Unicode and bound JSON recursion like the package verifier', () => {
  for (const value of ['\ud800', '\udfff', { '\ud800': true }, NaN, Infinity, 2 ** 53]) {
    assert.throws(() => canonical(value), /interoperable|limit/);
  }
  let nested = null;
  for (let i = 0; i < 34; i++) nested = [nested];
  assert.throws(() => canonical(nested), /limit/);
  assert.equal(canonical({ '\u{1f600}': 'ok', '\r': '\u20ac' }), '{"\\r":"€","😀":"ok"}');
});

test('the producer rejects a source whose encoded carrier exceeds the delivery budget', () => {
  assert.throws(() => encodeView({ ...source, script: 'x'.repeat(13 * 1024 * 1024) }), /limit/);
});

test('a full signed inventory may include portable license names outside the delivered entry', async () => {
  const packed = await packView(manifest, source, keyPair,
    new Map([['licenses/@scope/LICENSE (MIT).txt', new TextEncoder().encode('MIT notice')]]));
  assert.equal(packed.bundle.files.length, 1);
  assert.deepEqual(await verifyView(packed.bundle, packed.trust), source);
});

test('unbase64 validates canonical RFC 4648 padding in O(1) without re-encoding via btoa', () => {
  const alphabet = 'ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/';
  assert.deepEqual(unbase64(''), new Uint8Array(0));
  assert.throws(() => unbase64('', -1), /Invalid|Non-canonical/);

  for (let i = 0; i < alphabet.length; i += 1) {
    const ch = alphabet[i];
    const pad2 = `A${ch}==`;
    if (i % 16 === 0) {
      assert.equal(base64(unbase64(pad2)), pad2);
    } else {
      assert.throws(() => unbase64(pad2), /Non-canonical App view base64/);
    }
    const pad1 = `AA${ch}=`;
    if (i % 4 === 0) {
      assert.equal(base64(unbase64(pad1)), pad1);
    } else {
      assert.throws(() => unbase64(pad1), /Non-canonical App view base64/);
    }
  }

  for (const bad of ['abc', 'ab=c', 'A===', '====', 'AA-A', 'AA\nA']) {
    assert.throws(() => unbase64(bad), /Invalid App view base64/);
  }
  assert.throws(() => unbase64(base64(new Uint8Array(4)), 3), /Invalid|Non-canonical/);

  const payload = new Uint8Array(4096);
  for (let i = 0; i < payload.length; i += 1) payload[i] = i & 0xff;
  const encoded = base64(payload);
  const originalBtoa = globalThis.btoa;
  let btoaCalls = 0;
  globalThis.btoa = value => { btoaCalls += 1; return originalBtoa(value); };
  try {
    assert.deepEqual(unbase64(encoded), payload);
    assert.equal(btoaCalls, 0, 'unbase64 must not re-encode the decoded buffer with btoa');
  } finally {
    globalThis.btoa = originalBtoa;
  }
});

test('renderAppDocument memoizes static bootstrap and assembly SHA-256 hashes across opens', async () => {
  const originalDigest = crypto.subtle.digest.bind(crypto.subtle);
  let digestCalls = 0;
  const saved = crypto.subtle.digest;
  crypto.subtle.digest = (algorithm, data) => {
    digestCalls += 1;
    return originalDigest(algorithm, data);
  };
  try {
    const first = await renderAppDocument({ ...source, script: 'console.log(1)' });
    const afterFirst = digestCalls;
    const second = await renderAppDocument({ ...source, script: 'console.log(2)' });
    assert.equal(digestCalls - afterFirst, 1, 'second renderAppDocument call must only hash source.script');
    const cspHashes = html => html.match(/'sha256-[A-Za-z0-9+/=]+'/g) ?? [];
    const firstHashes = cspHashes(first);
    const secondHashes = cspHashes(second);
    assert.equal(firstHashes.length, 3);
    assert.equal(secondHashes.length, 3);
    assert.deepEqual(firstHashes.slice(0, 2), secondHashes.slice(0, 2));
    assert.notEqual(firstHashes[2], secondHashes[2]);
  } finally {
    crypto.subtle.digest = saved;
  }
});

test('renderAppDocument reuses the verified base64 payload from verifyView without re-serializing source', async () => {
  const packed = await packView(manifest, source, keyPair);
  const verified = await verifyView(packed.bundle, packed.trust);
  const originalStringify = JSON.stringify;
  let stringifyCalls = 0;
  JSON.stringify = (...args) => {
    stringifyCalls += 1;
    return originalStringify(...args);
  };
  try {
    const html = await renderAppDocument(verified);
    assert.equal(stringifyCalls, 0, 'verified source from verifyView should not be re-serialized in renderAppDocument');
    const match = html.match(/id="app-source">([^<]+)<\/script>/);
    assert.ok(match, 'rendered document contains app-source payload');
    const decoded = JSON.parse(new TextDecoder().decode(unbase64(match[1])));
    assert.deepEqual(decoded, source);
  } finally {
    JSON.stringify = originalStringify;
  }
});

test('renderAppDocument deliverScriptViaPort keeps exact CSP script hash while omitting base64 app-source carrier', async () => {
  const large = { ...source, script: '/*' + 's'.repeat(120_000) + '*/' };
  const selfContained = await renderAppDocument(large);
  const viaPort = await renderAppDocument(large, [], null, { deliverScriptViaPort: true });
  assert.ok(!viaPort.includes('id="app-source"'), 'deliverScriptViaPort must omit base64 app-source blob');
  assert.ok(viaPort.includes('<div id="root"></div>'), 'deliverScriptViaPort mounts the verified root element directly');
  assert.ok(viaPort.includes('data:text/css;base64,'), 'deliverScriptViaPort embeds the stylesheet directly');
  assert.ok(selfContained.length - viaPort.length >= 120_000, `expected script payload omitted from srcdoc (${viaPort.length} vs ${selfContained.length})`);
  const selfHashes = [...selfContained.matchAll(/'sha256-[A-Za-z0-9+/=]+'/g)].map(m => m[0]);
  const portHashes = [...viaPort.matchAll(/'sha256-[A-Za-z0-9+/=]+'/g)].map(m => m[0]);
  assert.equal(portHashes.length, 2, 'CSP permits only bootstrap and the verified App script hash');
  assert.equal(portHashes[0], selfHashes[0], 'bootstrap hash matches');
  assert.equal(portHashes[1], selfHashes[2], 'verified App script hash matches');
});

test('row 2254: verifyViewBytes verifies raw entry bytes directly and rejects tampering or wrong entry path', async () => {
  const { verifyViewBytes } = await import('../bundle.mjs');
  assert.equal(typeof verifyViewBytes, 'function');
  const key = await crypto.subtle.generateKey('Ed25519', true, ['sign', 'verify']);
  const manifest = { schema: 'chariox.app.v2', appContractVersion: 3, publisher: { id: 'com.example', keyId: 'dev' }, ui: { entry: 'ui/index.html' } };
  const source = { schema: 'chariox.app-view-source.v1', rootId: 'app', script: 'console.log(1)', style: '' };
  const packed = await packView(manifest, source, key);
  const raw = unbase64(packed.bundle.files[0].body_base64);
  const controls = { manifest: packed.bundle.manifest, inventory: packed.bundle.inventory, signature: packed.bundle.signature };

  const verified = await verifyViewBytes(controls, 'ui/index.html', raw, packed.trust);
  assert.deepEqual(verified, source);

  const tampered = raw.slice();
  tampered[0] ^= 0xff;
  await assert.rejects(() => verifyViewBytes(controls, 'ui/index.html', tampered, packed.trust), /hash or size mismatch/);
  await assert.rejects(() => verifyViewBytes(controls, 'ui/other.html', raw, packed.trust), /signed self-contained App entry/);
});
