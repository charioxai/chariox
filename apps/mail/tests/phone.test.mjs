import assert from 'node:assert/strict';
import fs from 'node:fs';
import { describe, it } from 'node:test';
import {
  computeOfflineIndicator,
  createPhoneController,
  createPhoneNavStack,
  createPullToRefreshController,
  createSwipeGestureController,
} from '../ui/components/phone-controller.mjs';

function makeMockEl(attrs = {}) {
  const listeners = new Map();
  const classes = new Set();
  const styleMap = new Map();
  return {
    dataset: { ...attrs },
    textContent: '',
    scrollTop: 0,
    style: {
      transform: '',
      setProperty: (k, v) => styleMap.set(k, v),
      getPropertyValue: (k) => styleMap.get(k) || '',
    },
    classList: {
      add: (c) => classes.add(c),
      remove: (c) => classes.delete(c),
      toggle: (c, force) => {
        if (force === undefined) {
          if (classes.has(c)) classes.delete(c);
          else classes.add(c);
        } else if (force) {
          classes.add(c);
        } else {
          classes.delete(c);
        }
      },
      contains: (c) => classes.has(c),
    },
    addEventListener(type, fn) {
      if (!listeners.has(type)) listeners.set(type, []);
      listeners.get(type).push(fn);
    },
    removeEventListener(type, fn) {
      const list = listeners.get(type);
      if (!list) return;
      const idx = list.indexOf(fn);
      if (idx >= 0) list.splice(idx, 1);
    },
    dispatch(type, event = {}) {
      for (const fn of listeners.get(type) ?? []) fn(event);
    },
    listenerCount(type) {
      return (listeners.get(type) ?? []).length;
    },
    closest(selector) {
      if (selector.includes('.msg-row') && this.dataset.messageId) return this;
      return null;
    },
  };
}

describe('M4 Phone single-pane nav stack, modal composer, swipe, pull-to-refresh & offline banner', () => {
  it('never writes "composer" to data-mobile-pane and preserves pane across viewport rotation', () => {
    const shellEl = makeMockEl();
    const fabEl = makeMockEl();
    const ctrl = createPhoneController({ viewportWidth: 390 });
    ctrl.bindDom({ shellEl, fabEl });

    // Initial state on phone: list + FAB visible; zero duplicate click listeners added on fabEl
    assert.equal(shellEl.dataset.mobilePane, 'list');
    assert.equal(fabEl.classList.contains('hidden'), false);
    assert.equal(fabEl.listenerCount('click'), 0);

    // Calling setPane('composer') does not blank out shell panes
    ctrl.setPane('composer');
    assert.equal(shellEl.dataset.mobilePane, 'list');

    // Open reader -> rotate landscape (844px) -> back to portrait (390px) preserves reader!
    ctrl.setPane('reader');
    assert.equal(shellEl.dataset.mobilePane, 'reader');
    assert.equal(fabEl.classList.contains('hidden'), true);
    ctrl.nav.setViewportWidth(844);
    ctrl.nav.setViewportWidth(390);
    assert.equal(shellEl.dataset.mobilePane, 'reader');

    // Drawer alias ('rail') normalizes to 'drawer' and survives rotation too
    ctrl.setPane('rail');
    assert.equal(shellEl.dataset.mobilePane, 'drawer');
    ctrl.nav.setViewportWidth(900);
    ctrl.nav.setViewportWidth(390);
    assert.equal(shellEl.dataset.mobilePane, 'drawer');
  });

  it('wires delegated touch swipe on .msg-row to real backend calls and catches errors cleanly', async () => {
    const calls = [];
    const toasts = [];
    const listScrollEl = makeMockEl();
    const rowEl = makeMockEl({ messageId: 'm-thread-1' });
    const ctrl = createPhoneController({
      viewportWidth: 390,
      getPreferences: () => ({ swipeLeft: 'archive', swipeRight: 'toggle_read' }),
      getMessageById: (id) =>
        id === 'm-thread-1'
          ? { id: 'm-thread-1', threadMessageIds: ['m-thread-1', 'm-thread-2'], unread: true }
          : null,
      callBackend: async (method, input) => {
        calls.push({ method, input });
        return { moved: 2, undoToken: 'undo-swipe-1' };
      },
      onToast: (msg, opts) => toasts.push({ msg, opts }),
    });
    ctrl.bindDom({ listScrollEl });

    // Horizontal swipe left past threshold
    listScrollEl.dispatch('touchstart', { touches: [{ clientX: 300, clientY: 120 }], target: rowEl });
    listScrollEl.dispatch('touchmove', { touches: [{ clientX: 160, clientY: 122 }], target: rowEl });
    assert.equal(rowEl.dataset.swiping, 'true');
    listScrollEl.dispatch('touchend', {});
    await new Promise((r) => setTimeout(r, 20));

    assert.equal(rowEl.dataset.swiping, 'false');
    assert.equal(calls.length, 1);
    assert.equal(calls[0].method, 'mail_archive');
    assert.deepEqual(calls[0].input.messageIds, ['m-thread-1', 'm-thread-2']);
    assert.equal(toasts[0].opts.undoToken, 'undo-swipe-1');
  });

  it('wires pull-to-refresh to scoped onRefresh, updates ptr-indicator, and handles refresh errors safely', async () => {
    let refreshed = 0;
    const toasts = [];
    const listScrollEl = makeMockEl();
    const pullIndicatorEl = makeMockEl({ state: 'idle' });
    const ctrl = createPhoneController({
      viewportWidth: 390,
      onRefresh: async () => {
        refreshed += 1;
        if (refreshed === 2) throw new Error('network offline');
      },
      onToast: (msg) => toasts.push(msg),
    });
    ctrl.bindDom({ listScrollEl, pullIndicatorEl });

    // Pull down at scrollTop = 0 -> ready -> release -> refresh succeeds
    listScrollEl.dispatch('touchstart', { touches: [{ clientX: 100, clientY: 100 }], target: listScrollEl });
    listScrollEl.dispatch('touchmove', { touches: [{ clientX: 100, clientY: 260 }], target: listScrollEl });
    assert.equal(pullIndicatorEl.dataset.state, 'ready');
    listScrollEl.dispatch('touchend', {});
    await new Promise((r) => setTimeout(r, 20));
    assert.equal(refreshed, 1);
    assert.equal(pullIndicatorEl.dataset.state, 'idle');

    // Second pull fails -> caught cleanly, indicator resets, error toast emitted
    listScrollEl.dispatch('touchstart', { touches: [{ clientX: 100, clientY: 100 }], target: listScrollEl });
    listScrollEl.dispatch('touchmove', { touches: [{ clientX: 100, clientY: 260 }], target: listScrollEl });
    listScrollEl.dispatch('touchend', {});
    await new Promise((r) => setTimeout(r, 20));
    assert.equal(refreshed, 2);
    assert.equal(pullIndicatorEl.dataset.state, 'idle');
    assert.ok(toasts.some((m) => /network offline/i.test(m)));
  });

  it('updates dedicated phone offline banner and handles notification quick actions', async () => {
    const offlineBannerEl = makeMockEl();
    const calls = [];
    let openedCompose = null;
    const ctrl = createPhoneController({
      viewportWidth: 390,
      callBackend: async (m, inp) => {
        calls.push({ m, inp });
        return { undoToken: 'u-1' };
      },
      onOpenComposer: (opts) => {
        openedCompose = opts;
      },
    });
    const dom = ctrl.bindDom({ offlineBannerEl });
    dom.updateOfflineBanner({ offline: true, outboxPending: [{ status: 'queued' }] });
    assert.equal(offlineBannerEl.classList.contains('hidden'), false);
    assert.match(offlineBannerEl.textContent, /1 queued to send/);

    dom.updateOfflineBanner({ offline: false, outboxPending: [] });
    assert.equal(offlineBannerEl.classList.contains('hidden'), true);

    await ctrl.handleNotificationAction({ action: 'archive', messageId: 'msg-9' });
    await ctrl.handleNotificationAction({ action: 'mark_read', messageId: 'msg-9' });
    await ctrl.handleNotificationAction({ action: 'reply', messageId: 'msg-9', accountId: 'acc-1' });
    assert.equal(calls[0].m, 'mail_archive');
    assert.equal(calls[1].m, 'mail_flag');
    assert.equal(openedCompose.replyToMessageId, 'msg-9');
  });

  it('verifies pure nav stack, pull-to-refresh, swipe, and offline indicator edge cases', () => {
    const nav = createPhoneNavStack({ viewportWidth: 390 });
    nav.openReader({ id: 'm1' });
    assert.equal(nav.getState().pane, 'reader');
    nav.pop();
    assert.equal(nav.getState().pane, 'list');

    const ptr = createPullToRefreshController({ onRefresh: async () => {} });
    const ignored = ptr.onStart({ y: 50, scrollTop: 40 });
    assert.equal(ignored.state, 'idle');

    const ind = computeOfflineIndicator({ offline: false, outboxPending: [{ status: 'uncertain' }] });
    assert.equal(ind.tone, 'danger');
    assert.equal(ind.reviewCount, 1);

    const sw = createSwipeGestureController({});
    sw.onStart({ x: 100, y: 100, message: { id: 'm1' } });
    const vert = sw.onMove({ x: 102, y: 150 });
    assert.equal(vert.lockedVertical, true);
  });

  it('routes swipe delete/archive and notification delete through app handlers and ignores touch >= 768px', async () => {
    const appDeletes = [];
    const appArchives = [];
    const rawCalls = [];
    let refreshed = 0;

    const ctrl = createPhoneController({
      viewportWidth: 390,
      getPreferences: () => ({ swipeLeft: 'delete', swipeRight: 'archive' }),
      getMessageById: (id) => ({ id, threadMessageIds: [id, `${id}-b`] }),
      callBackend: async (m, inp) => {
        rawCalls.push({ m, inp });
        return {};
      },
      onDelete: async (ids) => {
        appDeletes.push(ids);
        return { cancelledByConfirm: true };
      },
      onArchive: async (ids) => {
        appArchives.push(ids);
        return { moved: ids.length };
      },
      onRefresh: async () => {
        refreshed += 1;
      },
    });

    const listEl = makeMockEl();
    const rowEl = makeMockEl({ messageId: 'm-del' });
    const dom = ctrl.bindDom({ listScrollEl: listEl });

    // Swipe left -> delete invokes onDelete (honoring confirmDelete), never raw callBackend
    listEl.dispatch('touchstart', { touches: [{ clientX: 240, clientY: 50 }], target: { closest: () => rowEl } });
    listEl.dispatch('touchmove', { touches: [{ clientX: 80, clientY: 52 }] });
    listEl.dispatch('touchend', {});
    await new Promise((r) => setTimeout(r, 15));
    assert.deepEqual(appDeletes, [['m-del', 'm-del-b']]);
    assert.equal(rawCalls.length, 0);

    // Notification quick action delete/archive also routes through onDelete/onArchive
    await ctrl.handleNotificationAction({ action: 'delete', messageId: 'm-notif' });
    await ctrl.handleNotificationAction({ action: 'archive', messageId: 'm-notif' });
    assert.deepEqual(appDeletes[1], ['m-notif']);
    assert.deepEqual(appArchives[0], ['m-notif']);
    assert.equal(rawCalls.length, 0);

    // On tablet/desktop (>= 768px), touch swipe and pull-to-refresh are ignored
    ctrl.nav.setViewportWidth(1024);
    listEl.scrollTop = 0;
    listEl.dispatch('touchstart', { touches: [{ clientX: 200, clientY: 20 }], target: { closest: () => rowEl } });
    listEl.dispatch('touchmove', { touches: [{ clientX: 200, clientY: 160 }] });
    listEl.dispatch('touchend', {});
    await new Promise((r) => setTimeout(r, 15));
    assert.equal(refreshed, 0, 'pull-to-refresh must not trigger at >= 768px');
    dom.destroy();
  });
});

describe('Row 1378 Phone Mail Settings sheet layout, typography & tab bar contract', () => {
  const phoneCss = fs.readFileSync(new URL('../ui/phone.css', import.meta.url), 'utf8');
  const stylesCss = fs.readFileSync(new URL('../ui/styles.css', import.meta.url), 'utf8');

  it('renders #settings-modal as an edge-to-edge full-screen sheet on phone viewports', () => {
    assert.match(phoneCss, /#settings-modal[\s\S]*padding:\s*0;/);
    assert.match(phoneCss, /#settings-modal\s*>\s*\.modal-card\.wide[\s\S]*width:\s*100%;[\s\S]*height:\s*100%;[\s\S]*border-radius:\s*0;[\s\S]*border:\s*0;/);
    assert.match(phoneCss, /#settings-modal\s*>\s*\.modal-card\.wide[\s\S]*background:\s*var\(--page\);/);
  });

  it('uses a 4-column zero-overflow tab grid with >=44px tap targets on phone', () => {
    assert.match(
      phoneCss,
      /#settings-modal\s+\.settings-tabs\s*\{[^}]*display:\s*grid;[^}]*grid-template-columns:\s*repeat\(4,\s*minmax\(0,\s*1fr\)\);[^}]*overflow-x:\s*hidden;/,
    );
    assert.match(phoneCss, /#settings-modal\s+\.settings-tab\s*\{[^}]*min-height:\s*4[4-9]px;[^}]*font-size:\s*14px;/);
  });

  it('enforces readable phone typography (>=16px body/inputs/buttons, >=14px labels/hints) and >=44px tap targets in Settings', () => {
    assert.match(phoneCss, /#settings-modal\s+\.modal-body\s*\{[^}]*font-size:\s*16px;/);
    assert.match(phoneCss, /#settings-modal\s+\.field\s+input\[type="email"\][\s\S]*min-height:\s*48px;[\s\S]*font-size:\s*16px;/);
    assert.match(phoneCss, /#settings-modal\s+\.btn-primary[\s\S]*width:\s*100%;[\s\S]*min-height:\s*48px;[\s\S]*font-size:\s*16px;/);
    assert.match(phoneCss, /#settings-modal\s+\.setup-manual-summary\s*\{[^}]*min-height:\s*48px;[^}]*font-size:\s*16px;/);
    assert.match(phoneCss, /#settings-modal\s+#btn-settings-close\s*\{[^}]*width:\s*44px;[^}]*height:\s*44px;/);
  });

  it('styles manual setup disclosure, hides scrollbars on .settings-tabs, and keeps light-theme checkbox ticks visible under Chariox host theme', () => {
    assert.match(stylesCss, /\.settings-tabs\s*\{[^}]*scrollbar-width:\s*none;/);
    assert.match(stylesCss, /\.setup-manual-details\s*\{/);
    assert.match(stylesCss, /\.setup-manual-summary\s*\{/);
    assert.match(stylesCss, /:root\[data-chariox-theme="light"\]:not\(\[data-theme="dark"\]\)\s+input\[type="checkbox"\]:checked/);
  });
});
