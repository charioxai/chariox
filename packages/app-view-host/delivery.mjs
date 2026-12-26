// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// MP-08 / MP-09 / MP-10 / MP-11 — read-only delivery over the client's authenticated RPC.
import { allowedOriginsOf, base64, canonical, digest, MAX_VIEW_BYTES, unbase64, verifyViewBytes, verifyViewControls } from './bundle.mjs';

export const MAX_CHUNK_BYTES = 64 * 1024;
const VERIFIED_GET = Symbol('verifiedGet');
const VERIFIED_SET = Symbol('verifiedSet');

export class AppViewCache {
  #entries = new Map();
  #verified = new Map();
  #bytes = 0;
  constructor(maxBytes = 256 * 1024 * 1024) {
    if (!Number.isSafeInteger(maxBytes) || maxBytes < 0 || maxBytes > 256 * 1024 * 1024) throw new Error('Invalid App cache bound');
    this.maxBytes = maxBytes;
  }
  get(key) {
    const bytes = this.#entries.get(key);
    if (!bytes) return null;
    this.#entries.delete(key); this.#entries.set(key, bytes);
    return bytes.slice();
  }
  delete(key) {
    this.#verified.delete(key);
    const bytes = this.#entries.get(key);
    if (bytes) { this.#bytes -= bytes.length; this.#entries.delete(key); }
  }
  set(key, bytes) {
    this.delete(key);
    if (bytes.length > this.maxBytes) return;
    while (this.#bytes + bytes.length > this.maxBytes) this.delete(this.#entries.keys().next().value);
    this.#entries.set(key, bytes.slice()); this.#bytes += bytes.length;
  }
  [VERIFIED_GET](key) {
    const entry = this.#verified.get(key);
    if (!entry) return null;
    const bytes = this.#entries.get(key);
    if (!bytes || bytes.length !== entry.size) {
      this.#verified.delete(key);
      return null;
    }
    this.#entries.delete(key); this.#entries.set(key, bytes);
    return entry;
  }
  [VERIFIED_SET](key, entry) {
    if (this.#entries.has(key)) this.#verified.set(key, entry);
  }
  purge(kernelOwner, installation) {
    for (const key of this.#entries.keys()) {
      const [owner, app] = JSON.parse(key);
      if (owner === kernelOwner && app === installation) this.delete(key);
    }
  }
}

// The kernel decides the tier from the package signer; a client only follows it.
function tierOf(value) {
  if (value?.kind === 'untrusted' && Object.keys(value).length === 1) return { kind: 'untrusted' };
  if (value?.kind === 'trusted' && Object.keys(value).length === 2 && Array.isArray(value.allowed_origins)) return { kind: 'trusted', allowedOrigins: allowedOriginsOf(value.allowed_origins) };
  throw new Error('Invalid App trust tier');
}

// `admit(tier)` may refuse the view (for example an untrusted App outside Chariox Desktop) before any App byte is read.
export async function loadClientAppView({ rpc, kernelOwner, installationId, cache = new AppViewCache(), admit = () => {}, onProgress = null }) {
  if (typeof kernelOwner !== 'string' || !kernelOwner || typeof installationId !== 'string' || !installationId) throw new Error('Missing authenticated App cache scope');
  const reportProgress = typeof onProgress === 'function' ? onProgress : null;
  const send = async command => {
    const result = await rpc({ ClientAppView: command });
    if (!result?.ClientAppView) throw new Error('App view delivery refused');
    return result.ClientAppView;
  };
  const { Opened: descriptor } = await send({ Open: { installation_id: installationId } });
  if (!descriptor || !/^client-app-[a-f0-9]{32}$/.test(descriptor.view_id)) throw new Error('Invalid App delivery identity');
  const close = () => send({ Close: { view_id: descriptor.view_id } });
  try {
    if (descriptor.installation_id !== installationId || !/^[1-9][0-9]*$/.test(descriptor.generation)
        || !/^sha256:[a-f0-9]{64}$/.test(descriptor.package_digest)) throw new Error('Invalid App delivery binding');
    const tier = tierOf(descriptor.tier);
    await admit(tier);
    const { bundle: controls, trust } = descriptor;
    if (typeof controls?.manifest !== 'string' || typeof controls?.inventory !== 'string'
        || controls.manifest.length > 1024 * 1024 || controls.inventory.length > 1024 * 1024) throw new Error('Invalid App controls');
    const manifest = JSON.parse(controls.manifest), inventory = JSON.parse(controls.inventory);
    const entry = manifest.ui?.entry;
    const expected = inventory.files?.find(file => file.path === entry);
    if (!expected || !Number.isSafeInteger(expected.size) || expected.size < 1 || expected.size > MAX_VIEW_BYTES) throw new Error('App entry exceeds delivery bound');
    const key = canonical([kernelOwner, installationId, descriptor.package_digest, entry, expected.digest]);
    const verifiedHit = typeof cache[VERIFIED_GET] === 'function' ? cache[VERIFIED_GET](key) : null;
    if (verifiedHit && verifiedHit.size === expected.size && verifiedHit.digest === expected.digest) {
      reportProgress?.({ stage: 'verifying', loadedBytes: expected.size, totalBytes: expected.size });
      const verifiedControls = await verifyViewControls(controls, trust);
      if (!verifiedControls.expected || verifiedControls.expected.size !== expected.size || verifiedControls.expected.digest !== expected.digest) {
        throw new Error('App entry hash or size mismatch');
      }
      const bundle = { ...controls, files: [{ path: entry, body_base64: verifiedHit.bodyBase64 }] };
      const { Valid: valid } = await send({ Check: { view_id: descriptor.view_id } });
      if (valid?.view_id !== descriptor.view_id || valid.generation !== descriptor.generation) throw new Error('App delivery generation changed');
      return { descriptor, bundle, trust, tier, close };
    }
    let bytes = cache.get(key);
    if (bytes && (bytes.length !== expected.size || await digest(bytes) !== expected.digest)) { cache.delete(key); bytes = null; }
    if (!bytes) {
      bytes = new Uint8Array(expected.size);
      let loadedBytes = 0;
      const readOne = async (chunkOffset, chunkMax) => {
        const { Chunk: chunk } = await send({ Read: { view_id: descriptor.view_id, offset: chunkOffset, max_bytes: chunkMax } });
        const part = unbase64(chunk?.body_base64, chunkMax);
        if (chunk.view_id !== descriptor.view_id || chunk.offset !== chunkOffset || !part.length
            || chunkOffset + part.length > bytes.length || chunk.eof !== (chunkOffset + part.length === bytes.length)) {
          throw new Error('Invalid App chunk sequence');
        }
        return part;
      };
      reportProgress?.({ stage: 'downloading', loadedBytes: 0, totalBytes: expected.size });
      // Read chunk 0 first so the kernel warms its per-delivery entry cache once before pipelining remaining chunks.
      const firstMax = Math.min(MAX_CHUNK_BYTES, bytes.length);
      const firstPart = await readOne(0, firstMax);
      bytes.set(firstPart, 0);
      loadedBytes += firstPart.length;
      reportProgress?.({ stage: 'downloading', loadedBytes, totalBytes: expected.size });
      if (loadedBytes < bytes.length) {
        if (firstPart.length === MAX_CHUNK_BYTES) {
          const queue = [];
          for (let off = loadedBytes; off < bytes.length; off += MAX_CHUNK_BYTES) {
            queue.push([off, Math.min(MAX_CHUNK_BYTES, bytes.length - off)]);
          }
          let cursor = 0;
          let firstError = null;
          const concurrency = Math.min(6, queue.length);
          const worker = async () => {
            while (!firstError && cursor < queue.length) {
              const [chunkOffset, chunkLen] = queue[cursor++];
              try {
                const part = await readOne(chunkOffset, chunkLen);
                if (part.length !== chunkLen) throw new Error('Invalid App chunk sequence');
                bytes.set(part, chunkOffset);
                loadedBytes += part.length;
                if (!firstError) reportProgress?.({ stage: 'downloading', loadedBytes, totalBytes: expected.size });
              } catch (err) {
                if (!firstError) firstError = err;
                return;
              }
            }
          };
          await Promise.all(Array.from({ length: concurrency }, worker));
          if (firstError) throw firstError;
        } else {
          let offset = loadedBytes;
          while (offset < bytes.length) {
            const max_bytes = Math.min(MAX_CHUNK_BYTES, bytes.length - offset);
            const part = await readOne(offset, max_bytes);
            bytes.set(part, offset);
            offset += part.length;
            loadedBytes = offset;
            reportProgress?.({ stage: 'downloading', loadedBytes, totalBytes: expected.size });
          }
        }
      }
    }
    reportProgress?.({ stage: 'verifying', loadedBytes: bytes.length, totalBytes: expected.size });
    await verifyViewBytes(controls, entry, bytes, trust);
    const bodyBase64 = base64(bytes);
    const bundle = { ...controls, files: [{ path: entry, body_base64: bodyBase64 }] };
    const { Valid: valid } = await send({ Check: { view_id: descriptor.view_id } });
    if (valid?.view_id !== descriptor.view_id || valid.generation !== descriptor.generation) throw new Error('App delivery generation changed');
    cache.set(key, bytes);
    if (typeof cache[VERIFIED_SET] === 'function') {
      cache[VERIFIED_SET](key, { bodyBase64, size: bytes.length, digest: expected.digest });
    }
    return { descriptor, bundle, trust, tier, close };
  } catch (error) { await close().catch(() => {}); throw error; }
}
