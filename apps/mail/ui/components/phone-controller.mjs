/**
 * Chariox Mail — M4 Phone Layout, Gestures & Notification Quick Actions Controller
 *
 * Covers MAIL.md §6 (< 768px single-pane navigation stack: drawer -> list -> reader -> composer,
 * >= 44px touch targets) and MAIL_PARITY.md M4 rows:
 *   LST-09 (configurable swipe left/right), LST-10 (pull-to-refresh), LST-11 (responsive phone stack),
 *   LST-13 (compose FAB), CMP-07 / OFF-01 / OFF-02 (offline compose & queue indicator),
 *   NTF-01..NTF-05 (Notification Center quick actions + quiet hours).
 *
 * Zero external dependencies; all state machines are pure and testable in Node without a DOM,
 * while optional DOM binders integrate directly with M3's `app.mjs`.
 */

export const PHONE_BREAKPOINT_PX = 768;
export const MIN_TOUCH_TARGET_PX = 44;

export const PHONE_PANES = Object.freeze(['drawer', 'list', 'reader', 'composer']);

export const SWIPE_ACTIONS = Object.freeze([
  'archive',
  'delete',
  'toggle_read',
  'toggle_star',
  'none',
]);

export const NOTIFICATION_QUICK_ACTIONS = Object.freeze([
  'archive',
  'mark_read',
  'reply',
  'delete',
]);

export const DEFAULT_SWIPE_THRESHOLD_PX = 72;
export const DEFAULT_SWIPE_SLOP_PX = 10;
export const DEFAULT_PULL_REFRESH_THRESHOLD_PX = 64;
export const DEFAULT_PULL_REFRESH_MAX_PX = 120;

export function isPhoneViewport(widthPx) {
  return Number.isFinite(widthPx) && widthPx < PHONE_BREAKPOINT_PX;
}

export function normalizeSwipeAction(action) {
  return SWIPE_ACTIONS.includes(action) ? action : 'none';
}

export function describeSwipeAction(action) {
  switch (normalizeSwipeAction(action)) {
    case 'archive':
      return { label: 'Archive', tone: 'success' };
    case 'delete':
      return { label: 'Delete', tone: 'danger' };
    case 'toggle_read':
      return { label: 'Read / Unread', tone: 'info' };
    case 'toggle_star':
      return { label: 'Star', tone: 'warning' };
    case 'none':
    default:
      return { label: '', tone: 'none' };
  }
}

/**
 * Single-pane navigation stack for < 768px viewports.
 * Stack always keeps `list` as the base entry so back navigation never dead-ends.
 */
export function createPhoneNavStack({
  initialPane = 'list',
  viewportWidth = 390,
  onChange = null,
} = {}) {
  const listeners = new Set();
  if (typeof onChange === 'function') listeners.add(onChange);

  let width = Number.isFinite(viewportWidth) ? viewportWidth : 390;
  let stack = [{ pane: 'list', params: {} }];

  if (initialPane && initialPane !== 'list') {
    if (!PHONE_PANES.includes(initialPane)) {
      throw new Error(`Invalid phone pane: ${initialPane}`);
    }
    stack.push({ pane: initialPane, params: {} });
  }

  function current() {
    return stack[stack.length - 1];
  }

  function getState() {
    const top = current();
    return {
      isPhone: isPhoneViewport(width),
      viewportWidth: width,
      pane: top.pane,
      params: { ...top.params },
      depth: stack.length,
      canGoBack: stack.length > 1,
      showFab: isPhoneViewport(width) && top.pane === 'list',
      stack: stack.map((entry) => ({ pane: entry.pane, params: { ...entry.params } })),
    };
  }

  function emit() {
    const snap = getState();
    for (const fn of listeners) fn(snap);
    return snap;
  }

  function push(pane, params = {}) {
    if (!PHONE_PANES.includes(pane)) {
      throw new Error(`Invalid phone pane: ${pane}`);
    }
    const top = current();
    if (pane === 'list') {
      stack = [{ pane: 'list', params: { ...params } }];
      return emit();
    }
    // Avoid duplicating the same top pane; update its params in place.
    if (top.pane === pane) {
      stack[stack.length - 1] = { pane, params: { ...params } };
      return emit();
    }
    // Drawer opens as an overlay over the current stack without stacking on itself.
    if (pane === 'drawer') {
      stack = stack.filter((e) => e.pane !== 'drawer');
      stack.push({ pane: 'drawer', params: { ...params } });
      return emit();
    }
    // Leaving drawer for reader/composer replaces the drawer entry cleanly.
    if (top.pane === 'drawer') {
      stack.pop();
    }
    // Opening reader replaces an already-open reader instead of nesting readers.
    if (pane === 'reader' && current().pane === 'reader') {
      stack[stack.length - 1] = { pane: 'reader', params: { ...params } };
      return emit();
    }
    stack.push({ pane, params: { ...params } });
    return emit();
  }

  function pop() {
    if (stack.length <= 1) return getState();
    stack.pop();
    return emit();
  }

  function setViewportWidth(nextWidth) {
    if (!Number.isFinite(nextWidth)) return getState();
    const prevPhone = isPhoneViewport(width);
    width = nextWidth;
    if (prevPhone !== isPhoneViewport(width)) {
      return emit();
    }
    return getState();
  }

  return {
    getState,
    push,
    pop,
    setViewportWidth,
    openDrawer: (params = {}) => push('drawer', params),
    closeDrawer: () => (current().pane === 'drawer' ? pop() : getState()),
    openList: (params = {}) => push('list', params),
    openReader: (message) =>
      push('reader', {
        messageId: message?.id || message?.messageId || null,
        threadId: message?.threadId || null,
        accountId: message?.accountId || null,
      }),
    openComposer: (opts = {}) =>
      push('composer', {
        mode: opts.mode || (opts.replyToMessageId ? 'reply' : 'new'),
        replyToMessageId: opts.replyToMessageId || null,
        accountId: opts.accountId || null,
        threadId: opts.threadId || null,
        draftId: opts.draftId || null,
      }),
    onChange(fn) {
      listeners.add(fn);
      return () => listeners.delete(fn);
    },
  };
}

/**
 * Executes a resolved swipe action against the Mail backend bridge.
 */
export async function dispatchSwipeAction(action, message, callBackend, handlers = null) {
  const normalized = normalizeSwipeAction(action);
  if (normalized === 'none' || !message?.id) {
    return { action: 'none', executed: false, handledByApp: false, undoToken: null, result: null };
  }
  const onArchive = handlers?.onArchive;
  const onDelete = handlers?.onDelete;
  const onFlag = handlers?.onFlag;
  const hasAppHandler =
    (normalized === 'archive' && typeof onArchive === 'function') ||
    (normalized === 'delete' && typeof onDelete === 'function') ||
    ((normalized === 'toggle_read' || normalized === 'toggle_star') && typeof onFlag === 'function');
  if (!hasAppHandler && typeof callBackend !== 'function') {
    throw new Error('callBackend function is required to dispatch swipe actions');
  }

  const messageIds = Array.isArray(message.threadMessageIds) && message.threadMessageIds.length > 0
    ? message.threadMessageIds
    : [message.id];

  let result = null;
  let handledByApp = false;
  switch (normalized) {
    case 'archive':
      if (typeof onArchive === 'function') {
        result = await onArchive(messageIds);
        handledByApp = true;
      } else {
        result = await callBackend('mail_archive', { messageIds });
      }
      break;
    case 'delete':
      if (typeof onDelete === 'function') {
        result = await onDelete(messageIds);
        handledByApp = true;
      } else {
        result = await callBackend('mail_delete', { messageIds });
      }
      break;
    case 'toggle_read':
      if (typeof onFlag === 'function') {
        result = await onFlag(messageIds, { read: Boolean(message.unread) });
        handledByApp = true;
      } else {
        result = await callBackend('mail_flag', { messageIds, read: Boolean(message.unread) });
      }
      break;
    case 'toggle_star':
      if (typeof onFlag === 'function') {
        result = await onFlag(messageIds, { starred: !message.starred });
        handledByApp = true;
      } else {
        result = await callBackend('mail_flag', { messageIds, starred: !message.starred });
      }
      break;
  }

  return {
    action: normalized,
    executed: true,
    handledByApp,
    messageIds,
    undoToken: result?.undoToken ?? null,
    result,
  };
}

/**
 * Horizontal swipe-left / swipe-right recognizer for thread list rows.
 * Locks out when vertical scroll dominates past slop so list scrolling remains smooth.
 */
export function createSwipeGestureController({
  getPreferences = () => ({ swipeLeft: 'archive', swipeRight: 'toggle_read' }),
  thresholdPx = DEFAULT_SWIPE_THRESHOLD_PX,
  slopPx = DEFAULT_SWIPE_SLOP_PX,
  callBackend = null,
  onArchive = null,
  onDelete = null,
  onFlag = null,
  onActionComplete = null,
} = {}) {
  let active = null;

  function resolvePrefAction(direction) {
    const prefs = getPreferences() || {};
    if (direction === 'left') return normalizeSwipeAction(prefs.swipeLeft ?? 'archive');
    if (direction === 'right') return normalizeSwipeAction(prefs.swipeRight ?? 'toggle_read');
    return 'none';
  }

  function onStart({ x, y, message }) {
    active = {
      startX: x,
      startY: y,
      lastX: x,
      lastY: y,
      message,
      axis: null, // 'horizontal' | 'vertical'
    };
    return { active: true, deltaX: 0, direction: null, action: 'none', armed: false, progress: 0 };
  }

  function onMove({ x, y }) {
    if (!active) {
      return { active: false, deltaX: 0, direction: null, action: 'none', armed: false, progress: 0 };
    }
    active.lastX = x;
    active.lastY = y;
    const dx = x - active.startX;
    const dy = y - active.startY;
    const absX = Math.abs(dx);
    const absY = Math.abs(dy);

    if (!active.axis && (absX >= slopPx || absY >= slopPx)) {
      active.axis = absX >= absY ? 'horizontal' : 'vertical';
    }
    if (active.axis !== 'horizontal') {
      return {
        active: true,
        lockedVertical: active.axis === 'vertical',
        deltaX: 0,
        direction: null,
        action: 'none',
        armed: false,
        progress: 0,
      };
    }

    const direction = dx < 0 ? 'left' : dx > 0 ? 'right' : null;
    const action = direction ? resolvePrefAction(direction) : 'none';
    if (action === 'none') {
      return { active: true, lockedVertical: false, deltaX: 0, direction, action: 'none', armed: false, progress: 0 };
    }

    const progress = Math.min(1, absX / thresholdPx);
    return {
      active: true,
      lockedVertical: false,
      deltaX: dx,
      direction,
      action,
      armed: absX >= thresholdPx,
      progress,
    };
  }

  async function onEnd(point = null) {
    if (!active) {
      return { triggered: false, direction: null, action: 'none', undoToken: null, result: null };
    }
    const moveSnap = point ? onMove(point) : onMove({ x: active.lastX, y: active.lastY });
    const message = active.message;
    active = null;

    if (!moveSnap.armed || moveSnap.action === 'none') {
      return {
        triggered: false,
        direction: moveSnap.direction,
        action: moveSnap.action,
        undoToken: null,
        result: null,
      };
    }

    let dispatch = { action: moveSnap.action, executed: false, handledByApp: false, undoToken: null, result: null };
    if (
      typeof callBackend === 'function' ||
      typeof onArchive === 'function' ||
      typeof onDelete === 'function' ||
      typeof onFlag === 'function'
    ) {
      dispatch = await dispatchSwipeAction(moveSnap.action, message, callBackend, {
        onArchive,
        onDelete,
        onFlag,
      });
    }
    const outcome = {
      triggered: true,
      direction: moveSnap.direction,
      action: moveSnap.action,
      handledByApp: Boolean(dispatch.handledByApp),
      message,
      undoToken: dispatch.undoToken,
      result: dispatch.result,
    };
    if (typeof onActionComplete === 'function') {
      await onActionComplete(outcome);
    }
    return outcome;
  }

  function onCancel() {
    active = null;
    return { triggered: false, cancelled: true };
  }

  return {
    onStart,
    onMove,
    onEnd,
    onCancel,
    resolvePrefAction,
  };
}

/**
 * Pull-to-refresh gesture recognizer for the phone message list.
 * Triggers `mail_sync` only when pulled from scrollTop === 0 past `thresholdPx`.
 */
export function createPullToRefreshController({
  thresholdPx = DEFAULT_PULL_REFRESH_THRESHOLD_PX,
  maxPullPx = DEFAULT_PULL_REFRESH_MAX_PX,
  onRefresh,
} = {}) {
  let tracking = false;
  let startY = 0;
  let pullDistance = 0;
  let refreshing = false;

  function onStart({ y, scrollTop = 0 }) {
    if (refreshing || scrollTop > 0) {
      tracking = false;
      return { state: refreshing ? 'refreshing' : 'idle', pullDistance: 0, ready: false };
    }
    tracking = true;
    startY = y;
    pullDistance = 0;
    return { state: 'pulling', pullDistance: 0, ready: false };
  }

  function onMove({ y, scrollTop = 0 }) {
    if (refreshing) {
      return { state: 'refreshing', pullDistance: thresholdPx, ready: true };
    }
    if (!tracking || scrollTop > 0) {
      tracking = false;
      pullDistance = 0;
      return { state: 'idle', pullDistance: 0, ready: false };
    }
    const rawDy = y - startY;
    if (rawDy <= 0) {
      pullDistance = 0;
      return { state: 'idle', pullDistance: 0, ready: false };
    }
    // Gentle resistance curve capped at maxPullPx
    pullDistance = Math.min(maxPullPx, Math.round(rawDy * 0.65));
    const ready = pullDistance >= thresholdPx;
    return { state: ready ? 'ready' : 'pulling', pullDistance, ready };
  }

  async function onEnd() {
    if (refreshing) {
      return { triggered: false, state: 'refreshing', result: null };
    }
    const shouldRefresh = tracking && pullDistance >= thresholdPx;
    tracking = false;
    pullDistance = 0;

    if (!shouldRefresh) {
      return { triggered: false, state: 'idle', result: null };
    }

    refreshing = true;
    try {
      const result = typeof onRefresh === 'function' ? await onRefresh() : null;
      return { triggered: true, state: 'idle', result };
    } finally {
      refreshing = false;
    }
  }

  function onCancel() {
    tracking = false;
    pullDistance = 0;
    return { state: refreshing ? 'refreshing' : 'idle', pullDistance: 0, ready: false };
  }

  return {
    onStart,
    onMove,
    onEnd,
    onCancel,
    isRefreshing: () => refreshing,
  };
}

/**
 * Computes the phone offline banner & compose queue indicator state (CMP-07, OFF-01, OFF-02).
 */
export function computeOfflineIndicator({
  offline = false,
  outboxPending = [],
  pendingOpsCount = 0,
} = {}) {
  const rows = Array.isArray(outboxPending) ? outboxPending : [];
  const queuedCount = rows.filter((r) => r.status === 'queued' || r.status === 'sending').length;
  const reviewCount = rows.filter((r) =>
    ['paused_rebind', 'partial_failure', 'uncertain', 'failed'].includes(r.status),
  ).length;
  const opsCount = Math.max(0, Number(pendingOpsCount) || 0);

  if (offline) {
    const parts = [];
    if (queuedCount > 0) parts.push(`${queuedCount} queued to send`);
    if (opsCount > 0) parts.push(`${opsCount} action${opsCount === 1 ? '' : 's'} pending`);
    const detail = parts.length > 0 ? ` (${parts.join(', ')})` : '';
    return {
      visible: true,
      tone: 'warn',
      status: 'offline',
      queuedCount,
      pendingOpsCount: opsCount,
      reviewCount,
      badgeText: queuedCount > 0 ? `Offline · ${queuedCount} queued` : 'Offline',
      bannerText: `Offline — cached mail available${detail}. Messages send automatically on reconnect.`,
    };
  }

  if (reviewCount > 0) {
    return {
      visible: true,
      tone: 'danger',
      status: 'attention',
      queuedCount,
      pendingOpsCount: opsCount,
      reviewCount,
      badgeText: `${reviewCount} Outbox issue${reviewCount === 1 ? '' : 's'}`,
      bannerText: `${reviewCount} Outbox message${reviewCount === 1 ? '' : 's'} need review before delivery.`,
    };
  }

  if (queuedCount > 0 || opsCount > 0) {
    return {
      visible: true,
      tone: 'info',
      status: 'syncing_queue',
      queuedCount,
      pendingOpsCount: opsCount,
      reviewCount: 0,
      badgeText: queuedCount > 0 ? `Sending ${queuedCount}` : `Syncing ${opsCount}`,
      bannerText: queuedCount > 0
        ? `Sending ${queuedCount} queued message${queuedCount === 1 ? '' : 's'}…`
        : `Syncing ${opsCount} queued action${opsCount === 1 ? '' : 's'}…`,
    };
  }

  return {
    visible: false,
    tone: 'ok',
    status: 'synced',
    queuedCount: 0,
    pendingOpsCount: 0,
    reviewCount: 0,
    badgeText: '',
    bannerText: '',
  };
}

/**
 * Notification Center quick-action handler (NTF-02 / M4-PHONE).
 * Supports: `archive`, `mark_read`, `reply` (deep-linking to composer with `replyToMessageId`),
 * and `delete`.
 */
export function createNotificationQuickActionHandler({
  callBackend,
  navStack = null,
  onOpenComposer = null,
  onArchive = null,
  onDelete = null,
  onFlag = null,
  onToast = null,
} = {}) {
  return async function handleNotificationAction(payload) {
    const action = String(payload?.action || '').toLowerCase();
    const messageId = payload?.messageId || null;
    if (!NOTIFICATION_QUICK_ACTIONS.includes(action)) {
      throw new Error(`Unsupported notification quick action: ${action}`);
    }
    if (!messageId) {
      throw new Error(`Notification quick action "${action}" requires messageId`);
    }

    if (action === 'reply') {
      const composeParams = {
        mode: payload.replyAll ? 'reply_all' : 'reply',
        replyToMessageId: messageId,
        accountId: payload.accountId || null,
        threadId: payload.threadId || null,
      };
      if (typeof onOpenComposer === 'function') {
        await onOpenComposer(composeParams);
      }
      return {
        action: 'reply',
        pane: 'composer',
        replyToMessageId: messageId,
        accountId: composeParams.accountId,
        threadId: composeParams.threadId,
      };
    }

    if (action === 'archive') {
      if (typeof onArchive === 'function') {
        const res = await onArchive([messageId]);
        return { action: 'archive', messageId, undoToken: res?.undoToken ?? null, result: res };
      }
      if (typeof callBackend !== 'function') {
        throw new Error('callBackend function is required for notification actions');
      }
      const res = await callBackend('mail_archive', { messageIds: [messageId] });
      onToast?.('Archived from notification', { undoToken: res?.undoToken ?? null });
      return { action: 'archive', messageId, undoToken: res?.undoToken ?? null, result: res };
    }

    if (action === 'mark_read') {
      if (typeof onFlag === 'function') {
        const res = await onFlag([messageId], { read: true });
        return { action: 'mark_read', messageId, undoToken: res?.undoToken ?? null, result: res };
      }
      if (typeof callBackend !== 'function') {
        throw new Error('callBackend function is required for notification actions');
      }
      const res = await callBackend('mail_flag', { messageIds: [messageId], read: true });
      onToast?.('Marked read', { undoToken: res?.undoToken ?? null });
      return { action: 'mark_read', messageId, undoToken: res?.undoToken ?? null, result: res };
    }

    if (action === 'delete') {
      if (typeof onDelete === 'function') {
        const res = await onDelete([messageId]);
        return { action: 'delete', messageId, undoToken: res?.undoToken ?? null, result: res };
      }
      if (typeof callBackend !== 'function') {
        throw new Error('callBackend function is required for notification actions');
      }
      const res = await callBackend('mail_delete', { messageIds: [messageId] });
      onToast?.('Moved to Trash', { undoToken: res?.undoToken ?? null });
      return { action: 'delete', messageId, undoToken: res?.undoToken ?? null, result: res };
    }

    return null;
  };
}

/**
 * Top-level Phone Controller bundling nav stack, swipe gestures, pull-to-refresh,
 * compose FAB, offline indicator, and Notification Center quick actions.
 */
export function createPhoneController({
  viewportWidth = typeof window !== 'undefined' ? window.innerWidth : 390,
  getPreferences = () => ({ swipeLeft: 'archive', swipeRight: 'toggle_read' }),
  getMessageById = null,
  callBackend,
  onArchive = null,
  onDelete = null,
  onFlag = null,
  onOpenComposer = null,
  onRefresh = null,
  onSyncComplete = null,
  onSwipeExecuted = null,
  onToast = null,
} = {}) {
  const nav = createPhoneNavStack({ viewportWidth });

  const swipe = createSwipeGestureController({
    getPreferences,
    callBackend,
    onArchive,
    onDelete,
    onFlag,
    onActionComplete: ({ action, handledByApp, undoToken }) => {
      if (!handledByApp) {
        const meta = describeSwipeAction(action);
        if (meta.label) onToast?.(`${meta.label} applied`, { undoToken });
        onSwipeExecuted?.();
      }
    },
  });

  const pullToRefresh = createPullToRefreshController({
    onRefresh: async () => {
      if (typeof onRefresh === 'function') {
        return await onRefresh();
      }
      const res = typeof callBackend === 'function' ? await callBackend('mail_sync', {}) : null;
      if (typeof onSyncComplete === 'function') await onSyncComplete(res);
      return res;
    },
  });

  const handleNotificationAction = createNotificationQuickActionHandler({
    callBackend,
    navStack: nav,
    onArchive,
    onDelete,
    onFlag,
    onOpenComposer,
    onToast,
  });

  function setPane(pane, params = {}) {
    const normalized = pane === 'rail' ? 'drawer' : pane;
    // Composer is always rendered as a modal over the active pane — never hide underlying panes.
    if (normalized === 'composer') return nav.getState();
    return nav.push(normalized, params);
  }

  function bindDom({ shellEl, fabEl, listScrollEl, pullIndicatorEl, offlineBannerEl } = {}) {
    const cleanups = [];

    const syncShellDom = (snap) => {
      const domPane = snap.pane === 'composer' ? 'list' : snap.pane;
      if (shellEl) {
        shellEl.dataset.mobilePane = domPane;
        shellEl.dataset.paneFocus = domPane;
        shellEl.dataset.phoneMode = String(snap.isPhone);
      }
      if (fabEl) {
        fabEl.classList.toggle('hidden', !snap.isPhone || domPane !== 'list');
      }
    };
    syncShellDom(nav.getState());
    cleanups.push(nav.onChange(syncShellDom));

    if (listScrollEl) {
      let swipingRow = null;
      let ptrReady = false;

      const resetSwipeRow = () => {
        if (!swipingRow) return;
        swipingRow.dataset.swiping = 'false';
        swipingRow.style.transform = '';
        swipingRow = null;
      };

      const onTouchStart = (ev) => {
        if (!nav.getState().isPhone) return;
        const t = ev.touches?.[0];
        if (!t) return;
        ptrReady = false;
        const row = ev.target?.closest?.('.msg-row[data-message-id]') || null;
        if (row && typeof getMessageById === 'function') {
          const msg = getMessageById(row.dataset.messageId);
          if (msg) {
            swipingRow = row;
            swipe.onStart({ x: t.clientX, y: t.clientY, message: msg });
          }
        }
        const s = pullToRefresh.onStart({ y: t.clientY, scrollTop: listScrollEl.scrollTop });
        if (pullIndicatorEl) {
          pullIndicatorEl.dataset.state = s.state;
          pullIndicatorEl.textContent = 'Pull to refresh';
        }
      };

      const onTouchMove = (ev) => {
        if (!nav.getState().isPhone) return;
        const t = ev.touches?.[0];
        if (!t) return;
        if (swipingRow) {
          const sw = swipe.onMove({ x: t.clientX, y: t.clientY });
          if (sw.active && !sw.lockedVertical && sw.deltaX !== 0) {
            swipingRow.dataset.swiping = 'true';
            swipingRow.style.transform = `translateX(${Math.round(sw.deltaX)}px)`;
            return;
          }
          if (sw.lockedVertical) {
            resetSwipeRow();
          }
        }
        const s = pullToRefresh.onMove({ y: t.clientY, scrollTop: listScrollEl.scrollTop });
        ptrReady = Boolean(s.ready);
        if (pullIndicatorEl) {
          pullIndicatorEl.dataset.state = s.state;
          pullIndicatorEl.style.setProperty('--ptr-pull', `${s.pullDistance}px`);
          pullIndicatorEl.textContent = s.state === 'ready' ? 'Release to refresh' : 'Pull to refresh';
        }
      };

      const onTouchEnd = () => {
        if (!nav.getState().isPhone) return;
        if (swipingRow) {
          resetSwipeRow();
          void swipe.onEnd().catch((err) => {
            onToast?.(`Swipe action failed: ${err?.message || 'unknown error'}`);
          });
        }
        if (pullIndicatorEl && ptrReady) {
          pullIndicatorEl.dataset.state = 'refreshing';
          pullIndicatorEl.textContent = 'Refreshing…';
        }
        ptrReady = false;
        void pullToRefresh
          .onEnd()
          .then((res) => {
            if (pullIndicatorEl) {
              pullIndicatorEl.dataset.state = res.state;
              pullIndicatorEl.style.setProperty('--ptr-pull', '0px');
              pullIndicatorEl.textContent = 'Pull to refresh';
            }
          })
          .catch((err) => {
            if (pullIndicatorEl) {
              pullIndicatorEl.dataset.state = 'idle';
              pullIndicatorEl.style.setProperty('--ptr-pull', '0px');
              pullIndicatorEl.textContent = 'Pull to refresh';
            }
            onToast?.(`Refresh failed: ${err?.message || 'unknown error'}`);
          });
      };

      const onTouchCancel = () => {
        resetSwipeRow();
        ptrReady = false;
        swipe.onCancel();
        pullToRefresh.onCancel();
        if (pullIndicatorEl) {
          pullIndicatorEl.dataset.state = 'idle';
          pullIndicatorEl.style.setProperty('--ptr-pull', '0px');
          pullIndicatorEl.textContent = 'Pull to refresh';
        }
      };

      listScrollEl.addEventListener('touchstart', onTouchStart, { passive: true });
      listScrollEl.addEventListener('touchmove', onTouchMove, { passive: true });
      listScrollEl.addEventListener('touchend', onTouchEnd);
      listScrollEl.addEventListener('touchcancel', onTouchCancel);
      cleanups.push(() => {
        listScrollEl.removeEventListener('touchstart', onTouchStart);
        listScrollEl.removeEventListener('touchmove', onTouchMove);
        listScrollEl.removeEventListener('touchend', onTouchEnd);
        listScrollEl.removeEventListener('touchcancel', onTouchCancel);
      });
    }

    if (typeof window !== 'undefined') {
      const onResize = () => nav.setViewportWidth(window.innerWidth);
      window.addEventListener('resize', onResize);
      cleanups.push(() => window.removeEventListener('resize', onResize));
    }

    function updateOfflineBanner(statusArgs) {
      const ind = computeOfflineIndicator(statusArgs);
      if (offlineBannerEl) {
        offlineBannerEl.classList.toggle('hidden', !ind.visible);
        offlineBannerEl.dataset.tone = ind.tone;
        offlineBannerEl.textContent = ind.bannerText;
      }
      return ind;
    }

    return {
      updateOfflineBanner,
      destroy() {
        for (const fn of cleanups) fn();
      },
    };
  }

  return {
    nav,
    setPane,
    swipe,
    pullToRefresh,
    handleNotificationAction,
    computeOfflineIndicator,
    bindDom,
  };
}
