import { verifyView } from './bundle.mjs';
import { relayCalls } from './call-bridge.mjs';
import { PERMISSIONS, SANDBOX, renderAppDocument } from './document.mjs';

// The host has no conversation data or network connection. Only its embedding
// client may establish the single private port. App window messages are ignored.
// The port outlives mounting: it carries the page's backend calls and host push events.
let attached = false;
let tornDown = false;
let frame = null;
let page = null;
let port = null;
let stopRelay = () => {};
addEventListener('message', async event => {
  if (event.source !== parent || event.source === window || event.origin !== location.origin) return;
  if (event.data?.type === 'chariox.app-host.reattach-port' && event.ports.length === 1) {
    if (!attached || tornDown || !frame || !page) return;
    const oldPort = port;
    const nextPort = event.ports[0];
    stopRelay();
    try { oldPort?.close(); } catch {}
    port = nextPort;
    stopRelay = relayCalls(page.port1, port);
    port.postMessage({ type: 'chariox.app-host.reattached' });
    return;
  }
  if (event.data?.type === 'chariox.app-host.disconnect-guest') {
    if (!attached || tornDown || !frame?.contentWindow) return;
    const payload = Number.isSafeInteger(event.data.id) && event.data.id >= 0
      ? { type: 'chariox.app-view.host-disconnected', id: event.data.id }
      : { type: 'chariox.app-view.host-disconnected' };
    try { frame.contentWindow.postMessage(payload, '*'); } catch {}
    return;
  }
  if (attached || event.data?.type !== 'chariox.app-host.attach' || event.ports.length !== 1) return;
  attached = true;
  port = event.ports[0];
  try {
    const source = await verifyView(event.data.bundle, event.data.trust);
    const nextFrame = document.createElement('iframe');
    nextFrame.title = 'App'; nextFrame.sandbox = SANDBOX; nextFrame.allow = PERMISSIONS; nextFrame.referrerPolicy = 'no-referrer';
    nextFrame.srcdoc = await renderAppDocument(source, event.data.allowedOrigins);
    const nextPage = new MessageChannel();
    frame = nextFrame;
    page = nextPage;
    stopRelay = relayCalls(page.port1, port);
    addEventListener('pagehide', ev => {
      // Keep the relay and ports intact when entering bfcache so Back restores a live view.
      if (ev.persisted || tornDown) return;
      tornDown = true;
      stopRelay();
      page.port1.close();
      try { port?.close(); } catch {}
    });
    // The page's bootstrap listens before any App script runs, so the load event cannot outrun it.
    frame.addEventListener('load', () => frame.contentWindow.postMessage({ type: 'chariox.app-view.port' }, '*', [page.port2]), { once: true });
    document.body.append(frame);
    port.postMessage({ type: 'chariox.app-host.mounted' });
  } catch (error) {
    port.postMessage({ type: 'chariox.app-host.failed', reason: error instanceof Error ? error.message : 'App view verification failed' });
    port.close();
  }
});
parent.postMessage({ type: 'chariox.app-host.ready' }, location.origin);
