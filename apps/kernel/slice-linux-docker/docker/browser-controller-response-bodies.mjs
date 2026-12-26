// MP-08/MP-10/MP-11 M2: metadata for responses this exact renderer loaded.
// Bodies stay in Chromium until requested. No new fetch, headers or credentials.
const MAX = 4096;
export const MAX_RESPONSE_BODY_BYTES = 4 * 1024 * 1024;
// Chromium's default response cache is much larger than our reader. Keep two
// readable bodies per session; eviction already uses the ordinary resource path.
export const responseBufferLimits = Object.freeze({
  maxResourceBufferSize: MAX_RESPONSE_BODY_BYTES,
  maxTotalBufferSize: 2 * MAX_RESPONSE_BODY_BYTES,
});
const key = (...parts) => JSON.stringify(parts);
const url = value => typeof value === 'string' && value.length <= 8192 && /^https?:\/\//.test(value);
const cacheableStatus = status => status === undefined || (status >= 200 && status < 300 && status !== 204 && status !== 205 && status !== 206) || status === 304;
const cacheableMethod = method => method !== 'HEAD' && method !== 'OPTIONS';
export class BrowserResponseBodies {
  constructor() { this.requests = new Map(); this.loaded = new Map(); this.frames = new Map(); this.fontListeners = new Set(); }
  clear() { this.requests.clear(); this.loaded.clear(); this.frames.clear(); }
  drop(sessionId) {
    for (const [id, entry] of this.requests) if (entry.sessionId === sessionId) this.requests.delete(id);
    for (const [id, entry] of this.loaded) if (entry.sessionId === sessionId) this.loaded.delete(id);
    for (const [id, entry] of this.frames) if (entry.sessionId === sessionId) this.frames.delete(id);
  }
  purgeDescendants(sessionId, ancestorId) {
    const doomed = [];
    for (const [fk, entry] of this.frames) {
      if (entry.sessionId !== sessionId || entry.frameId === ancestorId) continue;
      for (let at = entry.parentId, depth = 0; at && depth < 64; depth++) {
        if (at === ancestorId) { doomed.push(fk); break; }
        at = this.frames.get(key(sessionId, at))?.parentId ?? null;
      }
    }
    for (const fk of doomed) this.frames.delete(fk);
  }
  sameOriginChildren(world) {
    const sessionId = world?.sessionId, topId = world?.frame?.id, documentId = world?.documentId ?? world?.frame?.loaderId;
    if (typeof sessionId !== 'string' || typeof topId !== 'string' || !documentId) return [];
    const top = this.frames.get(key(sessionId, topId));
    if (!top || top.loaderId !== documentId) return [];
    const topOrigin = top.securityOrigin;
    if (!topOrigin || topOrigin === '://' || topOrigin === 'null') return [];
    const out = [];
    for (const entry of this.frames.values()) {
      if (entry.sessionId !== sessionId || entry.frameId === topId || !entry.loaderId) continue;
      let cur = entry, ok = false;
      for (let depth = 0; cur && depth < 64; depth++) {
        if (cur.frameId === topId) { ok = cur.loaderId === documentId; break; }
        if (!cur.loaderId) break;
        const same = cur.securityOrigin === topOrigin || cur.url === 'about:srcdoc' || cur.url === 'about:blank';
        if (!same || !cur.parentId) break;
        cur = this.frames.get(key(sessionId, cur.parentId)) ?? null;
      }
      if (ok) out.push({ frameId: entry.frameId, loaderId: entry.loaderId });
    }
    return out;
  }
  trimFrames() {
    while (this.frames.size > MAX) {
      let victim = null;
      for (const [fk, entry] of this.frames) if (entry.parentId) { victim = fk; break; }
      this.frames.delete(victim ?? this.frames.keys().next().value);
    }
  }
  seedFrameTree(sessionId, frameTree) {
    const top = frameTree?.frame;
    if (typeof sessionId !== 'string' || typeof top?.id !== 'string' || typeof top?.loaderId !== 'string') return;
    const existingTop = this.frames.get(key(sessionId, top.id));
    if (existingTop?.loaderId && existingTop.loaderId !== top.loaderId) return;
    const walk = (node, parentId, depth) => {
      const f = node?.frame;
      if (!f || typeof f.id !== 'string' || depth >= 64) return;
      const fk = key(sessionId, f.id), prev = this.frames.get(fk);
      if (!prev?.loaderId) {
        this.frames.delete(fk);
        this.frames.set(fk, {
          sessionId,
          frameId: f.id,
          parentId: typeof f.parentId === 'string' ? f.parentId : (prev?.parentId ?? parentId ?? null),
          loaderId: typeof f.loaderId === 'string' ? f.loaderId : null,
          securityOrigin: typeof f.securityOrigin === 'string' ? f.securityOrigin : null,
          url: typeof f.url === 'string' ? f.url : null,
        });
        this.trimFrames();
      }
      for (const child of node.childFrames ?? []) walk(child, f.id, depth + 1);
    };
    walk(frameTree, null, 0);
  }
  observe(message) {
    const { sessionId, method, params: p } = message ?? {};
    if (typeof sessionId !== 'string') return;
    if (method === 'Page.frameAttached' && typeof p?.frameId === 'string' && typeof p?.parentFrameId === 'string') {
      const fk = key(sessionId, p.frameId), prev = this.frames.get(fk);
      this.frames.delete(fk);
      this.frames.set(fk, { sessionId, frameId: p.frameId, parentId: p.parentFrameId, loaderId: prev?.loaderId ?? null, securityOrigin: prev?.securityOrigin ?? null, url: prev?.url ?? null });
      this.trimFrames();
      return;
    }
    if (method === 'Page.frameNavigated' && typeof p?.frame?.id === 'string') {
      const f = p.frame, fk = key(sessionId, f.id), prev = this.frames.get(fk);
      if (typeof f.loaderId === 'string' && prev?.loaderId !== f.loaderId) this.purgeDescendants(sessionId, f.id);
      this.frames.delete(fk);
      this.frames.set(fk, {
        sessionId,
        frameId: f.id,
        parentId: typeof f.parentId === 'string' ? f.parentId : (prev?.parentId ?? null),
        loaderId: typeof f.loaderId === 'string' ? f.loaderId : (prev?.loaderId ?? null),
        securityOrigin: typeof f.securityOrigin === 'string' ? f.securityOrigin : null,
        url: typeof f.url === 'string' ? f.url : null,
      });
      this.trimFrames();
      return;
    }
    if (method === 'Page.frameDetached' && typeof p?.frameId === 'string') {
      this.purgeDescendants(sessionId, p.frameId);
      this.frames.delete(key(sessionId, p.frameId));
      return;
    }
    if (typeof p?.requestId !== 'string') return;
    const id = key(sessionId, p.requestId);
    if (method === 'Network.requestWillBeSent' || method === 'Network.responseReceived') {
      const entry = this.requests.get(id) ?? { sessionId, requestId: p.requestId, urls: new Set() };
      const address = p.request?.url ?? p.response?.url;
      if (url(address) && entry.urls.size < 8) entry.urls.add(address);
      if (typeof p.request?.method === 'string') entry.method = p.request.method.toUpperCase();
      if (typeof p.response?.status === 'number') entry.status = p.response.status;
      if (typeof p.frameId === 'string') entry.frameId = p.frameId;
      if (typeof p.loaderId === 'string') entry.loaderId = p.loaderId;
      if (typeof p.type === 'string') entry.type = p.type;
      this.requests.delete(id); this.requests.set(id, entry);
      if (this.requests.size > MAX) this.requests.delete(this.requests.keys().next().value);
    } else if (method === 'Network.loadingFinished') {
      const entry = this.requests.get(id); this.requests.delete(id);
      if (!entry || !entry.frameId || !entry.loaderId || !cacheableMethod(entry.method) || !cacheableStatus(entry.status)) return;
      for (const address of entry.urls) {
        const lookup = key(sessionId, entry.frameId, entry.loaderId, address);
        this.loaded.delete(lookup); this.loaded.set(lookup, entry);
        if (this.loaded.size > MAX) this.loaded.delete(this.loaded.keys().next().value);
      }
      if (entry.type === 'Font' && this.fontListeners.size) {
        for (const listener of this.fontListeners) listener(sessionId, entry.frameId, entry.loaderId);
      }
    } else if (method === 'Network.loadingFailed') this.requests.delete(id);
  }
  // Row 342 F3: the stylesheets this document has finished loading, known from Network events (the browser's, not the
  // page's: a page busy with its own load does not delay the list), so their bodies can be read before the snapshot names them.
  stylesheets(world, limit = 16) {
    const documentId = world.documentId ?? world.frame?.loaderId, out = [];
    if (!documentId || typeof world.frame?.id !== 'string') return out;
    const allowed = new Set([key(world.frame.id, documentId)]);
    for (const child of this.sameOriginChildren(world)) allowed.add(key(child.frameId, child.loaderId));
    for (const [lookup, entry] of this.loaded) {
      if (entry.type !== 'Stylesheet' || entry.sessionId !== world.sessionId || !allowed.has(key(entry.frameId, entry.loaderId))) continue;
      const address = JSON.parse(lookup)[3];
      if (!out.includes(address)) out.push(address);
      if (out.length >= limit) break;
    }
    return out;
  }
  // The renderer answers a body between two pieces of the page's own work. The fonts a loading document has finished are asked
  // for ahead, so `read` finds the answer there instead of waiting for another gap.
  askFonts(world, limit = 16) {
    const documentId = world.documentId ?? world.frame?.loaderId;
    let asked = 0;
    for (const entry of this.loaded.values()) {
      if (entry.type !== 'Font' || entry.sessionId !== world.sessionId || entry.frameId !== world.frame?.id || entry.loaderId !== documentId) continue;
      if (++asked > limit) break;
      entry.ahead ??= world.connection.send('Network.getResponseBody', { requestId: entry.requestId }, world.sessionId).catch(() => null);
    }
  }
  forgetFonts(world) { for (const entry of this.loaded.values()) if (entry.sessionId === world.sessionId) entry.ahead = undefined; }
  isLoading(world, address) {
    const documentId = world?.documentId ?? world?.frame?.loaderId;
    if (!documentId || typeof world?.frame?.id !== 'string') return false;
    const allowed = new Set([key(world.frame.id, documentId)]);
    for (const child of this.sameOriginChildren(world)) allowed.add(key(child.frameId, child.loaderId));
    for (const entry of this.requests.values()) {
      if (entry.sessionId === world.sessionId && allowed.has(key(entry.frameId, entry.loaderId)) && entry.urls.has(address)) return true;
    }
    return false;
  }
  hasLoaded(world, address) {
    const documentId = world?.documentId ?? world?.frame?.loaderId;
    if (!documentId || typeof world?.frame?.id !== 'string') return false;
    const candidates = [{ frameId: world.frame.id, loaderId: documentId }, ...this.sameOriginChildren(world)];
    for (const candidate of candidates) {
      if (this.loaded.has(key(world.sessionId, candidate.frameId, candidate.loaderId, address))) return true;
    }
    return false;
  }
  async read(world, address, maxBytes = MAX_RESPONSE_BODY_BYTES) {
    const documentId = world.documentId ?? world.frame?.loaderId;
    if (!documentId || typeof world.frame?.id !== 'string') return null;
    const candidates = [{ frameId: world.frame.id, loaderId: documentId }, ...this.sameOriginChildren(world).reverse()];
    for (const candidate of candidates) {
      const lookup = key(world.sessionId, candidate.frameId, candidate.loaderId, address), entry = this.loaded.get(lookup);
      if (!entry) continue;
      try {
        const reply = await entry.ahead ?? await world.connection.send('Network.getResponseBody', { requestId: entry.requestId }, world.sessionId);
        if (this.loaded.get(lookup) !== entry || typeof reply.body !== 'string') continue;
        const encoding = reply.base64Encoded ? 'base64' : 'utf8';
        if (Buffer.byteLength(reply.body, encoding) > maxBytes) return null;
        return Buffer.from(reply.body, encoding);
      } catch {
        // Evicted response: try another live same-origin frame or fall back to ordinary resource read.
        continue;
      }
    }
    return null;
  }
}
