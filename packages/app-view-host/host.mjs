// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { verifyView } from './bundle.mjs';
import { THEME, filterThemePayload, relayCalls } from './call-bridge.mjs';
import { PERMISSIONS, SANDBOX, renderAppDocument } from './document.mjs';

// The host has no conversation data or network connection. Only its embedding
// client may establish the single private port. App window messages are ignored.
// The port outlives mounting: it carries the page's backend calls and host push events.
let attached = false;
let dormant = false;
let activated = false;
let srcdocReady = false;
let tornDown = false;
let builtIn = false;
let frame = null;
let page = null;
let port = null;
let portDelivered = false;
let pendingScript = null;
let pendingActivation = null;
let dormantFailure = null;
let stopRelay = () => {};
let stopTheme = () => {};
let contentReadySent = false;
let contentReadyFallbackTimer = null;

function notifyContentReady() {
  if (tornDown || contentReadySent) return;
  contentReadySent = true;
  if (contentReadyFallbackTimer !== null) {
    clearTimeout(contentReadyFallbackTimer);
    contentReadyFallbackTimer = null;
  }
  try { port?.postMessage({ type: 'chariox.app-host.content-ready' }); } catch {}
}

function deliverPortOnce() {
  if (tornDown || !activated || portDelivered || !frame?.contentWindow || !page || pendingScript === null) return;
  portDelivered = true;
  const script = pendingScript;
  pendingScript = null;
  frame.contentWindow.postMessage({ type: 'chariox.app-view.port', script }, '*', [page.port2]);
  contentReadyFallbackTimer = setTimeout(notifyContentReady, 3000);
}

function onFrameReady() {
  srcdocReady = true;
  if (tornDown) return;
  if (activated) {
    deliverPortOnce();
  } else {
    try { port?.postMessage({ type: 'chariox.app-host.dormant-ready' }); } catch {}
  }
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

function activateDormant(nextPort, theme) {
  if (tornDown || !frame || !page || !dormant || activated) {
    try { nextPort?.close(); } catch {}
    return;
  }
  activated = true;
  dormant = false;
  const oldPort = port;
  try { oldPort?.close(); } catch {}
  if (theme && builtIn) {
    const nextTheme = filterThemePayload(theme, { builtIn: true });
    if (nextTheme) {
      document.documentElement.style.colorScheme = nextTheme.base;
      frame.style.colorScheme = nextTheme.base;
    }
  }
  bindPort(nextPort);
  if (srcdocReady) deliverPortOnce();
  port.postMessage({ type: 'chariox.app-host.mounted' });
}

addEventListener('message', async event => {
  if (frame && event.source === frame.contentWindow && event.data?.type === 'chariox.app-view.ready') {
    onFrameReady();
    return;
  }
  if (frame && event.source === frame.contentWindow && event.data?.type === 'chariox.app-view.content-ready') {
    notifyContentReady();
    return;
  }
  if (event.source !== parent || event.source === window || event.origin !== location.origin) return;
  if (event.data?.type === 'chariox.app-host.activate' && event.ports.length === 1) {
    if (dormantFailure !== null) {
      try { event.ports[0]?.postMessage({ type: 'chariox.app-host.failed', reason: dormantFailure }); } catch {}
      try { event.ports[0]?.close(); } catch {}
      return;
    }
    if (!attached || !dormant || activated || tornDown) {
      try { event.ports[0]?.close(); } catch {}
      return;
    }
    if (!frame || !page) {
      if (pendingActivation) {
        try { event.ports[0]?.close(); } catch {}
        return;
      }
      pendingActivation = { port: event.ports[0], theme: event.data.theme ?? null };
      return;
    }
    activateDormant(event.ports[0], event.data.theme ?? null);
    return;
  }
  if (event.data?.type === 'chariox.app-host.reattach-port' && event.ports.length === 1) {
    if (!attached || dormant || tornDown || !frame || !page) return;
    const oldPort = port;
    stopRelay();
    stopTheme();
    try { oldPort?.close(); } catch {}
    bindPort(event.ports[0]);
    port.postMessage({ type: 'chariox.app-host.reattached' });
    return;
  }
  if (event.data?.type === 'chariox.app-host.disconnect-guest') {
    if (!attached || dormant || tornDown || !frame?.contentWindow) return;
    const payload = Number.isSafeInteger(event.data.id) && event.data.id >= 0
      ? { type: 'chariox.app-view.host-disconnected', id: event.data.id }
      : { type: 'chariox.app-view.host-disconnected' };
    try { frame.contentWindow.postMessage(payload, '*'); } catch {}
    return;
  }
  if (attached || event.data?.type !== 'chariox.app-host.attach' || event.ports.length !== 1) return;
  attached = true;
  dormant = event.data.dormant === true;
  activated = !dormant;
  dormantFailure = null;
  port = event.ports[0];
  addEventListener('pagehide', ev => {
    // Keep the relay and ports intact when entering bfcache so Back restores a live view.
    if (ev.persisted || tornDown) return;
    tornDown = true;
    pendingScript = null;
    if (pendingActivation) {
      try { pendingActivation.port?.close(); } catch {}
      pendingActivation = null;
    }
    if (contentReadyFallbackTimer !== null) {
      clearTimeout(contentReadyFallbackTimer);
      contentReadyFallbackTimer = null;
    }
    stopTheme();
    stopRelay();
    try { page?.port1.close(); } catch {}
    try { port?.close(); } catch {}
  });
  try {
    const source = await verifyView(event.data.bundle, event.data.trust);
    const nextFrame = document.createElement('iframe');
    nextFrame.title = 'App'; nextFrame.sandbox = SANDBOX; nextFrame.allow = PERMISSIONS; nextFrame.referrerPolicy = 'no-referrer';
    builtIn = Array.isArray(event.data.allowedOrigins);
    const initialTheme = event.data.theme ? filterThemePayload(event.data.theme, { builtIn }) : null;
    if (initialTheme && builtIn) {
      document.documentElement.style.colorScheme = initialTheme.base;
      nextFrame.style.colorScheme = initialTheme.base;
    }
    nextFrame.srcdoc = await renderAppDocument(source, event.data.allowedOrigins, initialTheme, { deliverScriptViaPort: true, reportsLinks: builtIn });
    if (tornDown) return;
    frame = nextFrame;
    page = new MessageChannel();
    pendingScript = source.script;
    if (!dormant) bindPort(port);
    // Deliver as soon as bootstrap signals ready, with load as fallback if an older document does not signal early.
    frame.addEventListener('load', onFrameReady, { once: true });
    document.body.append(frame);
    if (dormant) {
      if (pendingActivation) {
        const queued = pendingActivation;
        pendingActivation = null;
        activateDormant(queued.port, queued.theme);
      }
    } else {
      port.postMessage({ type: 'chariox.app-host.mounted' });
    }
  } catch (error) {
    const reason = error instanceof Error ? error.message : 'App view verification failed';
    dormant = false;
    dormantFailure = reason;
    port.postMessage({ type: 'chariox.app-host.failed', reason });
    port.close();
    if (pendingActivation) {
      try { pendingActivation.port.postMessage({ type: 'chariox.app-host.failed', reason }); } catch {}
      try { pendingActivation.port.close(); } catch {}
      pendingActivation = null;
    }
  }
});
parent.postMessage({ type: 'chariox.app-host.ready' }, location.origin);
