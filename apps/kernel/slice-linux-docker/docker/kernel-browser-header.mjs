// MP-08/MP-10: presentation hints only; these reads never admit input or pixels.
const empty = () => ({ can_go_back: null, can_go_forward: null, back_url: null, forward_url: null, favicon_png_base64: null });
const FIRST_RETRY_MS = 50;
const MAX_RETRY_MS = 5000;
const MAX_ENTRY_DOC_TARGETS = 64;
const MAX_ENTRY_DOCS_PER_TARGET = 128;

export function validFaviconPngBase64(value) {
  return typeof value === 'string' && value.length >= 44 && value.length <= 21848 && /^iVBORw0KGgo[A-Za-z0-9+/]*={0,2}$/.test(value)
    ? value
    : null;
}

export function liveCommittedDocumentId(browser, targetId) {
  const doc = browser?.committedPageDocument?.(targetId)?.document_id
    ?? browser?.currentPageFrame?.(targetId)?.frame?.loaderId
    ?? browser?.documentIdsByTarget?.get?.(targetId);
  return typeof doc === 'string' && doc ? doc : null;
}

export function recordHistoryEntryDocument(browser, targetId, entryId, documentId) {
  if (!browser || !targetId || !Number.isInteger(entryId) || typeof documentId !== 'string' || !documentId) return;
  const byTarget = (browser.historyEntryDocumentsByTarget ??= new Map());
  let docs = byTarget.get(targetId);
  if (!docs) {
    if (byTarget.size >= MAX_ENTRY_DOC_TARGETS) byTarget.delete(byTarget.keys().next().value);
    docs = new Map();
    byTarget.set(targetId, docs);
  }
  docs.delete(entryId);
  docs.set(entryId, documentId);
  while (docs.size > MAX_ENTRY_DOCS_PER_TARGET) docs.delete(docs.keys().next().value);
}

export function knownCrossDocumentHistoryUrl(browser, targetId, candidateEntry, currentUrl, currentDocumentId) {
  const candidate = candidateEntry?.url;
  if (typeof candidate !== 'string' || !candidate || candidate.length > 8192) return null;
  if (typeof currentDocumentId !== 'string' || !currentDocumentId || !Number.isInteger(candidateEntry?.id)) return null;
  const knownDoc = browser?.historyEntryDocumentsByTarget?.get(targetId)?.get(candidateEntry.id);
  // Suppress speculative previews unless the destination entry was observed under a different document_id
  // (rules out same-document pushState path changes and unknown/restored entries).
  if (!knownDoc || knownDoc === currentDocumentId) return null;
  try {
    const parsed = new URL(candidate);
    if (!['http:', 'https:'].includes(parsed.protocol) || parsed.username || parsed.password) return null;
  } catch { return null; }
  if (typeof currentUrl === 'string' && candidate.split('#')[0] === currentUrl.split('#')[0]) return null;
  return candidate;
}

export class BrowserHeaderState {
  constructor(changed, { tabHistory = null, isDeferred = null, isLazyDeferred = null, isFrozen = null, deferredFavicon = null, onHistoryChanged = null, onFaviconChanged = null } = {}) {
    this.changed = changed;
    this.tabHistory = tabHistory;
    this.isDeferred = isDeferred;
    this.isLazyDeferred = isLazyDeferred;
    this.isFrozen = isFrozen;
    this.deferredFavicon = deferredFavicon;
    this.onHistoryChanged = onHistoryChanged;
    this.onFaviconChanged = onFaviconChanged;
    this.tabs = new Map();
  }
  clear() { this.tabs.clear(); }
  invalidate(tabId) {
    const entry = this.tabs.get(tabId);
    if (entry) {
      entry.checked = -Infinity;
      entry.iconChecked = -Infinity;
    }
  }
  read(tab) { return this.tabs.get(tab.tab_id)?.value ?? empty(); }
  history(tabId) { return this.tabs.get(tabId)?.history; }
  commit(id, entry, patch) {
    if (this.tabs.get(id) !== entry) return;
    const changed = Object.entries(patch).some(([key, value]) => entry.value[key] !== value);
    Object.assign(entry.value, patch); if (changed) this.changed();
  }
  // Chrome refuses the history of a page it is just putting in place ("Not attached to an active page"), and a
  // change during the read retires its answer. The event for that page has already woken the viewer, so without
  // this its Back button stays grey until something else happens in the browser.
  askAgain(id, entry) {
    entry.retry = setTimeout(() => {
      if (this.tabs.get(id) !== entry) return;
      entry.checked = -Infinity;
      this.changed();
    }, entry.retryMs);
    entry.retry.unref();
    entry.retryMs = Math.min(entry.retryMs * 2, MAX_RETRY_MS);
  }
  update(tabs, active, browser, groups) {
    const live = new Set(tabs.map(tab => tab.tab_id));
    for (const id of this.tabs.keys()) if (!live.has(id)) this.tabs.delete(id);
    if (!browser) return;
    for (const tab of tabs) {
      const key = JSON.stringify([tab.target_id, tab.document_id, tab.url]);
      let entry = this.tabs.get(tab.tab_id);
      if (entry?.key !== key) { entry = { key, checked: -Infinity, iconChecked: -Infinity, historyPending: false, iconPending: false, retry: null, retryMs: FIRST_RETRY_MS, value: empty() }; this.tabs.set(tab.tab_id, entry); }
      const deferred = this.isDeferred?.(tab.tab_id) === true;
      if (deferred) {
        // Row 2372: unloaded deferred tabs never attach CDP sessions or poll tabGroups.favicon;
        // serve their persisted icon and saved back/forward state directly.
        const savedNav = this.isLazyDeferred?.(tab.tab_id) === true && this.tabHistory?.savedNavigationState
          ? this.tabHistory.savedNavigationState(tab.tab_id)
          : { can_go_back: false, can_go_forward: false };
        const savedIcon = validFaviconPngBase64(this.deferredFavicon?.(tab.tab_id)) ?? null;
        entry.checked = -Infinity;
        entry.iconChecked = -Infinity;
        Object.assign(entry.value, {
          can_go_back: savedNav.can_go_back,
          can_go_forward: savedNav.can_go_forward,
          back_url: null,
          forward_url: null,
          favicon_png_base64: savedIcon,
        });
        continue;
      }
      // Row 1484: a frozen tab cannot navigate or change its icon; keep cached header metadata until it wakes.
      if (this.isFrozen?.(tab.target_id) === true) continue;
      const interval = tab.tab_id === active ? 250 : 5000;
      const now = performance.now();
      // History is independent of a slow icon. Retired documents discard late
      // metadata; the page and its input never wait for an icon download.
      if (!entry.historyPending && now - entry.checked >= interval) {
        const revision = browser.historyRevisionByTarget?.get(tab.target_id) ?? 0;
        const liveBefore = liveCommittedDocumentId(browser, tab.target_id);
        if (liveBefore && liveBefore !== tab.document_id) {
          entry.checked = -Infinity;
        } else {
          entry.historyPending = true;
          entry.checked = now;
          let unanswered = false;
          entry.history = Promise.resolve().then(() => browser.resolvePageTarget(tab.target_id)).then(async ({ connection, sessionId }) => {
            const h = await connection.send('Page.getNavigationHistory', {}, sessionId);
            if (this.tabs.get(tab.tab_id) !== entry) return;
            // Discard results from retired revisions or when CDP has committed a newer document than tab metadata.
            const liveAfter = liveCommittedDocumentId(browser, tab.target_id);
            if ((browser.historyRevisionByTarget?.get(tab.target_id) ?? 0) !== revision
              || (liveAfter && liveAfter !== tab.document_id)) {
              entry.checked = -Infinity;
              unanswered = true;
              return;
            }
            const known = Array.isArray(h?.entries) && Number.isInteger(h.currentIndex) && h.currentIndex >= 0 && h.currentIndex < h.entries.length;
            if (known) {
              (browser.navigationHistoryByTarget ??= new Map()).set(tab.target_id, { documentId: tab.document_id, revision, currentIndex: h.currentIndex, entries: h.entries.map(e => ({ id: e.id, url: e.url })) });
              recordHistoryEntryDocument(browser, tab.target_id, h.entries[h.currentIndex]?.id, tab.document_id);
            }
            const curUrl = known ? h.entries[h.currentIndex]?.url ?? tab.url : null;
            if (this.tabHistory) {
              const observed = this.tabHistory.observe(tab.tab_id, h, {
                connection, sessionId, deferred: this.isDeferred?.(tab.tab_id) === true,
              });
              this.commit(tab.tab_id, entry, {
                can_go_back: observed.can_go_back,
                can_go_forward: observed.can_go_forward,
                back_url: observed.live_back_entry ? knownCrossDocumentHistoryUrl(browser, tab.target_id, observed.live_back_entry, curUrl, tab.document_id) : null,
                forward_url: observed.live_forward_entry ? knownCrossDocumentHistoryUrl(browser, tab.target_id, observed.live_forward_entry, curUrl, tab.document_id) : null,
              });
              if (observed.changed) this.onHistoryChanged?.();
              return;
            }
            this.commit(tab.tab_id, entry, {
              can_go_back: known ? h.currentIndex > 0 : null,
              can_go_forward: known ? h.currentIndex + 1 < h.entries.length : null,
              back_url: known && h.currentIndex > 0 ? knownCrossDocumentHistoryUrl(browser, tab.target_id, h.entries[h.currentIndex - 1], curUrl, tab.document_id) : null,
              forward_url: known && h.currentIndex + 1 < h.entries.length ? knownCrossDocumentHistoryUrl(browser, tab.target_id, h.entries[h.currentIndex + 1], curUrl, tab.document_id) : null,
            });
          }).catch(() => {
            if (this.tabs.get(tab.tab_id) !== entry) return;
            const liveAfter = liveCommittedDocumentId(browser, tab.target_id);
            if ((browser.historyRevisionByTarget?.get(tab.target_id) ?? 0) !== revision
              || (liveAfter && liveAfter !== tab.document_id)) {
              entry.checked = -Infinity;
              unanswered = true;
              return;
            }
            unanswered = true;
            this.commit(tab.tab_id, entry, { can_go_back: null, can_go_forward: null, back_url: null, forward_url: null });
          }).finally(() => {
            entry.historyPending = false;
            // One waiting question per Tab: another event may have asked before the last one was due.
            clearTimeout(entry.retry);
            if (!unanswered) entry.retryMs = FIRST_RETRY_MS;
            else if (tab.tab_id === active) this.askAgain(tab.tab_id, entry);
          });
        }
      }
      if (!entry.iconPending && now - entry.iconChecked >= interval) {
        const fallbackIcon = validFaviconPngBase64(this.deferredFavicon?.(tab.tab_id)) ?? null;
        if (entry.value.favicon_png_base64 === null && fallbackIcon !== null) {
          entry.value.favicon_png_base64 = fallbackIcon;
        }
        if (typeof groups?.favicon === 'function') {
          entry.iconPending = true;
          entry.iconChecked = now;
          void Promise.resolve().then(() => groups.favicon(tab.target_id) ?? null)
            .then(value => {
              const nextIcon = value ?? validFaviconPngBase64(this.deferredFavicon?.(tab.tab_id)) ?? null;
              const validLive = validFaviconPngBase64(value);
              const prevIcon = entry.value.favicon_png_base64;
              this.commit(tab.tab_id, entry, { favicon_png_base64: nextIcon });
              if (validLive && validLive !== prevIcon) this.onFaviconChanged?.(tab.tab_id, validLive);
            }, () => {})
            .finally(() => { entry.iconPending = false; });
        }
      }
    }
  }
}
