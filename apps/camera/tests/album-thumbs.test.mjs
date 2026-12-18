import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import test from 'node:test';
import { fileURLToPath, pathToFileURL } from 'node:url';

const cameraDir = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');

test('thumb loader bounds concurrent camera_read_media calls well below MAX_PENDING_CALLS', async () => {
  const { createThumbLoader } = await import(pathToFileURL(path.join(cameraDir, 'ui/thumb-loader.mjs')).href);
  let active = 0;
  let maxActive = 0;
  let totalCalls = 0;

  const loader = createThumbLoader({
    maxConcurrency: 2,
    retryDelayMs: 5,
    readMedia: async (mediaPath) => {
      totalCalls += 1;
      active += 1;
      maxActive = Math.max(maxActive, active);
      await new Promise((r) => setTimeout(r, 8));
      active -= 1;
      return {
        item: { mime_type: 'image/jpeg' },
        data_base64: Buffer.from(`img:${mediaPath}`).toString('base64'),
      };
    },
  });

  const items = Array.from({ length: 20 }, (_, i) => ({
    kind: 'photo',
    path: `/Pictures/Camera/IMG_${i}.jpg`,
    mime_type: 'image/jpeg',
  }));

  const urls = await Promise.all(items.map((item) => loader.load(item)));
  assert.equal(totalCalls, 20);
  assert.ok(maxActive <= 2, `expected <= 2 concurrent read_media calls, observed ${maxActive}`);
  assert.equal(maxActive, 2, 'uses full allowed concurrency of 2');
  for (let i = 0; i < items.length; i += 1) {
    assert.ok(urls[i]?.startsWith('data:image/jpeg;base64,'), `item ${i} loaded`);
  }
});

test('thumb loader deduplicates concurrent requests for the same path and caches hits', async () => {
  const { createThumbLoader } = await import(pathToFileURL(path.join(cameraDir, 'ui/thumb-loader.mjs')).href);
  let calls = 0;

  const loader = createThumbLoader({
    maxConcurrency: 2,
    readMedia: async () => {
      calls += 1;
      await new Promise((r) => setTimeout(r, 15));
      return { item: { mime_type: 'image/jpeg' }, data_base64: 'AAAA' };
    },
  });

  const item = { kind: 'photo', path: '/Pictures/Camera/IMG_1.jpg', mime_type: 'image/jpeg' };
  const [a, b, c] = await Promise.all([loader.load(item), loader.load(item), loader.load(item)]);
  assert.equal(calls, 1, 'simultaneous shutter + tile + lightbox requests share one RPC');
  assert.equal(a, 'data:image/jpeg;base64,AAAA');
  assert.equal(b, a);
  assert.equal(c, a);
  assert.equal(loader.getCached(item.path), a);

  // Subsequent load returns cached URL with zero extra calls.
  assert.equal(await loader.load(item), a);
  assert.equal(calls, 1);

  // Evict clears cache so next load re-reads.
  loader.evict(item.path);
  assert.equal(loader.getCached(item.path), null);
  assert.equal(await loader.load(item), a);
  assert.equal(calls, 2);
});

test('thumb loader retries transient read failures and never caches permanent failure', async () => {
  const { createThumbLoader } = await import(pathToFileURL(path.join(cameraDir, 'ui/thumb-loader.mjs')).href);
  let attempts = 0;

  const loader = createThumbLoader({
    maxConcurrency: 2,
    maxRetries: 2,
    retryDelayMs: 5,
    readMedia: async (mediaPath) => {
      attempts += 1;
      if (mediaPath.includes('flaky') && attempts === 1) {
        throw new Error('TOO_MANY_PENDING_CALLS');
      }
      if (mediaPath.includes('broken')) {
        throw new Error('camera_media_too_large');
      }
      return { item: { mime_type: 'image/jpeg' }, data_base64: 'BBBB' };
    },
  });

  const flaky = { kind: 'photo', path: '/Pictures/Camera/flaky.jpg', mime_type: 'image/jpeg' };
  const okUrl = await loader.load(flaky);
  assert.equal(okUrl, 'data:image/jpeg;base64,BBBB', 'recovered after transient failure');
  assert.equal(attempts, 2);

  const broken = { kind: 'photo', path: '/Pictures/Camera/broken.jpg', mime_type: 'image/jpeg' };
  const failed = await loader.load(broken);
  assert.equal(failed, null);
  assert.equal(loader.getCached(broken.path), null, 'failure is not permanently cached');
});

test('app.mjs uses bounded thumbLoader and never leaves an img element in the gallery without a loaded src', () => {
  const app = fs.readFileSync(path.join(cameraDir, 'ui/app.mjs'), 'utf8');
  assert.match(app, /import \{ createThumbLoader \} from '\.\/thumb-loader\.mjs';/);
  assert.match(app, /const thumbLoader = createThumbLoader\(/);
  assert.match(app, /thumbLoader\.load\(/);
  assert.match(app, /gallery-card-placeholder/);
  assert.match(app, /gallery-card-media/, 'mounts photo tiles in a dedicated media slot so .gallery-card-badge stays intact');
  assert.match(app, /full\.item\?\.mime_type \|\| full\.mime_type/, 'reads nested item.mime_type on 1280px lightbox preview');
  assert.match(app, /max_dimension:\s*THUMB_MAX_DIMENSION/);
  assert.match(app, /max_dimension:\s*LIGHTBOX_MAX_DIMENSION/);
  assert.doesNotMatch(app, /const img = document\.createElement\('img'\);\s*img\.alt = item\.name;\s*const cached = state\.thumbCache\.get/s);
});

test('runtime camera_read_media uses deviceCamera.readMediaPreview when max_dimension is provided', () => {
  const runtime = fs.readFileSync(path.join(cameraDir, 'runtime/index.mjs'), 'utf8');
  assert.match(runtime, /typeof deviceCamera\.readMediaPreview === 'function'/);
  assert.match(runtime, /deviceCamera\.readMediaPreview\(path,\s*\{\s*maxDimension\s*\}\)/);
});
