import { verifyView } from './bundle.mjs';
import { THEME, filterThemePayload, relayCalls } from './call-bridge.mjs';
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
    const isBuiltIn = Array.isArray(event.data.allowedOrigins);
    const initialTheme = event.data.theme ? filterThemePayload(event.data.theme, { builtIn: isBuiltIn }) : null;
    if (initialTheme && isBuiltIn) {
      document.documentElement.style.colorScheme = initialTheme.base;
      frame.style.colorScheme = initialTheme.base;
    }
    frame.srcdoc = await renderAppDocument(source, event.data.allowedOrigins, initialTheme);
    const page = new MessageChannel();
    const stopRelay = relayCalls(page.port1, port, { includeBuiltinTheme: isBuiltIn });
    const onThemeMessage = msg => {
      if (isBuiltIn && msg.data?.type === THEME) {
        const nextTheme = filterThemePayload(msg.data, { builtIn: true });
        if (nextTheme) {
          document.documentElement.style.colorScheme = nextTheme.base;
          frame.style.colorScheme = nextTheme.base;
        }
      }
    };
    port.addEventListener('message', onThemeMessage);
    addEventListener('pagehide', () => {
      port.removeEventListener('message', onThemeMessage);
      stopRelay();
      page.port1.close();
      port.close();
    }, { once: true });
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
