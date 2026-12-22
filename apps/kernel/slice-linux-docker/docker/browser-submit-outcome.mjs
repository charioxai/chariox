// MP-08/MP-11: a Vault fill that submitted its form succeeded when the page took the submit, including by
// replacing the document. This reports what the page did; the caller finishes the fill's protection.
import { assertNotCancelled } from './browser-controller-actions.mjs';

const NATIVE_NAVIGATION_WAIT_MS = 8000;
const PAGE_HANDLED_WAIT_MS = 1000;
const LOAD_WAIT_MS = 5000;
const POLL_MS = 50;

function sleepWithSignal(ms, signal) {
  assertNotCancelled(signal);
  if (ms <= 0) return Promise.resolve();
  return new Promise((resolve, reject) => {
    const onAbort = () => {
      clearTimeout(timer);
      try { assertNotCancelled(signal); } catch (error) { reject(error); }
    };
    const timer = setTimeout(() => {
      signal?.removeEventListener('abort', onAbort);
      resolve();
    }, ms);
    signal?.addEventListener('abort', onAbort, { once: true });
  });
}

// replaced(): the filled document or field is gone. page(): {url, title, ready} of the top-level page.
export async function awaitSubmitOutcome({ replaced, page, pageHandled, signal, now = Date.now, sleep = sleepWithSignal }) {
  assertNotCancelled(signal);
  const navigationDeadline = now() + (pageHandled ? PAGE_HANDLED_WAIT_MS : NATIVE_NAVIGATION_WAIT_MS);
  let navigated = await replaced();
  while (!navigated && now() < navigationDeadline) {
    assertNotCancelled(signal);
    await sleep(Math.min(POLL_MS, Math.max(0, navigationDeadline - now())), signal);
    assertNotCancelled(signal);
    navigated = await replaced();
  }
  assertNotCancelled(signal);
  const loadDeadline = now() + LOAD_WAIT_MS;
  let state = await page().catch(() => null);
  while (navigated && !state?.ready && now() < loadDeadline) {
    assertNotCancelled(signal);
    await sleep(Math.min(POLL_MS, Math.max(0, loadDeadline - now())), signal);
    assertNotCancelled(signal);
    state = await page().catch(() => null);
  }
  assertNotCancelled(signal);
  if (!state) throw new Error('browser page unavailable after submit');
  return { navigated, url: state.url, title: state.title };
}
