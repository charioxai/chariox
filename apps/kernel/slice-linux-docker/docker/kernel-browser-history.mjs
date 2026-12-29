// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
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

// Row 2520: per-Tab unsaved non-sensitive form text persistence across Browser restart (stop/start, update, crash).
export const FORM_DRAFT_FIELD_LIMIT = 20;
export const FORM_DRAFT_VALUE_LIMIT = 16_384;
export const FORM_DRAFT_TOTAL_BYTES = 32_768;
export const FORM_DRAFT_CHECKPOINT_MS = 1500;

const ALLOWED_DRAFT_INPUT_TYPES = new Set(["", "text", "search", "url", "email", "tel", "number"]);
const SENSITIVE_AUTOCOMPLETE_TOKENS = new Set([
  "current-password", "new-password", "one-time-code",
  "cc-number", "cc-csc", "cc-exp", "cc-exp-month", "cc-exp-year",
  "cc-name", "cc-given-name", "cc-additional-name", "cc-family-name", "cc-type",
]);
const SENSITIVE_FIELD_NAME_RE = /(?:pass(?:word|wd|phrase|code)|secret|csrf|xsrf|totp|cvv|cvc|csc|iban|mnemonic|card[-_ ]?num|credit[-_ ]?card|api[-_ ]?key|private[-_ ]?key|seed[-_ ]?phrase|recovery[-_ ]?code|(?:^|[^a-z])(?:pwd|token|otp|2fa|mfa|pin|ssn)(?:$|[^a-z])|(?:^|[^a-z])(?:otp|pin|pwd|ssn|cvv|cvc)(?=[A-Z]))/i;
const SENSITIVE_CAMEL_RE = /(?:^|[a-z])(?:Password|Passwd|Passphrase|Passcode|Secret|Token|Otp|Totp|Pin|Cvv|Cvc|Csc|Ssn|Iban|CardNum|CreditCard|ApiKey|PrivateKey|SeedPhrase|RecoveryCode)(?:$|[A-Z0-9_ -])/;

export function isTransientDraftPageUrl(rawUrl) {
  return typeof rawUrl !== "string" || !rawUrl || rawUrl === "about:blank" || rawUrl.startsWith("chrome-error://");
}

export function normalizeDraftUrl(raw, protectedValues = []) {
  const clean = sanitizedHistoryUrl(raw, protectedValues);
  if (!clean) return null;
  try {
    const url = new URL(clean);
    url.hash = "";
    return url.href;
  } catch {
    return null;
  }
}

export function isSensitiveFieldMeta({ tag, type = "", name = "", id = "", autocomplete = "", ariaLabel = "", placeholder = "" } = {}) {
  const lowerTag = typeof tag === "string" ? tag.toLowerCase() : "";
  if (lowerTag !== "textarea" && lowerTag !== "input") return true;
  if (lowerTag === "input") {
    const lowerType = typeof type === "string" ? type.trim().toLowerCase() : "";
    if (!ALLOWED_DRAFT_INPUT_TYPES.has(lowerType)) return true;
  }
  const acTokens = typeof autocomplete === "string" ? autocomplete.toLowerCase().trim().split(/\s+/).filter(Boolean) : [];
  if (acTokens.some(token => SENSITIVE_AUTOCOMPLETE_TOKENS.has(token))) return true;
  const descriptors = [name, id, ariaLabel, placeholder].filter(v => typeof v === "string" && v.trim());
  for (const text of descriptors) {
    if (SENSITIVE_FIELD_NAME_RE.test(text) || SENSITIVE_CAMEL_RE.test(text)) return true;
  }
  return false;
}

function sanitizeDraftFields(rawFields, protectedValues = []) {
  if (!Array.isArray(rawFields) || !rawFields.length) return [];
  const out = [];
  let total = 0;
  for (const raw of rawFields) {
    if (out.length >= FORM_DRAFT_FIELD_LIMIT || total >= FORM_DRAFT_TOTAL_BYTES) break;
    if (!raw || typeof raw !== "object") continue;
    const tag = typeof raw.tag === "string" ? raw.tag.toLowerCase() : "";
    const type = tag === "input" && typeof raw.type === "string" ? raw.type.trim().toLowerCase() : "";
    const id = typeof raw.id === "string" ? raw.id.slice(0, 128) : "";
    const name = typeof raw.name === "string" ? raw.name.slice(0, 128) : "";
    const autocomplete = typeof raw.autocomplete === "string" ? raw.autocomplete.slice(0, 128) : "";
    const ariaLabel = typeof raw.ariaLabel === "string" ? raw.ariaLabel.slice(0, 128) : "";
    const placeholder = typeof raw.placeholder === "string" ? raw.placeholder.slice(0, 128) : "";
    if (isSensitiveFieldMeta({ tag, type, name, id, autocomplete, ariaLabel, placeholder })) continue;
    if (typeof raw.value !== "string" || !raw.value.length) continue;
    const rawDefault = typeof raw.defaultValue === "string" ? raw.defaultValue : "";
    if (raw.value === rawDefault) continue;
    if (protectedValues.length && (
      redactObservation(raw.value, protectedValues) !== raw.value
      || (rawDefault && redactObservation(rawDefault, protectedValues) !== rawDefault)
    )) continue;
    const formIndex = Number.isInteger(raw.formIndex) && raw.formIndex >= -1 ? raw.formIndex : -1;
    const index = Number.isInteger(raw.index) && raw.index >= 0 ? raw.index : 0;
    const defaultValue = rawDefault.slice(0, FORM_DRAFT_VALUE_LIMIT);
    const remaining = FORM_DRAFT_TOTAL_BYTES - total - defaultValue.length;
    if (remaining <= 0) continue;
    const value = raw.value.slice(0, Math.min(FORM_DRAFT_VALUE_LIMIT, remaining));
    if (!value.length || value === defaultValue) continue;
    total += value.length + defaultValue.length;
    out.push({ tag, type, id, name, formIndex, index, defaultValue, value });
  }
  return out;
}

function hostMatchesSite(rawUrl, site) {
  if (typeof rawUrl !== "string" || typeof site !== "string" || !site) return false;
  try {
    const host = new URL(rawUrl).hostname.toLowerCase();
    const target = site.toLowerCase();
    return host === target || host.endsWith(`.${target}`);
  } catch {
    return false;
  }
}

export const CAPTURE_FORM_DRAFTS_EXPRESSION = `(() => {
  const ALLOWED = new Set(${JSON.stringify([...ALLOWED_DRAFT_INPUT_TYPES])});
  const SENSITIVE_AC = new Set(${JSON.stringify([...SENSITIVE_AUTOCOMPLETE_TOKENS])});
  const SENSITIVE_RE = new RegExp(${JSON.stringify(SENSITIVE_FIELD_NAME_RE.source)}, "i");
  const SENSITIVE_CAMEL = new RegExp(${JSON.stringify(SENSITIVE_CAMEL_RE.source)});
  const MAX_FIELDS = ${FORM_DRAFT_FIELD_LIMIT};
  const MAX_VALUE = ${FORM_DRAFT_VALUE_LIMIT};
  const MAX_TOTAL = ${FORM_DRAFT_TOTAL_BYTES};
  const forms = Array.from(document.forms || []);
  const counts = new Map();
  const fields = [];
  let total = 0;
  for (const el of document.querySelectorAll("input, textarea")) {
    const tag = el.tagName.toLowerCase();
    const rawType = tag === "input" ? (el.getAttribute("type") ?? "text").trim().toLowerCase() : "";
    const domType = tag === "input" ? String(el.type ?? "text").trim().toLowerCase() : "";
    const type = tag === "input" ? domType : "";
    const id = typeof el.id === "string" ? el.id.slice(0, 128) : "";
    const name = typeof el.name === "string" ? el.name.slice(0, 128) : "";
    const formIndex = el.form ? forms.indexOf(el.form) : -1;
    const key = JSON.stringify([tag, type, formIndex, id, name]);
    const index = counts.get(key) ?? 0;
    counts.set(key, index + 1);
    if (fields.length >= MAX_FIELDS || total >= MAX_TOTAL) continue;
    if (el.disabled || el.readOnly) continue;
    if (tag === "input" && (!ALLOWED.has(rawType) || !ALLOWED.has(domType))) continue;
    const ac = (el.getAttribute("autocomplete") || "").toLowerCase().trim().split(/\\s+/).filter(Boolean);
    if (ac.some(token => SENSITIVE_AC.has(token))) continue;
    const ariaLabel = (el.getAttribute("aria-label") || "").slice(0, 128);
    const placeholder = (el.getAttribute("placeholder") || "").slice(0, 128);
    const descriptors = [name, id, ariaLabel, placeholder].filter(Boolean);
    if (descriptors.some(text => SENSITIVE_RE.test(text) || SENSITIVE_CAMEL.test(text))) continue;
    const value = typeof el.value === "string" ? el.value : "";
    const defaultValue = typeof el.defaultValue === "string" ? el.defaultValue : "";
    if (!value.length || value === defaultValue) continue;
    const clippedDefault = defaultValue.slice(0, MAX_VALUE);
    const remaining = MAX_TOTAL - total - clippedDefault.length;
    if (remaining <= 0) continue;
    const clippedValue = value.slice(0, Math.min(MAX_VALUE, remaining));
    if (!clippedValue.length || clippedValue === clippedDefault) continue;
    total += clippedValue.length + clippedDefault.length;
    fields.push({ tag, type, id, name, formIndex, index, defaultValue: clippedDefault, value: clippedValue });
  }
  return { url: location.href, readyState: document.readyState, fields };
})()`;

export function buildRestoreFormDraftsExpression(draft) {
  return `(() => {
    const DRAFT = ${JSON.stringify({ url: draft.url, fields: draft.fields })};
    const ALLOWED = new Set(${JSON.stringify([...ALLOWED_DRAFT_INPUT_TYPES])});
    const SENSITIVE_AC = new Set(${JSON.stringify([...SENSITIVE_AUTOCOMPLETE_TOKENS])});
    const SENSITIVE_RE = new RegExp(${JSON.stringify(SENSITIVE_FIELD_NAME_RE.source)}, "i");
    const SENSITIVE_CAMEL = new RegExp(${JSON.stringify(SENSITIVE_CAMEL_RE.source)});
    const currentUrl = (() => { try { const u = new URL(location.href); u.hash = ""; return u.href; } catch { return ""; } })();
    if (currentUrl !== DRAFT.url) return { status: "url_mismatch", currentUrl, readyState: document.readyState };
    if (document.readyState === "loading") return { status: "loading", readyState: document.readyState };
    const forms = Array.from(document.forms || []);
    const groups = new Map();
    const byId = new Map();
    for (const el of document.querySelectorAll("input, textarea")) {
      const tag = el.tagName.toLowerCase();
      const type = tag === "input" ? String(el.type ?? "text").trim().toLowerCase() : "";
      const id = typeof el.id === "string" ? el.id.slice(0, 128) : "";
      const name = typeof el.name === "string" ? el.name.slice(0, 128) : "";
      const formIndex = el.form ? forms.indexOf(el.form) : -1;
      const key = JSON.stringify([tag, type, formIndex, id, name]);
      let list = groups.get(key);
      if (!list) { list = []; groups.set(key, list); }
      list.push(el);
      if (id) byId.set(id, byId.has(id) ? null : el);
    }
    const eligible = el => {
      if (!el || el.disabled || el.readOnly) return false;
      const tag = el.tagName.toLowerCase();
      if (tag === "input") {
        const rawType = (el.getAttribute("type") ?? "text").trim().toLowerCase();
        const domType = String(el.type ?? "text").trim().toLowerCase();
        if (!ALLOWED.has(rawType) || !ALLOWED.has(domType)) return false;
      } else if (tag !== "textarea") return false;
      const ac = (el.getAttribute("autocomplete") || "").toLowerCase().trim().split(/\\s+/).filter(Boolean);
      if (ac.some(token => SENSITIVE_AC.has(token))) return false;
      const descriptors = [el.name, el.id, el.getAttribute("aria-label"), el.getAttribute("placeholder")].filter(Boolean);
      if (descriptors.some(text => SENSITIVE_RE.test(text) || SENSITIVE_CAMEL.test(text))) return false;
      return true;
    };
    const view = document.defaultView || globalThis;
    const inputSetter = Object.getOwnPropertyDescriptor(view.HTMLInputElement?.prototype ?? HTMLInputElement.prototype, "value")?.set;
    const areaSetter = Object.getOwnPropertyDescriptor(view.HTMLTextAreaElement?.prototype ?? HTMLTextAreaElement.prototype, "value")?.set;
    let restored = 0;
    const matchedIndices = [];
    for (let i = 0; i < DRAFT.fields.length; i++) {
      const field = DRAFT.fields[i];
      const key = JSON.stringify([field.tag, field.type, field.formIndex, field.id, field.name]);
      let el = groups.get(key)?.[field.index] ?? null;
      if (!el && field.id) {
        const unique = byId.get(field.id);
        if (unique && unique.tagName.toLowerCase() === field.tag) el = unique;
      }
      if (!eligible(el)) continue;
      matchedIndices.push(i);
      if (el.value === field.value) continue;
      if (el.value !== field.defaultValue) continue;
      const setter = field.tag === "textarea" ? areaSetter : inputSetter;
      if (setter) setter.call(el, field.value);
      else el.value = field.value;
      el.dispatchEvent(new Event("input", { bubbles: true }));
      el.dispatchEvent(new Event("change", { bubbles: true }));
      restored++;
    }
    const status = matchedIndices.length === DRAFT.fields.length ? "applied"
      : matchedIndices.length > 0 ? "partial" : "no_match";
    return { status, restored, matched: matchedIndices.length, matchedIndices, readyState: document.readyState };
  })()`;
}

export class TabFormDraftRegistry {
  constructor() {
    this.tabs = new Map();
  }

  clear() {
    this.tabs.clear();
  }

  delete(tabId) {
    return this.tabs.delete(tabId);
  }

  prune(liveTabIds) {
    const live = liveTabIds instanceof Set ? liveTabIds : new Set(liveTabIds);
    for (const id of this.tabs.keys()) {
      if (!live.has(id)) this.tabs.delete(id);
    }
  }

  restoreTab(tabId, savedTab, protectedValues = []) {
    const raw = savedTab?.form_draft;
    if (!raw || typeof raw !== "object") return false;
    const url = normalizeDraftUrl(raw.url, protectedValues);
    if (!url) return false;
    const fields = sanitizeDraftFields(raw.fields, protectedValues);
    if (!fields.length) return false;
    this.tabs.set(tabId, {
      url,
      fields,
      pendingIndices: new Set(fields.map((_, i) => i)),
      documentId: null,
    });
    return true;
  }

  pendingFor(tabId) {
    const entry = this.tabs.get(tabId);
    if (!entry?.pendingIndices?.size) return null;
    const indices = [...entry.pendingIndices].filter(i => i >= 0 && i < entry.fields.length);
    if (!indices.length) return null;
    return { url: entry.url, fields: indices.map(i => entry.fields[i]), indices };
  }

  markFieldsRestored(tabId, originalIndices, documentId = null) {
    const entry = this.tabs.get(tabId);
    if (!entry) return false;
    if (Array.isArray(originalIndices)) {
      for (const idx of originalIndices) entry.pendingIndices.delete(idx);
    } else {
      entry.pendingIndices.clear();
    }
    if (documentId && !entry.documentId) entry.documentId = documentId;
    return entry.pendingIndices.size === 0;
  }

  markRestored(tabId, documentId = null) {
    return this.markFieldsRestored(tabId, null, documentId);
  }

  clearPendingRestore(tabId, { drop = false } = {}) {
    const entry = this.tabs.get(tabId);
    if (!entry) return;
    if (drop) {
      this.tabs.delete(tabId);
      return;
    }
    if (entry.pendingIndices.size) {
      const kept = entry.fields.filter((_, i) => !entry.pendingIndices.has(i));
      entry.pendingIndices.clear();
      if (!kept.length) this.tabs.delete(tabId);
      else entry.fields = kept;
    }
  }

  noteLiveTab(tabId, url, documentId = null) {
    const entry = this.tabs.get(tabId);
    if (!entry || isTransientDraftPageUrl(url)) return false;
    const normalized = normalizeDraftUrl(url);
    if (!normalized || normalized !== entry.url) {
      this.tabs.delete(tabId);
      return true;
    }
    if (!entry.pendingIndices.size && documentId) {
      if (!entry.documentId) {
        entry.documentId = documentId;
      } else if (documentId !== entry.documentId) {
        this.tabs.delete(tabId);
        return true;
      }
    }
    return false;
  }

  observe(tabId, rawUrl, rawFields, { documentId = null, protectedValues = [] } = {}) {
    const prev = this.tabs.get(tabId);
    const url = normalizeDraftUrl(rawUrl, protectedValues);
    const liveFields = url ? sanitizeDraftFields(rawFields, protectedValues) : [];
    const preservedPending = [];
    if (prev && url && prev.url === url && prev.pendingIndices?.size) {
      const liveKeys = new Set(liveFields.map(f => JSON.stringify([f.tag, f.type, f.formIndex, f.id, f.name, f.index])));
      for (const idx of prev.pendingIndices) {
        const pf = prev.fields[idx];
        if (!pf) continue;
        const key = JSON.stringify([pf.tag, pf.type, pf.formIndex, pf.id, pf.name, pf.index]);
        if (liveKeys.has(key)) continue;
        const clean = sanitizeDraftFields([pf], protectedValues);
        if (clean.length) preservedPending.push(clean[0]);
      }
    }
    const merged = url ? sanitizeDraftFields([...liveFields, ...preservedPending], protectedValues) : [];
    if (!url || !merged.length) {
      if (!prev) return false;
      this.tabs.delete(tabId);
      return true;
    }
    const pendingKeySet = new Set(preservedPending.map(f => JSON.stringify([f.tag, f.type, f.formIndex, f.id, f.name, f.index])));
    const nextPending = new Set();
    for (let i = 0; i < merged.length; i++) {
      const f = merged[i];
      if (pendingKeySet.has(JSON.stringify([f.tag, f.type, f.formIndex, f.id, f.name, f.index]))) nextPending.add(i);
    }
    const next = { url, fields: merged, pendingIndices: nextPending, documentId };
    const prevPending = prev ? [...(prev.pendingIndices ?? [])] : [];
    const changed = !prev || prev.url !== next.url || JSON.stringify(prev.fields) !== JSON.stringify(next.fields)
      || JSON.stringify(prevPending) !== JSON.stringify([...nextPending]) || prev.documentId !== next.documentId;
    this.tabs.set(tabId, next);
    return changed;
  }

  redact(protectedValues = []) {
    if (!protectedValues.length) return false;
    let changed = false;
    for (const [tabId, entry] of [...this.tabs.entries()]) {
      const url = normalizeDraftUrl(entry.url, protectedValues);
      if (!url) {
        this.tabs.delete(tabId);
        changed = true;
        continue;
      }
      const nextFields = [];
      const nextPending = new Set();
      for (let i = 0; i < entry.fields.length; i++) {
        const sanitized = sanitizeDraftFields([entry.fields[i]], protectedValues);
        if (!sanitized.length) { changed = true; continue; }
        const newIdx = nextFields.length;
        nextFields.push(sanitized[0]);
        if (entry.pendingIndices.has(i)) nextPending.add(newIdx);
      }
      if (!nextFields.length) {
        this.tabs.delete(tabId);
        changed = true;
      } else if (nextFields.length !== entry.fields.length) {
        entry.fields = nextFields;
        entry.pendingIndices = nextPending;
        changed = true;
      }
    }
    return changed;
  }

  clearSite(site) {
    let changed = false;
    for (const [tabId, entry] of [...this.tabs.entries()]) {
      if (hostMatchesSite(entry.url, site)) {
        this.tabs.delete(tabId);
        changed = true;
      }
    }
    return changed;
  }

  serialize(tabId, currentSafeUrl, protectedValues = []) {
    const entry = this.tabs.get(tabId);
    if (!entry) return null;
    const draftUrl = normalizeDraftUrl(entry.url, protectedValues);
    if (!draftUrl) return null;
    const currentUrl = currentSafeUrl && currentSafeUrl !== "about:blank" ? normalizeDraftUrl(currentSafeUrl, protectedValues) : null;
    if (currentUrl && currentUrl !== draftUrl) return null;
    const fields = sanitizeDraftFields(entry.fields, protectedValues);
    if (!fields.length) return null;
    return { url: draftUrl, fields };
  }
}

// Row 3068: per-Tab main reading scroll position persistence across Browser restart.
export const SCROLL_RESTORE_WORLD = "chariox-scroll-restore";
export const SCROLL_POSITION_LIMIT = 10_000_000;
export const SCROLL_POSITION_CHECKPOINT_MS = 1500;

export function sanitizeScrollPosition(raw) {
  if (!raw || typeof raw !== "object") return null;
  if (!Number.isFinite(raw.x) || !Number.isFinite(raw.y)) return null;
  const x = Math.min(SCROLL_POSITION_LIMIT, Math.max(0, Math.round(raw.x)));
  const y = Math.min(SCROLL_POSITION_LIMIT, Math.max(0, Math.round(raw.y)));
  if (x === 0 && y === 0) return null;
  return { x, y };
}

export const CAPTURE_SCROLL_POSITION_EXPRESSION = `(() => {
  /* charioxScrollCapture */
  const se = document.scrollingElement || document.documentElement || document.body;
  const x = Math.max(0, Math.round(Number.isFinite(window.scrollX) ? window.scrollX : (se?.scrollLeft || 0)));
  const y = Math.max(0, Math.round(Number.isFinite(window.scrollY) ? window.scrollY : (se?.scrollTop || 0)));
  return { url: location.href, readyState: document.readyState, x, y };
})()`;

export const CANCEL_SCROLL_RESTORE_EXPRESSION = `(() => {
  /* charioxScrollCancel */
  globalThis.__charioxScrollRestore?.cancel?.();
  return true;
})()`;

function scrollRestoreHelpersSource(target) {
  return `
  const TARGET = ${JSON.stringify({ url: target.url, x: target.x, y: target.y })};
  const normUrl = () => { try { const u = new URL(location.href); u.hash = ""; return u.href; } catch { return ""; } };
  const readScroll = () => {
    const se = document.scrollingElement || document.documentElement || document.body;
    const x = Math.max(0, Math.round(Number.isFinite(window.scrollX) ? window.scrollX : (se?.scrollLeft || 0)));
    const y = Math.max(0, Math.round(Number.isFinite(window.scrollY) ? window.scrollY : (se?.scrollTop || 0)));
    const maxX = Math.max(0, Math.round((se?.scrollWidth || 0) - (window.innerWidth || document.documentElement?.clientWidth || 0)));
    const maxY = Math.max(0, Math.round((se?.scrollHeight || 0) - (window.innerHeight || document.documentElement?.clientHeight || 0)));
    return { se, x, y, maxX, maxY };
  };`;
}

export function buildScrollRestoreDocumentScript(target) {
  return `(() => {
  /* charioxScrollRestoreDoc */
  if (window !== window.top) return;
  ${scrollRestoreHelpersSource(target)}
  const currentUrl = normUrl();
  if (currentUrl !== TARGET.url) return;
  const SCROLL_KEYS = new Set(["ArrowUp", "ArrowDown", "ArrowLeft", "ArrowRight", "PageUp", "PageDown", "Home", "End", " "]);
  let ro = null;
  let settleTimer = null;
  const onUserInput = (ev) => {
    if (ev.type === "keydown" && !SCROLL_KEYS.has(ev.key)) return;
    state.cancel();
  };
  const cleanup = () => {
    if (ro) { try { ro.disconnect(); } catch {} ro = null; }
    if (settleTimer) { clearTimeout(settleTimer); settleTimer = null; }
    for (const type of ["wheel", "touchstart", "pointerdown", "keydown"]) {
      window.removeEventListener(type, onUserInput, true);
    }
    document.removeEventListener("readystatechange", onReady);
    document.removeEventListener("DOMContentLoaded", onReady);
    window.removeEventListener("load", onLoad);
  };
  const state = {
    url: TARGET.url,
    x: TARGET.x,
    y: TARGET.y,
    cancelled: false,
    applied: false,
    lastX: 0,
    lastY: 0,
    cancel() {
      if (this.cancelled) return;
      this.cancelled = true;
      cleanup();
    },
    tryApply({ allowClamp = false } = {}) {
      if (this.cancelled) return { status: "cancelled", readyState: document.readyState };
      if (this.applied) return { status: "applied", x: this.lastX, y: this.lastY, readyState: document.readyState };
      const nowUrl = normUrl();
      if (nowUrl !== TARGET.url) { cleanup(); return { status: "url_mismatch", currentUrl: nowUrl, readyState: document.readyState }; }
      const { se, x, y, maxX, maxY } = readScroll();
      if (!se) return { status: "loading", readyState: document.readyState };
      if ((x !== 0 || y !== 0) && (Math.abs(x - this.lastX) > 2 || Math.abs(y - this.lastY) > 2)) {
        if (Math.abs(x - TARGET.x) <= 2 && Math.abs(y - TARGET.y) <= 2) {
          this.applied = true;
          this.lastX = x;
          this.lastY = y;
          cleanup();
          return { status: "applied", x, y, readyState: document.readyState };
        }
        this.cancel();
        return { status: "user_scrolled", x, y, readyState: document.readyState };
      }
      const canReach = maxX >= TARGET.x - 2 && maxY >= TARGET.y - 2;
      if (!canReach) {
        if (!allowClamp) {
          return { status: document.readyState === "loading" ? "loading" : "growing", x, y, maxX, maxY, readyState: document.readyState };
        }
        if (maxX === 0 && maxY === 0) {
          this.applied = true;
          cleanup();
          return { status: "not_scrollable", x: 0, y: 0, maxX: 0, maxY: 0, readyState: document.readyState };
        }
      }
      const wantX = Math.min(TARGET.x, maxX);
      const wantY = Math.min(TARGET.y, maxY);
      window.scrollTo({ left: wantX, top: wantY, behavior: "instant" });
      const after = readScroll();
      // Apply at most ONE scroll movement: never chain small jumps while growing and never chase endless lists.
      this.applied = true;
      this.lastX = after.x;
      this.lastY = after.y;
      cleanup();
      return { status: "applied", clamped: !canReach, x: after.x, y: after.y, readyState: document.readyState };
    },
  };
  globalThis.__charioxScrollRestore = state;
  const attachObserver = () => {
    if (ro || state.cancelled || state.applied || typeof ResizeObserver !== "function" || !document.documentElement) return;
    try {
      ro = new ResizeObserver(() => { state.tryApply({ allowClamp: false }); });
      ro.observe(document.documentElement);
    } catch {}
  };
  const onReady = () => {
    attachObserver();
    state.tryApply({ allowClamp: false });
    if (!state.cancelled && !state.applied && typeof requestAnimationFrame === "function") {
      requestAnimationFrame(() => { state.tryApply({ allowClamp: false }); });
    }
  };
  const onLoad = () => {
    onReady();
    if (!state.cancelled && !state.applied && !settleTimer) {
      settleTimer = setTimeout(() => { state.tryApply({ allowClamp: true }); }, 600);
    }
  };
  for (const type of ["wheel", "touchstart", "pointerdown", "keydown"]) {
    window.addEventListener(type, onUserInput, { capture: true, passive: true });
  }
  document.addEventListener("readystatechange", onReady);
  document.addEventListener("DOMContentLoaded", onReady);
  window.addEventListener("load", onLoad);
  onReady();
})()`;
}

export function buildRestoreScrollPositionExpression(target, { allowClamp = false } = {}) {
  return `(() => {
  /* charioxScrollRestore */
  ${scrollRestoreHelpersSource(target)}
  const ALLOW_CLAMP = ${allowClamp ? "true" : "false"};
  const existing = globalThis.__charioxScrollRestore;
  if (existing && existing.url === TARGET.url && existing.x === TARGET.x && existing.y === TARGET.y) {
    if (existing.applied) return { status: "applied", x: existing.lastX, y: existing.lastY, readyState: document.readyState };
    return existing.tryApply({ allowClamp: ALLOW_CLAMP });
  }
  const currentUrl = normUrl();
  if (currentUrl !== TARGET.url) return { status: "url_mismatch", currentUrl, readyState: document.readyState };
  if (document.readyState === "loading") return { status: "loading", readyState: document.readyState };
  const { se, x, y, maxX, maxY } = readScroll();
  if (!se) return { status: "loading", readyState: document.readyState };
  if (x !== 0 || y !== 0) {
    if (Math.abs(x - TARGET.x) <= 2 && Math.abs(y - TARGET.y) <= 2) {
      globalThis.__charioxScrollRestore = { url: TARGET.url, x: TARGET.x, y: TARGET.y, applied: true, cancelled: false, lastX: x, lastY: y, cancel() { this.cancelled = true; }, tryApply() { return { status: "applied", x: this.lastX, y: this.lastY, readyState: document.readyState }; } };
      return { status: "applied", x, y, readyState: document.readyState };
    }
    return { status: "user_scrolled", x, y, readyState: document.readyState };
  }
  const canReach = maxX >= TARGET.x - 2 && maxY >= TARGET.y - 2;
  if (!canReach) {
    if (!ALLOW_CLAMP) {
      return { status: "growing", x, y, maxX, maxY, readyState: document.readyState };
    }
    if (maxX === 0 && maxY === 0) {
      globalThis.__charioxScrollRestore = { url: TARGET.url, x: TARGET.x, y: TARGET.y, applied: true, cancelled: false, lastX: 0, lastY: 0, cancel() { this.cancelled = true; }, tryApply() { return { status: "not_scrollable", x: 0, y: 0, maxX: 0, maxY: 0, readyState: document.readyState }; } };
      return { status: "not_scrollable", x: 0, y: 0, maxX: 0, maxY: 0, readyState: document.readyState };
    }
  }
  const wantX = Math.min(TARGET.x, maxX);
  const wantY = Math.min(TARGET.y, maxY);
  window.scrollTo({ left: wantX, top: wantY, behavior: "instant" });
  const after = readScroll();
  globalThis.__charioxScrollRestore = { url: TARGET.url, x: TARGET.x, y: TARGET.y, applied: true, cancelled: false, lastX: after.x, lastY: after.y, cancel() { this.cancelled = true; }, tryApply() { return { status: "applied", x: this.lastX, y: this.lastY, readyState: document.readyState }; } };
  return { status: "applied", clamped: !canReach, x: after.x, y: after.y, readyState: document.readyState };
})()`;
}

export class TabScrollPositionRegistry {
  constructor() {
    this.tabs = new Map();
  }

  clear() {
    this.tabs.clear();
  }

  delete(tabId) {
    return this.tabs.delete(tabId);
  }

  prune(liveTabIds) {
    const live = liveTabIds instanceof Set ? liveTabIds : new Set(liveTabIds);
    for (const id of this.tabs.keys()) {
      if (!live.has(id)) this.tabs.delete(id);
    }
  }

  restoreTab(tabId, savedTab, protectedValues = []) {
    const raw = savedTab?.scroll_position;
    if (!raw || typeof raw !== "object") return false;
    const url = normalizeDraftUrl(raw.url, protectedValues);
    if (!url) return false;
    const pos = sanitizeScrollPosition(raw);
    if (!pos) return false;
    this.tabs.set(tabId, { url, x: pos.x, y: pos.y, pending: true });
    return true;
  }

  pendingFor(tabId) {
    const entry = this.tabs.get(tabId);
    if (!entry?.pending) return null;
    return { url: entry.url, x: entry.x, y: entry.y };
  }

  markRestored(tabId, appliedPos = null) {
    const entry = this.tabs.get(tabId);
    if (!entry) return false;
    if (appliedPos) {
      const pos = sanitizeScrollPosition(appliedPos);
      if (!pos) {
        this.tabs.delete(tabId);
        return true;
      }
      entry.x = pos.x;
      entry.y = pos.y;
    }
    entry.pending = false;
    return true;
  }

  clearPendingRestore(tabId, { drop = false, settledPos = null } = {}) {
    const entry = this.tabs.get(tabId);
    if (!entry) return false;
    if (drop) return this.tabs.delete(tabId);
    if (!entry.pending) return false;
    const pos = settledPos ? sanitizeScrollPosition(settledPos) : null;
    if (!pos) return this.tabs.delete(tabId);
    entry.x = pos.x;
    entry.y = pos.y;
    entry.pending = false;
    return true;
  }

  // Explicit Reload on the same URL keeps the scroll place (Chrome keeps it too); only a different address drops it.
  noteLiveTab(tabId, url) {
    const entry = this.tabs.get(tabId);
    if (!entry || isTransientDraftPageUrl(url)) return false;
    const normalized = normalizeDraftUrl(url);
    if (!normalized || normalized !== entry.url) {
      this.tabs.delete(tabId);
      return true;
    }
    return false;
  }

  observe(tabId, rawUrl, rawPos, { protectedValues = [] } = {}) {
    const prev = this.tabs.get(tabId);
    const url = normalizeDraftUrl(rawUrl, protectedValues);
    const pos = url ? sanitizeScrollPosition(rawPos) : null;
    if (!url || !pos) {
      if (!prev) return false;
      this.tabs.delete(tabId);
      return true;
    }
    const next = { url, x: pos.x, y: pos.y, pending: false };
    const changed = !prev || prev.url !== next.url || prev.x !== next.x || prev.y !== next.y || prev.pending !== next.pending;
    this.tabs.set(tabId, next);
    return changed;
  }

  redact(protectedValues = []) {
    if (!protectedValues.length) return false;
    let changed = false;
    for (const [tabId, entry] of [...this.tabs.entries()]) {
      if (!normalizeDraftUrl(entry.url, protectedValues)) {
        this.tabs.delete(tabId);
        changed = true;
      }
    }
    return changed;
  }

  clearSite(site) {
    let changed = false;
    for (const [tabId, entry] of [...this.tabs.entries()]) {
      if (hostMatchesSite(entry.url, site)) {
        this.tabs.delete(tabId);
        changed = true;
      }
    }
    return changed;
  }

  serialize(tabId, currentSafeUrl, protectedValues = []) {
    const entry = this.tabs.get(tabId);
    if (!entry) return null;
    const scrollUrl = normalizeDraftUrl(entry.url, protectedValues);
    if (!scrollUrl) return null;
    const currentUrl = currentSafeUrl && currentSafeUrl !== "about:blank" ? normalizeDraftUrl(currentSafeUrl, protectedValues) : null;
    if (currentUrl && currentUrl !== scrollUrl) return null;
    const pos = sanitizeScrollPosition(entry);
    if (!pos) return null;
    return { url: scrollUrl, x: pos.x, y: pos.y };
  }
}
