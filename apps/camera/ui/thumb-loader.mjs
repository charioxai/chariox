/**
 * Bounded-concurrency, deduplicated media thumbnail loader for the Camera album.
 * Prevents bursting past the App view bridge's MAX_PENDING_CALLS (16) limit,
 * shares in-flight reads across the shutter thumbnail, grid tiles, and lightbox,
 * and retries transient RPC failures without caching broken results.
 */

export function createThumbLoader({
  readMedia,
  maxConcurrency = 2,
  maxRetries = 2,
  retryDelayMs = 150,
  maxCacheEntries = 64,
}) {
  const cache = new Map(); // path -> dataUrl (insertion order used for simple LRU)
  const inFlight = new Map(); // path -> Promise<string | null>
  const queue = [];
  let active = 0;

  function touchCache(key, value) {
    if (cache.has(key)) cache.delete(key);
    cache.set(key, value);
    while (cache.size > maxCacheEntries) {
      const oldest = cache.keys().next().value;
      if (oldest === undefined) break;
      cache.delete(oldest);
    }
  }

  function pump() {
    while (active < maxConcurrency && queue.length > 0) {
      const task = queue.shift();
      active += 1;
      void task().finally(() => {
        active -= 1;
        pump();
      });
    }
  }

  function enqueue(fn) {
    return new Promise((resolve, reject) => {
      queue.push(async () => {
        try {
          resolve(await fn());
        } catch (err) {
          reject(err);
        }
      });
      pump();
    });
  }

  async function fetchWithRetry(item) {
    for (let attempt = 0; attempt <= maxRetries; attempt += 1) {
      try {
        const res = await enqueue(() => readMedia(item.path));
        if (res?.data_base64) {
          const mime = res.item?.mime_type || item.mime_type || 'image/jpeg';
          return `data:${mime};base64,${res.data_base64}`;
        }
      } catch {
        // Retry transient bridge/worker errors up to maxRetries.
      }
      if (attempt < maxRetries) {
        await new Promise((r) => setTimeout(r, retryDelayMs * (attempt + 1)));
      }
    }
    return null;
  }

  return {
    getCached(mediaPath) {
      const hit = cache.get(mediaPath);
      if (!hit) return null;
      touchCache(mediaPath, hit);
      return hit;
    },
    load(item) {
      if (!item || item.kind !== 'photo' || !item.path) return Promise.resolve(null);
      const cached = this.getCached(item.path);
      if (cached) return Promise.resolve(cached);
      const existing = inFlight.get(item.path);
      if (existing) return existing;

      const promise = fetchWithRetry(item).then((url) => {
        if (url) touchCache(item.path, url);
        return url;
      }).finally(() => {
        inFlight.delete(item.path);
      });
      inFlight.set(item.path, promise);
      return promise;
    },
    evict(mediaPath) {
      cache.delete(mediaPath);
    },
  };
}
