// MP-08/MP-10: protocol 629: the pages this browser profile visited, for the mirror's `:visited` links. Chrome hides
// `:visited` from page script, so only the kernel, which sees the profile's navigations, can tell a visited link.
// Like Chrome's partitioned visited links, a visit counts on the origin that started it (the page whose link was
// followed); a navigation no page started (a typed URL) counts on its own origin. Keys are `<origin> <exact URL>`,
// the most recent 4096, in memory for the life of the kernel browser host.
export const VISITED_LINKS = 4096;
const MAX_REQUESTED = 256;

export class VisitedLinks {
  constructor(limit = VISITED_LINKS) { this.keys = new Set(); this.limit = limit; this.requested = new Map(); this.listeners = new Set(); }
  // The URLs visited from `origin`, for a snapshot of a page on that origin.
  from(origin) {
    const canonical = originOf(origin);
    if (!canonical) return [];
    const prefix = `${canonical} `, out = [];
    for (const key of this.keys) if (key.startsWith(prefix)) out.push(key.slice(prefix.length));
    return out;
  }
  dropTarget(targetId) { this.requested.delete(targetId); }
  record(origin, url) {
    const canonicalOrigin = originOf(origin), canonicalUrl = webUrlOf(url);
    if (!canonicalOrigin || !canonicalUrl) return;
    const key = `${canonicalOrigin} ${canonicalUrl}`, fresh = !this.keys.delete(key);
    this.keys.add(key);
    if (this.keys.size > this.limit) this.keys.delete(this.keys.values().next().value);
    if (fresh) for (const listener of this.listeners) listener(canonicalOrigin, canonicalUrl);
  }
  // CDP Page events of a page target's main frame (its frame id is the target id); `pageUrl` is the page it shows. A
  // page asks for its navigations first (`frameRequestedNavigation`), so a commit without a request of its own was
  // started by no page. A new-tab/new-window request commits in another target: it counts now (downloads do not).
  observe(targetId, message, pageUrl) {
    const params = message?.params;
    if (message?.method === 'Page.frameRequestedNavigation' && params?.frameId === targetId) {
      const origin = originOf(pageUrl);
      if (params.disposition === 'download') {
        this.requested.delete(targetId);
      } else if (params.disposition && params.disposition !== 'currentTab') {
        this.record(origin, params.url);
      } else {
        this.requested.delete(targetId);
        this.requested.set(targetId, { url: params.url, origin });
        if (this.requested.size > MAX_REQUESTED) this.requested.delete(this.requested.keys().next().value);
      }
    } else if (message?.method === 'Page.frameStartedNavigating' && params?.frameId === targetId) {
      const request = this.requested.get(targetId);
      const startedUrl = webUrlOf(params?.url), requestedUrl = webUrlOf(request?.url);
      if (request && startedUrl && requestedUrl && startedUrl !== requestedUrl) {
        this.requested.delete(targetId);
      }
    } else if (message?.method === 'Page.frameStoppedLoading' && params?.frameId === targetId) {
      this.requested.delete(targetId);
    } else if (message?.method === 'Page.frameNavigated' && !params?.frame?.parentId) {
      const frameUrl = typeof params?.frame?.url === 'string' ? params.frame.url : null;
      const request = this.requested.get(targetId);
      this.requested.delete(targetId);
      if (!frameUrl) return;
      const url = `${frameUrl}${typeof params.frame.urlFragment === 'string' ? params.frame.urlFragment : ''}`;
      // A redirected request is visited as asked and as committed (Chrome marks the whole chain).
      if (request) { this.record(request.origin, request.url); this.record(request.origin, url); } else this.record(originOf(url), url);
    } else if (message?.method === 'Page.navigatedWithinDocument' && params?.frameId === targetId) {
      this.requested.delete(targetId);
      this.record(originOf(params?.url), params?.url);
    } else if (message?.method === 'Page.frameStoppedLoading' && params?.frameId === targetId) {
      this.requested.delete(targetId);
    }
  }
}

const originOf = url => {
  if (typeof url !== 'string') return null;
  try {
    const parsed = new URL(url);
    return (parsed.protocol === 'http:' || parsed.protocol === 'https:') && parsed.origin !== 'null' ? parsed.origin : null;
  } catch {
    return null;
  }
};

const webUrlOf = url => {
  if (typeof url !== 'string') return null;
  try {
    const parsed = new URL(url);
    return parsed.protocol === 'http:' || parsed.protocol === 'https:' ? parsed.href : null;
  } catch {
    return null;
  }
};
