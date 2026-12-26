// Row 664: per-Tab navigation history trimming, persistence, and restored back/forward traversal.
import { navigationStillLoading } from "./browser-controller-compatibility.mjs";
import { redactObservation } from "./browser-controller-snapshot.mjs";
import { blockedUrl } from "./kernel-browser-policy.mjs";

export const HISTORY_ENTRY_LIMIT = 50;

export function sanitizedHistoryUrl(raw, protectedValues = []) {
  if (typeof raw !== "string" || !raw || raw.length > 8192) return null;
  let url;
  try { url = new URL(raw); } catch { return null; }
  if (!["http:", "https:"].includes(url.protocol)) return null;
  if (url.username || url.password) return null;
  if (blockedUrl(url.href)) return null;
  if (protectedValues.length && redactObservation(url.href, protectedValues) !== url.href) return null;
  return url.href;
}

function boundHistory(back, forward, limit = HISTORY_ENTRY_LIMIT) {
  if (back.length + forward.length <= limit) return { back, forward };
  const maxForward = Math.min(forward.length, Math.floor(limit / 2));
  const maxBack = limit - maxForward;
  if (back.length <= maxBack) {
    return { back, forward: forward.slice(0, limit - back.length) };
  }
  return {
    back: back.slice(back.length - maxBack),
    forward: forward.slice(0, maxForward),
  };
}

function emptyEntry() {
  return {
    back: [],
    forward: [],
    trimInitialBlank: false,
    pendingInitialUrl: null,
    trimmedBeforeId: null,
    isolatedEntryId: null,
    resetSentUpToId: null,
    anchorEntryId: null,
    pendingStep: null,
    live: null,
    lastSignature: null,
  };
}

function validRawHistory(raw) {
  return Array.isArray(raw?.entries)
    && Number.isInteger(raw.currentIndex)
    && raw.currentIndex >= 0
    && raw.currentIndex < raw.entries.length;
}

async function navigationCommitted(connection, sessionId, priorMaxEntryId, loaderId) {
  try {
    const after = await connection.send("Page.getNavigationHistory", {}, sessionId);
    if (validRawHistory(after)) {
      const current = after.entries[after.currentIndex];
      if (Number.isInteger(current?.id) && current.id > priorMaxEntryId) return true;
    }
  } catch {
    // Fall through to frame-tree check or rollback.
  }
  if (typeof loaderId === "string" && loaderId) {
    try {
      const { frameTree } = await connection.send("Page.getFrameTree", {}, sessionId);
      if (frameTree?.frame?.loaderId === loaderId && frameTree.frame.unreachableUrl !== undefined) return true;
    } catch {
      // Treat as uncommitted when CDP queries fail.
    }
  }
  return false;
}

export class TabHistoryRegistry {
  constructor() {
    this.tabs = new Map();
  }

  clear() {
    this.tabs.clear();
  }

  delete(tabId) {
    this.tabs.delete(tabId);
  }

  prune(liveTabIds) {
    const live = liveTabIds instanceof Set ? liveTabIds : new Set(liveTabIds);
    for (const id of this.tabs.keys()) {
      if (!live.has(id)) this.tabs.delete(id);
    }
  }

  entryFor(tabId) {
    let entry = this.tabs.get(tabId);
    if (!entry) {
      entry = emptyEntry();
      this.tabs.set(tabId, entry);
    }
    return entry;
  }

  restoreTab(tabId, savedTab) {
    const back = Array.isArray(savedTab?.history_back)
      ? savedTab.history_back.map(url => sanitizedHistoryUrl(url)).filter(Boolean)
      : [];
    const forward = Array.isArray(savedTab?.history_forward)
      ? savedTab.history_forward.map(url => sanitizedHistoryUrl(url)).filter(Boolean)
      : [];
    const bounded = boundHistory(back, forward);
    const entry = emptyEntry();
    entry.back = bounded.back;
    entry.forward = bounded.forward;
    this.tabs.set(tabId, entry);
  }

  noteTabCreated(tabId, targetUrl) {
    const entry = this.entryFor(tabId);
    entry.trimmedBeforeId = null;
    entry.isolatedEntryId = null;
    entry.resetSentUpToId = null;
    entry.anchorEntryId = null;
    entry.pendingStep = null;
    entry.live = null;
    if (typeof targetUrl === "string" && targetUrl !== "about:blank") {
      entry.trimInitialBlank = true;
      entry.pendingInitialUrl = targetUrl;
    } else {
      entry.trimInitialBlank = false;
      entry.pendingInitialUrl = null;
    }
  }

  noteExplicitNavigate(tabId, { trimInitialBlank = false, targetUrl = null } = {}) {
    const entry = trimInitialBlank ? this.entryFor(tabId) : this.tabs.get(tabId);
    if (!entry) return;
    entry.forward = [];
    entry.pendingStep = null;
    entry.anchorEntryId = null;
    if (trimInitialBlank && typeof targetUrl === "string" && targetUrl !== "about:blank") {
      entry.isolatedEntryId = null;
      entry.trimInitialBlank = true;
      entry.pendingInitialUrl = targetUrl;
    } else {
      entry.pendingInitialUrl = null;
    }
  }

  effectiveLive(entry, rawHistory) {
    if (!validRawHistory(rawHistory)) return null;
    const rawEntries = rawHistory.entries;
    const rawCurrentIndex = rawHistory.currentIndex;
    const currentRaw = rawEntries[rawCurrentIndex];

    if (entry.trimInitialBlank) {
      if (rawCurrentIndex === 0 && currentRaw?.url === "about:blank") {
        return { entries: [], currentIndex: -1, currentRaw, shouldReset: false, syntheticOnly: true };
      }
      if (rawCurrentIndex > 0 && rawEntries[0]?.url === "about:blank" && Number.isInteger(rawEntries[0].id)) {
        entry.trimmedBeforeId = Math.max(entry.trimmedBeforeId ?? -Infinity, rawEntries[0].id);
      }
      entry.trimInitialBlank = false;
      entry.pendingInitialUrl = null;
    }

    if (entry.pendingStep) {
      const committed = (Number.isInteger(currentRaw?.id) && currentRaw.id > entry.pendingStep.priorMaxEntryId)
        || (entry.pendingStep.sameUrl && currentRaw?.url === entry.pendingStep.url);
      if (committed) {
        entry.isolatedEntryId = entry.pendingStep.sameUrl
          && Number.isInteger(currentRaw?.id)
          && currentRaw.id <= entry.pendingStep.priorMaxEntryId
          ? currentRaw.id
          : null;
        entry.pendingStep = null;
        entry.pendingInitialUrl = null;
        entry.anchorEntryId = Number.isInteger(currentRaw?.id) ? currentRaw.id : null;
      } else {
        return { entries: [], currentIndex: -1, currentRaw, shouldReset: false, syntheticOnly: true };
      }
    }

    const kept = entry.trimmedBeforeId === null
      ? rawEntries
      : rawEntries.filter(item => !Number.isInteger(item?.id)
        || item.id > entry.trimmedBeforeId
        || item.id === entry.isolatedEntryId);
    const currentIndex = kept.indexOf(currentRaw);
    if (currentIndex === -1) {
      return { entries: [], currentIndex: -1, currentRaw, shouldReset: false, syntheticOnly: true };
    }

    if (entry.anchorEntryId === null && kept.length === 1 && Number.isInteger(currentRaw?.id)) {
      entry.anchorEntryId = currentRaw.id;
    } else if (entry.forward.length > 0 && (
      kept.length > 1
      || (entry.anchorEntryId !== null && Number.isInteger(currentRaw?.id) && currentRaw.id > entry.anchorEntryId)
    )) {
      entry.forward = [];
      entry.anchorEntryId = null;
    }

    // Only clear Chromium's navigation history when every other entry is synthetic so real live entries are never dropped.
    const shouldReset = kept.length < rawEntries.length && kept.length === 1;
    return { entries: kept, currentIndex, currentRaw, shouldReset, syntheticOnly: false };
  }

  savedNavigationState(tabId) {
    const entry = this.tabs.get(tabId);
    return {
      can_go_back: Boolean(entry && entry.back.length > 0),
      can_go_forward: Boolean(entry && entry.forward.length > 0),
    };
  }

  observe(tabId, rawHistory, { connection, sessionId, deferred = false } = {}) {
    if (deferred) return { can_go_back: false, can_go_forward: false, changed: false };
    const entry = this.entryFor(tabId);
    const eff = this.effectiveLive(entry, rawHistory);
    if (!eff) return { can_go_back: null, can_go_forward: null, changed: false };

    if (eff.shouldReset && connection && sessionId && entry.resetSentUpToId !== entry.trimmedBeforeId) {
      const sentId = entry.trimmedBeforeId;
      entry.resetSentUpToId = sentId;
      connection.send("Page.resetNavigationHistory", {}, sessionId).catch(() => {
        if (this.tabs.get(tabId) === entry && entry.resetSentUpToId === sentId) entry.resetSentUpToId = null;
      });
    }

    if (!eff.syntheticOnly) {
      entry.live = {
        entries: eff.entries.map(item => ({
          id: item.id,
          url: typeof item.url === "string" ? item.url : "",
        })),
        currentIndex: eff.currentIndex,
      };
    }

    const signature = JSON.stringify([
      entry.back,
      entry.forward,
      entry.live?.currentIndex ?? -1,
      entry.live?.entries.map(item => item.url) ?? [],
    ]);
    const changed = signature !== entry.lastSignature;
    entry.lastSignature = signature;

    return {
      can_go_back: eff.currentIndex > 0 || entry.back.length > 0,
      can_go_forward: (eff.currentIndex >= 0 && eff.currentIndex + 1 < eff.entries.length) || entry.forward.length > 0,
      live_back_entry: eff.currentIndex > 0 ? eff.entries[eff.currentIndex - 1] : null,
      live_forward_entry: eff.currentIndex >= 0 && eff.currentIndex + 1 < eff.entries.length ? eff.entries[eff.currentIndex + 1] : null,
      changed,
    };
  }

  async navigateHistory(tabId, direction, { connection, sessionId, sendInput, deferred = false, rawHistory = null, fromCache = false }) {
    if (deferred) return;
    const entry = this.entryFor(tabId);
    const history = rawHistory ?? await connection.send("Page.getNavigationHistory", {}, sessionId);
    const eff = this.effectiveLive(entry, history);
    if (!eff) return;

    const offset = direction === "back" ? -1 : 1;
    const liveTarget = eff.currentIndex >= 0 ? eff.entries[eff.currentIndex + offset] : null;
    if (liveTarget) {
      await sendInput("Page.navigateToHistoryEntry", { entryId: liveTarget.id });
      return { liveEntry: liveTarget, currentUrl: eff.currentRaw?.url ?? null };
    }

    const stack = direction === "back" ? entry.back : entry.forward;
    if (!stack.length) return;
    if (fromCache) return { retryLive: true };

    const nextUrl = direction === "back" ? entry.back.at(-1) : entry.forward[0];
    const preservedLive = eff.syntheticOnly
      ? [sanitizedHistoryUrl(entry.pendingInitialUrl)].filter(Boolean)
      : (direction === "back"
        ? eff.entries.slice(eff.currentIndex)
        : eff.entries.slice(0, eff.currentIndex + 1))
        .map(item => sanitizedHistoryUrl(item?.url))
        .filter(Boolean);

    const nextStacks = direction === "back"
      ? boundHistory(entry.back.slice(0, -1), [...preservedLive, ...entry.forward])
      : boundHistory([...entry.back, ...preservedLive], entry.forward.slice(1));

    const priorMaxEntryId = history.entries.reduce(
      (max, item) => (Number.isInteger(item?.id) && item.id > max ? item.id : max),
      0,
    );
    const rollback = {
      back: entry.back,
      forward: entry.forward,
      trimmedBeforeId: entry.trimmedBeforeId,
      isolatedEntryId: entry.isolatedEntryId,
      resetSentUpToId: entry.resetSentUpToId,
      anchorEntryId: entry.anchorEntryId,
      pendingStep: entry.pendingStep,
      trimInitialBlank: entry.trimInitialBlank,
      pendingInitialUrl: entry.pendingInitialUrl,
      live: entry.live,
    };

    const sameUrl = eff.currentRaw?.url === nextUrl;
    const step = { priorMaxEntryId, url: nextUrl, sameUrl };
    let committed = false;
    const restore = () => {
      if (committed && this.tabs.get(tabId) === entry && entry.pendingStep === step) {
        Object.assign(entry, rollback);
      }
    };
    try {
      const result = await sendInput("Page.navigate", { url: nextUrl }, () => {
        committed = true;
        entry.back = nextStacks.back;
        entry.forward = nextStacks.forward;
        entry.trimmedBeforeId = priorMaxEntryId;
        entry.isolatedEntryId = null;
        entry.resetSentUpToId = null;
        entry.anchorEntryId = null;
        entry.pendingStep = step;
        entry.trimInitialBlank = false;
        entry.pendingInitialUrl = nextUrl;
        entry.live = null;
      });
      if (result?.isDownload || result?.errorText === "net::ERR_ABORTED") {
        restore();
      } else if (typeof result?.errorText === "string" && result.errorText) {
        if (committed && this.tabs.get(tabId) === entry && entry.pendingStep === step
            && !await navigationCommitted(connection, sessionId, priorMaxEntryId, result.loaderId)) {
          restore();
        }
      }
    } catch (error) {
      if (committed && navigationStillLoading(error)) return { still_loading: true };
      restore();
      throw error;
    }
  }

  serialize(tabId, currentSafeUrl, protectedValues = []) {
    const entry = this.tabs.get(tabId);
    if (!entry) return { url: currentSafeUrl, back: [], forward: [] };

    let url = currentSafeUrl;
    if (entry.pendingInitialUrl && (entry.pendingStep || (entry.trimInitialBlank && url === "about:blank"))) {
      url = sanitizedHistoryUrl(entry.pendingInitialUrl, protectedValues) ?? "about:blank";
    }

    const liveEntries = entry.live?.entries ?? [];
    const liveIndex = entry.live?.currentIndex ?? -1;
    const liveBack = liveIndex > 0
      ? liveEntries.slice(0, liveIndex).map(item => sanitizedHistoryUrl(item.url, protectedValues)).filter(Boolean)
      : [];
    const liveForward = liveIndex >= 0 && liveIndex + 1 < liveEntries.length
      ? liveEntries.slice(liveIndex + 1).map(item => sanitizedHistoryUrl(item.url, protectedValues)).filter(Boolean)
      : [];

    const restoredBack = entry.back.map(item => sanitizedHistoryUrl(item, protectedValues)).filter(Boolean);
    const restoredForward = entry.forward.map(item => sanitizedHistoryUrl(item, protectedValues)).filter(Boolean);
    const bounded = boundHistory([...restoredBack, ...liveBack], [...liveForward, ...restoredForward]);
    return { url, back: bounded.back, forward: bounded.forward };
  }
}
