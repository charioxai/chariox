/**
 * Row 961: loads the remote images of the opened conversation through the kernel
 * (chariox.images.load) into `loaded` (url -> outcome). Each address is asked for once per
 * opened conversation, so a failed call never repeats on its own; only outcomes that will not
 * change are kept, so a passing failure is tried again when the conversation reopens or the
 * person clicks Load once (`reset`).
 */
const LASTING_FAILURES = new Set(['not_an_image', 'server_refused', 'not_a_web_address']);

export function keepsImageOutcome(image) {
  return image?.status === 'loaded'
    || image?.status === 'too_large'
    || (image?.status === 'failed' && LASTING_FAILURES.has(image.reason));
}

export function createImageLoader({ call, loaded, render, notify }) {
  const tried = new Set();
  return {
    reset() {
      tried.clear();
    },
    async request(urls) {
      const wanted = urls.filter((url) => !loaded.has(url) && !tried.has(url));
      if (!wanted.length) return;
      for (const url of wanted) tried.add(url);
      try {
        let pending = wanted;
        while (pending.length) {
          const asked = pending.slice(0, 100);
          const res = await call('chariox.images.load', { urls: asked });
          const deferred = [];
          for (const image of res?.images ?? []) {
            if (image.status === 'deferred') deferred.push(image.url);
            else if (keepsImageOutcome(image)) loaded.set(image.url, image);
          }
          // The kernel answers in replies of bounded size; ask again for what did not fit.
          if (deferred.length === asked.length) break;
          pending = [...deferred, ...pending.slice(100)];
          render();
        }
      } catch (err) {
        notify(err?.message || 'Images could not be loaded');
      }
      render();
    },
  };
}
