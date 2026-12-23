import { describe, it } from 'node:test';
import assert from 'node:assert/strict';

import { createImageLoader, keepsImageOutcome } from '../ui/components/image-loader.mjs';

function harness(answer) {
  const calls = [];
  const notices = [];
  let renders = 0;
  const loaded = new Map();
  const loader = createImageLoader({
    call: async (method, input) => {
      calls.push({ method, input });
      return answer(input.urls, calls.length);
    },
    loaded,
    render: () => {
      renders += 1;
      // The reader asks again on every render, as it does in the App.
      void loader.request(['https://a.example/1.png', 'https://a.example/2.png']);
    },
    notify: (text) => notices.push(text),
  });
  return { loader, loaded, calls, notices, renders: () => renders };
}

describe('Remote image loading in the reader (row 961 review)', () => {
  it('asks once when the whole call fails instead of looping', async () => {
    const h = harness(() => {
      throw Object.assign(new Error('This kernel cannot reach the network to load images'), { code: 'NETWORK_UNAVAILABLE' });
    });
    await h.loader.request(['https://a.example/1.png', 'https://a.example/2.png']);
    await new Promise((r) => setImmediate(r));
    assert.equal(h.calls.length, 1, 'one call, no retry loop from render');
    assert.equal(h.notices.length, 1);
    assert.equal(h.loaded.size, 0);
  });

  it('keeps lasting outcomes, drops passing failures and tries those again after reset', async () => {
    const h = harness((urls, n) => ({
      images: urls.map((url) => (url.endsWith('1.png')
        ? { url, status: 'loaded', data_url: 'data:image/png;base64,AA==' }
        : n === 1 ? { url, status: 'failed', reason: 'timeout' } : { url, status: 'too_large', limit_bytes: 1 })),
    }));
    await h.loader.request(['https://a.example/1.png', 'https://a.example/2.png']);
    await new Promise((r) => setImmediate(r));
    assert.equal(h.calls.length, 1, 'a timeout is not asked again by itself');
    assert.deepEqual([...h.loaded.keys()], ['https://a.example/1.png']);
    h.loader.reset();
    await h.loader.request(['https://a.example/1.png', 'https://a.example/2.png']);
    await new Promise((r) => setImmediate(r));
    assert.equal(h.calls.length, 2);
    assert.deepEqual(h.calls[1].input.urls, ['https://a.example/2.png'], 'only the passing failure is tried again');
    assert.equal(h.loaded.get('https://a.example/2.png').status, 'too_large');
  });

  it('tells the person who asked how many pictures are missing, and nobody else', async () => {
    const h = harness((urls) => ({ images: urls.map((url) => ({ url, status: 'failed', reason: url.endsWith('1.png') ? 'server_refused' : 'timeout' })) }));
    const urls = ['https://a.example/1.png', 'https://a.example/2.png'];
    await h.loader.request(urls);
    assert.deepEqual(h.notices, [], 'opening the mail says nothing');
    h.loader.askAgain();
    await h.loader.request(urls);
    await new Promise((r) => setImmediate(r));
    assert.deepEqual(h.notices, ['2 of 2 pictures could not be loaded.']);
    h.loader.askAgain();
    await h.loader.request([urls[0]]);
    assert.equal(h.notices[1], 'The picture could not be loaded.', 'also when the answer is already known');
  });

  it('asks again for deferred images within the same request', async () => {
    const h = harness((urls) => ({
      images: urls.map((url, i) => (i === 0 ? { url, status: 'loaded', data_url: 'data:image/png;base64,AA==' } : { url, status: 'deferred' })),
    }));
    await h.loader.request(['https://a.example/1.png', 'https://a.example/2.png']);
    assert.deepEqual(h.calls.map((c) => c.input.urls), [['https://a.example/1.png', 'https://a.example/2.png'], ['https://a.example/2.png']]);
    assert.equal(h.loaded.size, 2);
  });

  it('knows which outcomes will not change', () => {
    for (const reason of ['not_an_image', 'server_refused', 'not_a_web_address']) assert.ok(keepsImageOutcome({ status: 'failed', reason }));
    for (const reason of ['busy', 'timeout', 'unreachable', 'interrupted', 'empty']) assert.ok(!keepsImageOutcome({ status: 'failed', reason }));
    assert.ok(keepsImageOutcome({ status: 'too_large' }));
    assert.ok(!keepsImageOutcome({ status: 'deferred' }));
  });
});
