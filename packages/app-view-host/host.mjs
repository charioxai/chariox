import { verifyView } from './bundle.mjs';
import { relayCalls } from './call-bridge.mjs';
import { PERMISSIONS, SANDBOX, renderAppDocument } from './document.mjs';

// The host has no conversation data or network connection. Only its embedding
// client may establish the single private port. App window messages are ignored.
// The port outlives mounting: it carries the page's backend calls and host push events.
let attached = false;
addEventListener('message', async event => {
  if (attached || event.source !== parent || event.source === window || event.origin !== location.origin
      || event.data?.type !== 'chariox.app-host.attach' || event.ports.length !== 1) return;
  attached = true;
  const port = event.ports[0];
  try {
    const source = await verifyView(event.data.bundle, event.data.trust);
    const frame = document.createElement('iframe');
    frame.title = 'App'; frame.sandbox = SANDBOX; frame.allow = PERMISSIONS; frame.referrerPolicy = 'no-referrer';
    frame.srcdoc = await renderAppDocument(source, event.data.allowedOrigins);
    const page = new MessageChannel();
    const stopRelay = relayCalls(page.port1, port);
    let tornDown = false;
    addEventListener('pagehide', event => {
      // Keep the relay and ports intact when entering bfcache so Back restores a live view.
      if (event.persisted || tornDown) return;
      tornDown = true;
      stopRelay();
      page.port1.close();
      port.close();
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
