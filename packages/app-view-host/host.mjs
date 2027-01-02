// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { verifyView } from './bundle.mjs';
import { THEME, filterThemePayload, relayCalls } from './call-bridge.mjs';
import { PERMISSIONS, SANDBOX, renderAppDocument } from './document.mjs';

// The host has no conversation data or network connection. Only its embedding
// client may establish the single private port. App window messages are ignored.
// The port outlives mounting: it carries the page's backend calls and host push events.
let attached = false;
let tornDown = false;
let builtIn = false;
let frame = null;
let page = null;
let port = null;
let stopRelay = () => {};
let stopTheme = () => {};
let contentReadySent = false;
let contentReadyFallbackTimer = null;
let lastUserActivityAt = 0;

function notifyContentReady() {
  if (tornDown || contentReadySent) return;
  contentReadySent = true;
  if (contentReadyFallbackTimer !== null) {
    clearTimeout(contentReadyFallbackTimer);
    contentReadyFallbackTimer = null;
  }
  try { port?.postMessage({ type: 'chariox.app-host.content-ready' }); } catch {}
}

// Serves the page's calls over `nextPort` and, for a built-in App, mirrors theme pushes onto the frame.
// A reattached port gets the same wiring as the first one.
function bindPort(nextPort) {
  port = nextPort;
  stopRelay = relayCalls(page.port1, nextPort, { includeBuiltinTheme: builtIn });
  const onThemeMessage = msg => {
    if (!builtIn || msg.data?.type !== THEME) return;
    const nextTheme = filterThemePayload(msg.data, { builtIn: true });
    if (!nextTheme) return;
    document.documentElement.style.colorScheme = nextTheme.base;
    frame.style.colorScheme = nextTheme.base;
  };
  nextPort.addEventListener('message', onThemeMessage);
  stopTheme = () => nextPort.removeEventListener('message', onThemeMessage);
}

addEventListener('message', async event => {
  if (frame && event.source === frame.contentWindow && event.data?.type === 'chariox.app-view.content-ready') {
    notifyContentReady();
    return;
  }
  if (frame && event.source === frame.contentWindow && event.data?.type === 'chariox.app-view.user-activity') {
    const now = Date.now();
    if (!tornDown && now - lastUserActivityAt >= 100) {
      lastUserActivityAt = now;
      try { port?.postMessage({ type: 'chariox.app-host.user-activity' }); } catch {}
    }
    return;
  }
  if (event.source !== parent || event.source === window || event.origin !== location.origin) return;
  if (event.data?.type === 'chariox.app-host.reattach-port' && event.ports.length === 1) {
    if (!attached || tornDown || !frame || !page) return;
    const oldPort = port;
    stopRelay();
    stopTheme();
    try { oldPort?.close(); } catch {}
    bindPort(event.ports[0]);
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
    builtIn = Array.isArray(event.data.allowedOrigins);
    const initialVisible = event.data.visible !== false;
    const initialTheme = event.data.theme ? filterThemePayload(event.data.theme, { builtIn }) : null;
    if (initialTheme && builtIn) {
      document.documentElement.style.colorScheme = initialTheme.base;
      nextFrame.style.colorScheme = initialTheme.base;
    }
    nextFrame.srcdoc = await renderAppDocument(source, event.data.allowedOrigins, initialTheme, { deliverScriptViaPort: true, reportsLinks: builtIn });
    frame = nextFrame;
    page = new MessageChannel();
    bindPort(port);
    addEventListener('pagehide', ev => {
      // Keep the relay and ports intact when entering bfcache so Back restores a live view.
      if (ev.persisted || tornDown) return;
      tornDown = true;
      if (contentReadyFallbackTimer !== null) {
        clearTimeout(contentReadyFallbackTimer);
        contentReadyFallbackTimer = null;
      }
      stopTheme();
      stopRelay();
      page.port1.close();
      try { port?.close(); } catch {}
    });
    // The page's bootstrap listens before any App script runs, so the load event cannot outrun it.
    frame.addEventListener('load', () => {
      if (tornDown) return;
      frame.contentWindow.postMessage({ type: 'chariox.app-view.port', script: source.script, visible: initialVisible }, '*', [page.port2]);
      contentReadyFallbackTimer = setTimeout(notifyContentReady, 6500);
    }, { once: true });
    document.body.append(frame);
    port.postMessage({ type: 'chariox.app-host.mounted' });
  } catch (error) {
    port.postMessage({ type: 'chariox.app-host.failed', reason: error instanceof Error ? error.message : 'App view verification failed' });
    port.close();
  }
});
parent.postMessage({ type: 'chariox.app-host.ready' }, location.origin);
