// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// MP-08/MP-10: an OOM-killed renderer leaves the browser/CDP pipe alive.
// Reload only that page, and quarantine repeated rapid crashes instead of looping forever.
const RAPID_WINDOW_MS = 60_000;
const MAX_RAPID_CRASHES = 3;
const MAX_UNCOMMITTED_RELOADS = 2;

export class BrowserRendererRecovery {
  constructor(browser, { onQuarantine = null, shouldAutoReload = null } = {}) {
    this.browser = browser;
    this.onQuarantine = onQuarantine;
    this.shouldAutoReload = shouldAutoReload;
    this.crashed = new Map();
    this.backoff = new Map();
  }
  close() {
    for (const entry of this.crashed.values()) clearTimeout(entry.timer);
    this.crashed.clear(); this.backoff.clear();
  }
  forget(targetId) {
    clearTimeout(this.crashed.get(targetId)?.timer);
    this.crashed.delete(targetId); this.backoff.delete(targetId);
  }
  isQuarantined(targetId) {
    return this.crashed.get(targetId)?.quarantined === true;
  }
  clearQuarantine(targetId) {
    const entry = this.crashed.get(targetId);
    if (!entry) return;
    clearTimeout(entry.timer);
    this.crashed.delete(targetId);
  }
  quarantine(targetId, entry, reason) {
    clearTimeout(entry.timer);
    entry.timer = null;
    if (entry.quarantined) return;
    entry.quarantined = true;
    const rapidCrashes = (this.backoff.get(targetId)?.attempts ?? 0) + 1;
    this.onQuarantine?.({ targetId, rapidCrashes, reason });
  }
  observe(message) {
    const { method, params = {}, sessionId } = message;
    const targetId = this.browser.targetsBySession.get(sessionId) ?? params.targetId;
    if (method === 'Target.targetDestroyed') {
      if (targetId) this.forget(targetId);
      return;
    }
    if (method === 'Page.frameNavigated' && !params.frame?.parentId) {
      clearTimeout(this.crashed.get(targetId)?.timer);
      this.crashed.delete(targetId);
      return;
    }
    if (!['Inspector.targetCrashed', 'Target.targetCrashed'].includes(method)
        || !this.browser.sessionsByTarget.has(targetId) || !this.browser.documentIdsByTarget.has(targetId)) return;
    const existing = this.crashed.get(targetId);
    if (existing && (existing.quarantined || (!existing.awaitingCommit && !existing.deferred))) return;
    clearTimeout(existing?.timer);
    const autoReload = typeof this.shouldAutoReload === 'function' ? Boolean(this.shouldAutoReload(targetId)) : true;
    if (!autoReload) {
      const entry = {
        connection: this.browser.connection,
        sessionId: this.browser.sessionsByTarget.get(targetId),
        uncommittedReloads: existing?.uncommittedReloads ?? 0,
        quarantined: false,
        deferred: true,
        timer: null,
      };
      this.crashed.set(targetId, entry);
      this.browser.pageFramesByTarget.delete(targetId);
      this.browser.focusWorldsByTarget.delete(targetId);
      this.browser.snapshotStateByTarget.delete(targetId);
      this.browser.appliedViewport = null;
      return;
    }
    const previous = this.backoff.get(targetId);
    const attempts = previous && performance.now() - previous.at < RAPID_WINDOW_MS ? previous.attempts + 1 : 0;
    this.backoff.set(targetId, { attempts, at: performance.now() });
    const entry = {
      connection: this.browser.connection,
      sessionId: this.browser.sessionsByTarget.get(targetId),
      uncommittedReloads: existing?.uncommittedReloads ?? 0,
      quarantined: false,
      deferred: false,
    };
    this.crashed.set(targetId, entry);
    this.browser.pageFramesByTarget.delete(targetId);
    this.browser.focusWorldsByTarget.delete(targetId);
    this.browser.snapshotStateByTarget.delete(targetId);
    this.browser.appliedViewport = null;
    if (attempts + 1 >= MAX_RAPID_CRASHES) {
      this.quarantine(targetId, entry, 'rapid_crashes');
      return;
    }
    this.schedule(targetId, entry, Math.min(30_000, 1000 * 2 ** Math.min(attempts, 5)));
  }
  resumeDeferred(targetId) {
    const entry = this.crashed.get(targetId);
    if (!entry || !entry.deferred || entry.quarantined) return false;
    if (this.browser.connection !== entry.connection || this.browser.sessionsByTarget.get(targetId) !== entry.sessionId) {
      clearTimeout(entry.timer);
      this.crashed.delete(targetId);
      return false;
    }
    entry.deferred = false;
    const previous = this.backoff.get(targetId);
    const attempts = previous && performance.now() - previous.at < RAPID_WINDOW_MS ? previous.attempts + 1 : 0;
    this.backoff.set(targetId, { attempts, at: performance.now() });
    if (attempts + 1 >= MAX_RAPID_CRASHES) {
      this.quarantine(targetId, entry, 'rapid_crashes');
      return false;
    }
    this.schedule(targetId, entry, 0, { explicit: true });
    return true;
  }
  schedule(targetId, entry, delay, { explicit = false } = {}) {
    const current = () => this.crashed.get(targetId) === entry
      && this.browser.connection === entry.connection
      && this.browser.sessionsByTarget.get(targetId) === entry.sessionId
      && !entry.quarantined;
    const retireIfStale = () => {
      if (current()) return false;
      if (this.crashed.get(targetId) === entry && !entry.quarantined) {
        clearTimeout(entry.timer);
        this.crashed.delete(targetId);
      }
      return true;
    };
    clearTimeout(entry.timer);
    entry.timer = setTimeout(async () => {
      if (retireIfStale()) return;
      if (!explicit && typeof this.shouldAutoReload === 'function' && !this.shouldAutoReload(targetId)) {
        entry.deferred = true;
        entry.timer = null;
        return;
      }
      if (entry.uncommittedReloads >= MAX_UNCOMMITTED_RELOADS) {
        this.quarantine(targetId, entry, 'uncommitted_reloads');
        return;
      }
      try {
        await this.browser.memory.requireHeadroom();
        if (retireIfStale()) return;
        entry.awaitingCommit = true;
        entry.uncommittedReloads++;
        await entry.connection.send('Page.reload', {}, entry.sessionId);
        // CDP acknowledges dispatch, not a replacement document. Keep a
        // bounded retry alive until frameNavigated retires this exact attempt.
        if (!retireIfStale()) this.schedule(targetId, entry, 5000);
      } catch {
        // Keep a definitive crashed state while memory/CDP is unavailable.
        // A late retry cannot operate on another browser generation or tab.
        if (!retireIfStale()) {
          if (entry.uncommittedReloads >= MAX_UNCOMMITTED_RELOADS) {
            this.quarantine(targetId, entry, 'reload_failed');
          } else {
            this.schedule(targetId, entry, 5000);
          }
        }
      }
    }, delay);
    entry.timer.unref?.();
  }
}
