// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// MP-08 / MP-09 / MP-10 / MP-11 — supplemental authenticated-delivery regressions.
import test from 'node:test';
import assert from 'node:assert/strict';
import { AppViewCache, loadClientAppView, MAX_CHUNK_BYTES } from '../delivery.mjs';
import { packView } from '../pack.mjs';
import { base64, unbase64 } from '../bundle.mjs';

async function fixture() {
  const key = await crypto.subtle.generateKey('Ed25519', true, ['sign', 'verify']);
  const packed = await packView({ schema: 'chariox.app.v2', appContractVersion: 2,
    publisher: { id: 'com.example', keyId: 'test' }, ui: { entry: 'ui/index.html' } },
  { schema: 'chariox.app-view-source.v1', rootId: 'root', script: '/*' + 'x'.repeat(100000) + '*/', style: '' }, key);
  const bytes = unbase64(packed.bundle.files[0].body_base64);
  const descriptor = { view_id: 'client-app-' + 'a'.repeat(32), installation_id: 'installed', generation: '1',
    package_digest: 'sha256:' + '1'.repeat(64), trust: packed.trust, tier: { kind: 'untrusted' },
    bundle: { manifest: packed.bundle.manifest, inventory: packed.bundle.inventory, signature: packed.bundle.signature } };
  const requests = [];
  const rpc = async ({ ClientAppView: command }) => {
    requests.push(command);
    if (command.Open) return { ClientAppView: { Opened: descriptor } };
    if (command.Check) return { ClientAppView: { Valid: { view_id: descriptor.view_id, generation: descriptor.generation } } };
    if (command.Close) return { ClientAppView: { Closed: { view_id: descriptor.view_id } } };
    const { offset, max_bytes } = command.Read;
    assert(max_bytes > 0 && max_bytes <= MAX_CHUNK_BYTES);
    const end = Math.min(offset + max_bytes, bytes.length);
    return { ClientAppView: { Chunk: { view_id: descriptor.view_id, offset, body_base64: base64(bytes.slice(offset, end)), eof: end === bytes.length } } };
  };
  return { rpc, descriptor, requests, bytes, kernelOwner: 'authenticated-kernel:owner', installationId: 'installed' };
}

test('serial bounded chunks verify before mounting; cache still needs a fresh open and check', async () => {
  const f = await fixture(), cache = new AppViewCache();
  const loaded = await loadClientAppView({ ...f, cache });
  assert(f.requests.filter(row => row.Read).length > 1);
  assert.deepEqual(unbase64(loaded.bundle.files[0].body_base64), f.bytes);
  await loaded.close();
  f.requests.length = 0;
  await (await loadClientAppView({ ...f, cache })).close();
  assert.deepEqual(f.requests.map(row => Object.keys(row)[0]), ['Open', 'Check', 'Close']);
  f.requests.length = 0;
  await (await loadClientAppView({ ...f, cache, kernelOwner: 'other-owner' })).close();
  assert(f.requests.some(row => row.Read));
  cache.purge(f.kernelOwner, f.installationId);
  f.requests.length = 0;
  await (await loadClientAppView({ ...f, cache })).close();
  assert(f.requests.some(row => row.Read));
});

for (const failure of ['offset', 'hash', 'eof', 'generation', 'signature', 'size']) {
  test(`${failure} rejects and closes delivery before returning a mountable bundle`, async () => {
    const f = await fixture();
    if (failure === 'signature') f.descriptor.bundle.signature.value = base64(new Uint8Array(64));
    if (failure === 'size') f.descriptor.bundle.inventory = JSON.stringify({ files: [{ path: 'ui/index.html', size: 17 * 1024 * 1024 }] });
    const rpc = async request => {
      const result = await f.rpc(request);
      const { Chunk: chunk, Valid: valid } = result.ClientAppView;
      if (chunk && failure === 'offset') chunk.offset++;
      if (chunk && failure === 'hash') chunk.body_base64 = base64(new Uint8Array(unbase64(chunk.body_base64).length));
      if (chunk && failure === 'eof') chunk.eof = !chunk.eof;
      if (valid && failure === 'generation') valid.generation = '2';
      return result;
    };
    await assert.rejects(loadClientAppView({ ...f, rpc }));
    assert(f.requests.at(-1).Close);
  });
}

test('the kernel tier reaches the client, and admit can refuse before any App byte is read', async () => {
  const f = await fixture();
  f.descriptor.tier = { kind: 'trusted', allowed_origins: ['https://api.example.com', 'https://cdn.example.com:8443'] };
  const trusted = await loadClientAppView(f);
  assert.deepEqual(trusted.tier, { kind: 'trusted', allowedOrigins: ['https://api.example.com', 'https://cdn.example.com:8443'] });
  await trusted.close();

  const g = await fixture();
  const refusal = Object.assign(new Error('Open Apps in Chariox Desktop.'), { code: 'DESKTOP_REQUIRED' });
  let seen = null;
  await assert.rejects(loadClientAppView({ ...g, admit: tier => { seen = tier; throw refusal; } }), refusal);
  assert.deepEqual(seen, { kind: 'untrusted' });
  assert.deepEqual(g.requests.map(row => Object.keys(row)[0]), ['Open', 'Close']);
});

for (const [name, tier] of [
  ['nothing', undefined],
  ['an unknown kind', { kind: 'chariox' }],
  ['an extra field', { kind: 'untrusted', allowed_origins: [] }],
  ['no origin list', { kind: 'trusted', extra: [] }],
  ['policy injection', { kind: 'trusted', allowed_origins: ["https://a.example.com; script-src *"] }],
  ['a plain http origin', { kind: 'trusted', allowed_origins: ['http://a.example.com'] }],
  ['a wildcard', { kind: 'trusted', allowed_origins: ['https://*.example.com'] }],
  ['a path', { kind: 'trusted', allowed_origins: ['https://a.example.com/x'] }],
  ['a duplicate', { kind: 'trusted', allowed_origins: ['https://a.example.com', 'https://a.example.com'] }],
]) {
  test(`refuses a tier with ${name} and closes the delivery`, async () => {
    const f = await fixture();
    f.descriptor.tier = tier;
    await assert.rejects(loadClientAppView(f), /Invalid App (trust tier|allowed origins)/);
    assert.deepEqual(f.requests.map(row => Object.keys(row)[0]), ['Open', 'Close']);
  });
}

test('bounded LRU copies bytes and evicts old entries', () => {
  const cache = new AppViewCache(3), bytes = new Uint8Array([1, 2]);
  cache.set('a', bytes); bytes[0] = 9;
  assert.equal(cache.get('a')[0], 1);
  const read = cache.get('a'); read[0] = 9;
  assert.equal(cache.get('a')[0], 1);
  cache.set('b', new Uint8Array([3, 4]));
  assert.equal(cache.get('a'), null);
  cache.set('large', new Uint8Array(4));
  assert.equal(cache.get('large'), null);
});

test('verified cache hit skips redundant entry hashing while still enforcing signature checks and reporting cold progress', async () => {
  const f = await fixture(), cache = new AppViewCache();
  const coldEvents = [];
  const first = await loadClientAppView({ ...f, cache, onProgress: event => coldEvents.push(event) });
  await first.close();
  assert.ok(coldEvents.some(e => e.stage === 'downloading' && e.loadedBytes === 0 && e.totalBytes === f.bytes.length));
  assert.ok(coldEvents.some(e => e.stage === 'downloading' && e.loadedBytes === f.bytes.length));
  assert.equal(coldEvents.at(-1)?.stage, 'verifying');

  // Warm cache hit must NOT hash the large entry payload again (only the tiny signing subject).
  const originalDigest = crypto.subtle.digest.bind(crypto.subtle);
  const hashedSizes = [];
  crypto.subtle.digest = (alg, data) => {
    hashedSizes.push(data.byteLength);
    return originalDigest(alg, data);
  };
  try {
    f.requests.length = 0;
    const warmEvents = [];
    const warm = await loadClientAppView({ ...f, cache, onProgress: event => warmEvents.push(event) });
    await warm.close();
    assert.deepEqual(f.requests.map(row => Object.keys(row)[0]), ['Open', 'Check', 'Close']);
    assert.ok(hashedSizes.every(size => size < f.bytes.length), `warm cache hit should not re-hash full entry bytes: ${hashedSizes}`);
    assert.deepEqual(warmEvents, [{ stage: 'verifying', loadedBytes: f.bytes.length, totalBytes: f.bytes.length }]);
  } finally {
    crypto.subtle.digest = originalDigest;
  }

  // Tampered signature still fails closed even when entry bytes are cached.
  const tampered = structuredClone(f.descriptor);
  tampered.bundle.signature.value = base64(new Uint8Array(64));
  await assert.rejects(loadClientAppView({
    ...f,
    cache,
    rpc: async ({ ClientAppView: command }) => {
      if (command.Open) return { ClientAppView: { Opened: tampered } };
      return f.rpc({ ClientAppView: command });
    },
  }), /signature/);
});

test('cold multi-chunk delivery warms chunk 0 first, pipelines remaining reads concurrently, and keeps progress monotonic', async () => {
  const key = await crypto.subtle.generateKey('Ed25519', true, ['sign', 'verify']);
  const packed = await packView(
    { schema: 'chariox.app.v2', appContractVersion: 2, publisher: { id: 'com.example', keyId: 'test' }, ui: { entry: 'ui/index.html' } },
    { schema: 'chariox.app-view-source.v1', rootId: 'root', script: '/*' + 'p'.repeat(400_000) + '*/', style: '' },
    key,
  );
  const bytes = unbase64(packed.bundle.files[0].body_base64);
  const descriptor = {
    view_id: 'client-app-' + 'b'.repeat(32),
    installation_id: 'installed',
    generation: '1',
    package_digest: 'sha256:' + '2'.repeat(64),
    trust: packed.trust,
    tier: { kind: 'untrusted' },
    bundle: { manifest: packed.bundle.manifest, inventory: packed.bundle.inventory, signature: packed.bundle.signature },
  };
  let inFlight = 0;
  let maxInFlight = 0;
  let firstReadSawOverlap = false;
  let readIndex = 0;
  const rpc = async ({ ClientAppView: command }) => {
    if (command.Open) return { ClientAppView: { Opened: descriptor } };
    if (command.Check) return { ClientAppView: { Valid: { view_id: descriptor.view_id, generation: descriptor.generation } } };
    if (command.Close) return { ClientAppView: { Closed: { view_id: descriptor.view_id } } };
    const idx = readIndex++;
    inFlight += 1;
    if (idx === 0 && inFlight > 1) firstReadSawOverlap = true;
    if (inFlight > maxInFlight) maxInFlight = inFlight;
    await new Promise(resolve => setTimeout(resolve, 15));
    inFlight -= 1;
    const { offset, max_bytes } = command.Read;
    const end = Math.min(offset + max_bytes, bytes.length);
    return { ClientAppView: { Chunk: { view_id: descriptor.view_id, offset, body_base64: base64(bytes.slice(offset, end)), eof: end === bytes.length } } };
  };
  const progress = [];
  const loaded = await loadClientAppView({
    rpc,
    kernelOwner: 'authenticated-kernel:owner',
    installationId: 'installed',
    cache: new AppViewCache(),
    onProgress: event => progress.push(event),
  });
  await loaded.close();
  assert.equal(firstReadSawOverlap, false, 'chunk 0 completes first to warm kernel entry cache');
  assert.ok(maxInFlight >= 2, `expected pipelined reads after chunk 0 (maxInFlight=${maxInFlight})`);
  const downloadBytes = progress.filter(e => e.stage === 'downloading').map(e => e.loadedBytes);
  assert.equal(downloadBytes[0], 0);
  assert.equal(downloadBytes.at(-1), bytes.length);
  for (let i = 1; i < downloadBytes.length; i += 1) {
    assert.ok(downloadBytes[i] >= downloadBytes[i - 1], `progress must be monotonic: ${downloadBytes}`);
  }
  assert.deepEqual(unbase64(loaded.bundle.files[0].body_base64), bytes);
});
