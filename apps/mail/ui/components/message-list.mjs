/**
 * Message List Component
 * Covers: SRC-01, SRC-02, SRC-03, LST-01..LST-08, LST-12.
 * Structured search (local FTS5 + filters), density toggle,
 * sort keys, thread grouping, account color chips, multi-select bulk toolbar.
 */
import { createCharioxMenu } from './menu.mjs';
import {
  accountColor,
  filterVisibleMessageLabels,
  formatCount,
  formatFolderDisplayName,
  formatTimestamp,
  getMonogram,
  parseSearchQuery,
  searchesEverywhere,
} from './utils.mjs';

export const LOCAL_DRAFT_UNSUPPORTED_BULK_ACTIONS = new Set([
  'read',
  'unread',
  'star',
  'archive',
  'move',
  'label',
  'delete_permanent',
]);

export function partitionSelectionByDraft(messages = [], selectedIds = []) {
  const byId = new Map((messages ?? []).map((m) => [m.id, m]));
  const draftIds = [];
  const messageIds = [];
  for (const id of selectedIds ?? []) {
    const item = byId.get(id);
    if (item?.isLocalDraft && item.draftId) {
      draftIds.push(item.draftId);
    } else {
      messageIds.push(id);
    }
  }
  return { draftIds, messageIds };
}

export function applyFolderSwitch({
  state,
  folderKey,
  accountId,
  unifiedInbox,
  setMobilePane,
  closeDrawer,
  rail,
  messageList,
  refreshMessages,
}) {
  if (typeof unifiedInbox === 'boolean') {
    state.unifiedInbox = unifiedInbox;
  }
  if (accountId !== undefined) {
    if (accountId) state.unifiedInbox = false;
    state.selectedAccountId = accountId;
  }
  state.selectedFolder = folderKey;
  state.selectedIds.clear();
  setMobilePane?.('list');
  closeDrawer?.();
  rail?.render?.(state);
  messageList?.clearSelectionUi?.();
  return refreshMessages();
}

export function groupMessagesByThread(messages = [], threaded = true) {
  if (!threaded) {
    return messages.map((m) => ({
      ...m,
      threadCount: 1,
      threadMessageIds: [m.id],
    }));
  }
  const byThread = new Map();
  for (const m of messages) {
    const key = m.threadId || m.id;
    const existing = byThread.get(key);
    if (!existing) {
      byThread.set(key, {
        ...m,
        threadCount: 1,
        threadMessageIds: [m.id],
      });
    } else {
      existing.threadCount += 1;
      existing.threadMessageIds.push(m.id);
      if (m.unread) existing.unread = true;
      if (m.starred) existing.starred = true;
      if (m.hasAttachments) existing.hasAttachments = true;
      if ((m.dateMs || 0) > (existing.dateMs || 0)) {
        existing.dateMs = m.dateMs;
        existing.snippet = m.snippet || existing.snippet;
        existing.from = m.from || existing.from;
      }
    }
  }
  return [...byThread.values()];
}

export function sortMessageItems(items = [], sortBy = 'date', sortDir = 'desc') {
  const dir = sortDir === 'asc' ? 1 : -1;
  return [...items].sort((a, b) => {
    let cmp = 0;
    switch (sortBy) {
      case 'arrival':
        cmp = (a.arrivalMs || a.dateMs || 0) - (b.arrivalMs || b.dateMs || 0);
        break;
      case 'subject':
        cmp = String(a.subject || '').localeCompare(String(b.subject || ''));
        break;
      case 'sender':
        cmp = String(a.from?.name || a.from?.address || '').localeCompare(
          String(b.from?.name || b.from?.address || ''),
        );
        break;
      case 'starred':
        cmp = Number(Boolean(a.starred)) - Number(Boolean(b.starred));
        break;
      case 'unread':
        cmp = Number(Boolean(a.unread)) - Number(Boolean(b.unread));
        break;
      case 'attachment':
        cmp = Number(Boolean(a.hasAttachments)) - Number(Boolean(b.hasAttachments));
        break;
      case 'date':
      default:
        cmp = (a.dateMs || 0) - (b.dateMs || 0);
        break;
    }
    if (cmp === 0) cmp = (a.dateMs || 0) - (b.dateMs || 0);
    return cmp * dir;
  });
}

/** Number of visible rows painted synchronously on initial render before chunked rAF hydration. */
export const INITIAL_VISIBLE_ROWS = 25;
const HYDRATION_BATCH_SIZE = 40;

export function createMessageListView({
  searchInputEl,
  searchAdvToggleEl,
  searchAdvPanelEl,
  filterFromEl,
  filterToEl,
  filterAfterEl,
  filterBeforeEl,
  quickFilterBarEl,
  folderMenuBtnEl,
  folderMenuEl,
  bulkToolbarEl,
  bulkCountEl,
  bulkSelectAllEl,
  listEl,
  statusEl,
  callbacks,
  scheduleFrame = typeof globalThis.requestAnimationFrame === 'function'
    ? (cb) => globalThis.requestAnimationFrame(cb)
    : null,
  cancelFrame = typeof globalThis.cancelAnimationFrame === 'function'
    ? (id) => globalThis.cancelAnimationFrame(id)
    : null,
}) {
  let searchDebounce = null;
  let currentSortDir = 'desc';
  let renderSeq = 0;
  let pendingFrameId = null;
  let renderedListKey = null;
  let renderedRowCount = 0;

  function cancelPendingHydration() {
    renderSeq += 1;
    if (pendingFrameId !== null && cancelFrame) {
      cancelFrame(pendingFrameId);
    }
    pendingFrameId = null;
  }

  function emitSearchUpdate() {
    const parsed = parseSearchQuery(searchInputEl?.value || '');
    const fromVal = filterFromEl?.value.trim() || parsed.from;
    const toVal = filterToEl?.value.trim() || parsed.to;
    const afterMs = filterAfterEl?.value ? Date.parse(filterAfterEl.value) : parsed.sinceMs;
    const beforeMs = filterBeforeEl?.value ? Date.parse(filterBeforeEl.value) : parsed.beforeMs;

    callbacks.onSearchChange({
      rawQuery: searchInputEl?.value || '',
      query: parsed.query,
      from: fromVal || '',
      to: toVal || '',
      folder: parsed.folder || '',
      accountId: parsed.accountId || '',
      unreadOnly: parsed.unreadOnly,
      starredOnly: parsed.starredOnly,
      hasAttachment: parsed.hasAttachment,
      sinceMs: Number.isFinite(afterMs) ? afterMs : null,
      beforeMs: Number.isFinite(beforeMs) ? beforeMs : null,
    });
  }

  searchInputEl?.addEventListener('input', () => {
    clearTimeout(searchDebounce);
    searchDebounce = setTimeout(emitSearchUpdate, 180);
  });
  searchInputEl?.addEventListener('keydown', (e) => {
    if (e.key === 'Enter') {
      clearTimeout(searchDebounce);
      emitSearchUpdate();
    }
  });
  [filterFromEl, filterToEl, filterAfterEl, filterBeforeEl].forEach((input) => {
    input?.addEventListener('change', emitSearchUpdate);
  });

  searchAdvToggleEl?.addEventListener('click', () => {
    const hidden = searchAdvPanelEl?.classList.toggle('hidden');
    searchAdvToggleEl.setAttribute('aria-expanded', String(!hidden));
  });

  quickFilterBarEl?.addEventListener('click', (e) => {
    const btn = e.target.closest('button[data-filter]');
    if (!btn) return;
    callbacks.onQuickFilter(btn.dataset.filter);
  });

  createCharioxMenu({
    triggerEl: folderMenuBtnEl,
    menuEl: folderMenuEl,
    onSelect: (item) => {
      const sortKey = item.dataset?.listSort;
      if (sortKey) {
        callbacks.onSortChange(sortKey, undefined);
        return;
      }
      if (item.dataset?.listSortDir === 'toggle') {
        callbacks.onSortChange(undefined, currentSortDir === 'desc' ? 'asc' : 'desc');
        return;
      }
      const density = item.dataset?.listDensity;
      if (density) {
        callbacks.onDensityChange(density);
        return;
      }
      if (item.dataset?.listToggle === 'threaded') {
        callbacks.onToggleThreaded();
        return;
      }
      const action = item.dataset?.folderAction;
      if (action) callbacks.onFolderMaintenance(action);
    },
  });

  // A refresh builds the rows anew. A press that began on a row before it and ends after it still belongs to that email.
  let pressed = null;
  // The browser itself sends no click then. A finger is looked up when it is lifted and needs no help.
  listEl?.addEventListener('pointerdown', ({ target, button, pointerType, clientX, clientY }) => {
    const row = button === 0 && pointerType !== 'touch' && target.closest?.('.msg-row');
    pressed = row ? { row, clientX, clientY, control: ['input', '.star-btn'].find((name) => target.closest(name)) } : null;
  });
  listEl?.addEventListener('pointerup', ({ clientX, clientY }) => {
    const press = pressed;
    pressed = null;
    if (!press || press.row.isConnected || Math.hypot(clientX - press.clientX, clientY - press.clientY) > 8) return;
    const row = [...listEl.children].find((each) => each.dataset.messageId === press.row.dataset.messageId);
    (press.control ? row?.querySelector(press.control) : row)?.click();
  });

  bulkSelectAllEl?.addEventListener('change', () => {
    callbacks.onSelectAllToggle(Boolean(bulkSelectAllEl.checked));
  });

  bulkToolbarEl?.addEventListener('click', (e) => {
    const btn = e.target.closest('button[data-bulk-action]');
    if (!btn || btn.disabled) return;
    callbacks.onBulkAction(btn.dataset.bulkAction);
  });

  function render(state) {
    const accountsById = new Map((state.accounts ?? []).map((a) => [a.id, a]));
    const grouped = groupMessagesByThread(state.messages ?? [], state.uiPrefs.threadedView !== false);
    const items = sortMessageItems(grouped, state.sortBy, state.sortDir);

    // Sync list menu checked states (sort, sort direction, density, threaded view)
    currentSortDir = state.sortDir || 'desc';
    if (folderMenuEl) {
      for (const btn of folderMenuEl.querySelectorAll('[data-list-sort]')) {
        const active = btn.dataset.listSort === state.sortBy;
        btn.setAttribute('aria-checked', String(active));
        btn.classList.toggle('selected', active);
      }
      const dirBtn = folderMenuEl.querySelector('[data-list-sort-dir="toggle"]');
      if (dirBtn) {
        const lbl = dirBtn.querySelector('.chariox-menu-label');
        const text = currentSortDir === 'desc' ? 'Order: Newest first' : 'Order: Oldest first';
        if (lbl) lbl.textContent = text;
        else dirBtn.textContent = text;
      }
      const curDensity = state.preferences.messageListDensity || 'comfortable';
      for (const btn of folderMenuEl.querySelectorAll('[data-list-density]')) {
        const active = btn.dataset.listDensity === curDensity;
        btn.setAttribute('aria-checked', String(active));
        btn.classList.toggle('selected', active);
      }
      const threadedBtn = folderMenuEl.querySelector('[data-list-toggle="threaded"]');
      if (threadedBtn) {
        const threaded = state.uiPrefs.threadedView !== false;
        threadedBtn.setAttribute('aria-checked', String(threaded));
        threadedBtn.classList.toggle('selected', threaded);
      }
    }

    // Quick filter pills
    if (quickFilterBarEl) {
      for (const btn of quickFilterBarEl.querySelectorAll('button[data-filter]')) {
        btn.classList.toggle('active', btn.dataset.filter === state.quickFilter);
      }
    }

    // Bulk toolbar
    const selectedCount = state.selectedIds.size;
    if (bulkToolbarEl) {
      bulkToolbarEl.classList.toggle('hidden', selectedCount === 0);
      if (bulkCountEl) bulkCountEl.textContent = `${selectedCount} selected`;
      if (bulkSelectAllEl) {
        bulkSelectAllEl.checked = items.length > 0 && selectedCount >= items.length;
      }
      const { draftIds, messageIds } = partitionSelectionByDraft(state.messages, state.selectedIds);
      const onlyLocalDraftsSelected = draftIds.length > 0 && messageIds.length === 0;
      for (const btn of bulkToolbarEl.querySelectorAll('button[data-bulk-action]')) {
        const action = btn.dataset.bulkAction;
        const unsupported = onlyLocalDraftsSelected && LOCAL_DRAFT_UNSUPPORTED_BULK_ACTIONS.has(action);
        btn.disabled = unsupported;
        if (unsupported) {
          btn.setAttribute('aria-disabled', 'true');
        } else {
          btn.setAttribute('aria-disabled', 'false');
        }
      }
    }

    const matchesScope = (accId) =>
      state.unifiedInbox || !state.selectedAccountId || accId === state.selectedAccountId;
    const scopedAccounts = (state.accounts ?? []).filter((a) => matchesScope(a.id));
    const isSyncing =
      (Boolean(state.syncing) && (!state.syncingAccountId || matchesScope(state.syncingAccountId))) ||
      (Boolean(state.syncingAccountId) && matchesScope(state.syncingAccountId)) ||
      scopedAccounts.some((a) => a.status === 'syncing');
    const neverSyncedError =
      scopedAccounts.length > 0 && scopedAccounts.some((a) => a.status === 'error' && !a.hasSynced);

    if (statusEl) {
      const folderName = searchesEverywhere(state) ? 'All folders' : formatFolderDisplayName(state.searchFilters?.folder || state.selectedFolder);
      if (items.length === 0 && (isSyncing || neverSyncedError)) {
        statusEl.textContent = folderName;
      } else {
        const unit = state.uiPrefs.threadedView !== false ? 'conversation' : 'message';
        statusEl.textContent = `${folderName} · ${formatCount(items.length, unit)}`;
      }
    }

    if (!listEl) return;
    cancelPendingHydration();
    const seq = renderSeq;

    const sf = state.searchFilters || {};
    const listKey = [
      state.unifiedInbox ? 'unified' : (state.selectedAccountId || ''),
      state.selectedFolder || '',
      state.quickFilter || 'all',
      sf.rawQuery || '',
      sf.from || '',
      sf.to || '',
    ].join('\0');

    if (items.length === 0) {
      const empty = document.createElement('li');
      empty.className = 'list-empty';
      if ((state.accounts?.length ?? 0) === 0 && !state.searchFilters.rawQuery) {
        empty.classList.add('list-empty-no-account');
        const heading = document.createElement('p');
        heading.className = 'list-empty-title';
        heading.textContent = 'No mailbox connected yet.';
        const hint = document.createElement('p');
        hint.className = 'list-empty-hint';
        hint.textContent = 'Connect an email account to read and send mail here.';
        const addBtn = document.createElement('button');
        addBtn.type = 'button';
        addBtn.className = 'btn-primary list-empty-add-account';
        addBtn.dataset.action = 'empty-add-account';
        addBtn.textContent = 'Add account';
        addBtn.addEventListener('click', () => callbacks.onAddAccount?.());
        empty.append(heading, hint, addBtn);
      } else if (!state.searchFilters.rawQuery && isSyncing) {
        empty.classList.add('list-empty-syncing');
        const heading = document.createElement('p');
        heading.className = 'list-empty-title';
        heading.textContent = 'Syncing your mail…';
        const hint = document.createElement('p');
        hint.className = 'list-empty-hint';
        hint.textContent = 'Your messages will appear here automatically.';
        empty.append(heading, hint);
      } else if (!state.searchFilters.rawQuery && neverSyncedError) {
        empty.classList.add('list-empty-error');
        const heading = document.createElement('p');
        heading.className = 'list-empty-title';
        heading.textContent = 'Your mail could not be fetched yet.';
        const retryBtn = document.createElement('button');
        retryBtn.type = 'button';
        retryBtn.className = 'btn-primary list-empty-retry-sync';
        retryBtn.dataset.action = 'empty-retry-sync';
        retryBtn.textContent = 'Try again';
        retryBtn.addEventListener('click', () => callbacks.onRetrySync?.());
        empty.append(heading, retryBtn);
      } else {
        empty.textContent = state.searchFilters.rawQuery
          ? 'No messages match your search.'
          : 'No messages in this folder.';
      }
      listEl.replaceChildren(empty);
      renderedListKey = listKey;
      renderedRowCount = 0;
      return;
    }

    const dateMode = state.uiPrefs.dateFormat || 'contextual';
    const showAccountRing = (state.accounts?.length ?? 0) > 1;
    const isSentFolder = String(state.selectedFolder || '').toLowerCase() === 'sent';
    const selectedMessageId = state.selectedMessage?.id ?? null;
    const selectedThreadId = state.selectedThreadId ?? null;
    const selectedIds = new Set(state.selectedIds);

    function buildRow(m) {
      const li = document.createElement('li');
      const rowIds = Array.isArray(m.threadMessageIds) && m.threadMessageIds.length > 0
        ? m.threadMessageIds
        : [m.id];
      const isCurrent = selectedMessageId === m.id || (selectedThreadId !== null && selectedThreadId === m.threadId);
      const isChecked = rowIds.every((id) => selectedIds.has(id));
      li.className = `msg-row${m.unread ? ' unread' : ''}${isCurrent ? ' selected' : ''}${isChecked ? ' checked' : ''}`;
      li.dataset.messageId = m.id;
      li.dataset.threadId = m.threadId || '';
      li.setAttribute('role', 'option');
      li.setAttribute('aria-selected', String(isCurrent));

      // Col 1: Checkbox + unread dot
      const selectCol = document.createElement('div');
      selectCol.className = 'msg-select-col';
      const cb = document.createElement('input');
      cb.type = 'checkbox';
      cb.checked = isChecked;
      cb.setAttribute('aria-label', `Select ${m.subject || 'message'}`);
      cb.addEventListener('click', (ev) => {
        ev.stopPropagation();
        callbacks.onToggleSelect(rowIds, cb.checked);
      });
      const dot = document.createElement('span');
      dot.className = `unread-dot${m.unread ? '' : ' read'}`;
      dot.title = m.unread ? 'Unread' : 'Read';
      selectCol.append(cb, dot);

      // Col 2: Sender avatar monogram
      const correspondent = isSentFolder && m.to?.[0]
        ? `To: ${m.to[0].name || m.to[0].address}`
        : m.from?.name || m.from?.address || '(unknown)';
      const avatar = document.createElement('span');
      avatar.className = 'account-avatar';
      avatar.textContent = getMonogram(correspondent);
      // With several accounts the ring says which one the email is in, as beside the account's name in the rail.
      if (showAccountRing) {
        const acc = accountsById.get(m.accountId);
        avatar.classList.add('ring');
        avatar.style.borderColor = accountColor(acc ?? { id: m.accountId });
        avatar.title = acc ? `${acc.displayName} <${acc.email}>` : m.accountId;
      }

      // Col 3: Content
      const main = document.createElement('div');
      main.className = 'msg-main';

      const top = document.createElement('div');
      top.className = 'msg-top-line';

      const sender = document.createElement('span');
      sender.className = 'msg-sender';
      sender.textContent = correspondent;
      top.append(sender);

      if (m.threadCount > 1) {
        const cnt = document.createElement('span');
        cnt.className = 'msg-thread-count';
        cnt.textContent = String(m.threadCount);
        cnt.title = `${m.threadCount} messages in thread`;
        top.append(cnt);
      }

      const date = document.createElement('span');
      date.className = 'msg-date';
      date.textContent = formatTimestamp(m.dateMs, dateMode);
      top.append(date);

      const subjLine = document.createElement('div');
      subjLine.className = 'msg-subject-line';

      const subj = document.createElement('span');
      subj.className = 'msg-subject';
      subj.textContent = m.subject || '(no subject)';

      const indicators = document.createElement('span');
      indicators.className = 'msg-indicators';
      if (m.hasAttachments) {
        const att = document.createElement('span');
        att.title = 'Has attachment';
        att.textContent = '📎';
        att.style.fontSize = '11px';
        indicators.append(att);
      }
      if (!m.isLocalDraft) {
        const star = document.createElement('button');
        star.type = 'button';
        star.className = `star-btn${m.starred ? ' starred' : ''}`;
        star.textContent = m.starred ? '★' : '☆';
        star.title = m.starred ? 'Unstar' : 'Star';
        star.setAttribute('aria-label', m.starred ? 'Remove star' : 'Star message');
        star.addEventListener('click', (ev) => {
          ev.stopPropagation();
          callbacks.onToggleStar(m.id, !m.starred);
        });
        indicators.append(star);
      }

      subjLine.append(subj, indicators);

      const notOpened = state.notOpened?.id === m.id ? state.notOpened.text : null;
      const snippet = document.createElement('div');
      snippet.className = notOpened ? 'msg-not-opened' : 'msg-snippet';
      if (notOpened) snippet.setAttribute('role', 'status');
      snippet.textContent = notOpened ?? (m.snippet || '');

      main.append(top, subjLine, snippet);

      const visibleLabels = filterVisibleMessageLabels(m.labels);
      if (visibleLabels.length > 0) {
        const labelsRow = document.createElement('div');
        labelsRow.className = 'msg-labels';
        for (const lbl of visibleLabels.slice(0, 4)) {
          const tag = document.createElement('span');
          tag.className = 'label-tag';
          tag.textContent = lbl;
          labelsRow.append(tag);
        }
        main.append(labelsRow);
      }

      li.append(selectCol, avatar, main);
      li.addEventListener('click', () => callbacks.onOpenMessage(m));
      return li;
    }

    // Preserve the already-rendered scroll range on same-view rerenders (checkbox
    // selection, opening a conversation, refreshes) so replacing children never
    // shrinks scrollHeight and clamps scrollTop. Use two-stage first paint only
    // for initial population or folder/filter switches.
    const sameListView = renderedListKey !== null && renderedListKey === listKey && renderedRowCount > 0;
    const prevScrollTop = sameListView ? Number(listEl.scrollTop || 0) : 0;
    const syncCount = sameListView
      ? Math.min(items.length, Math.max(INITIAL_VISIBLE_ROWS, renderedRowCount))
      : Math.min(items.length, INITIAL_VISIBLE_ROWS);

    if (syncCount >= items.length || !scheduleFrame) {
      listEl.replaceChildren(...items.map(buildRow));
      renderedListKey = listKey;
      renderedRowCount = items.length;
      if (sameListView && prevScrollTop > 0) {
        listEl.scrollTop = prevScrollTop;
      } else if (!sameListView && listEl.scrollTop) {
        listEl.scrollTop = 0;
      }
      return;
    }

    // Two-stage first paint: commit the visible rows immediately, then hydrate
    // off-screen rows in bounded rAF chunks guarded by renderSeq.
    listEl.replaceChildren(...items.slice(0, syncCount).map(buildRow));
    renderedListKey = listKey;
    renderedRowCount = syncCount;
    if (sameListView && prevScrollTop > 0) {
      listEl.scrollTop = prevScrollTop;
    } else if (!sameListView && listEl.scrollTop) {
      listEl.scrollTop = 0;
    }
    let cursor = syncCount;
    const hydrateNext = () => {
      pendingFrameId = null;
      if (seq !== renderSeq) return;
      const end = Math.min(cursor + HYDRATION_BATCH_SIZE, items.length);
      const batch = [];
      for (let i = cursor; i < end; i += 1) {
        batch.push(buildRow(items[i]));
      }
      if (batch.length > 0) {
        listEl.append(...batch);
      }
      cursor = end;
      renderedRowCount = cursor;
      if (cursor < items.length) {
        pendingFrameId = scheduleFrame(hydrateNext);
      }
    };
    pendingFrameId = scheduleFrame(hydrateNext);
  }

  function clearSelectionUi() {
    cancelPendingHydration();
    bulkToolbarEl?.classList.add('hidden');
    if (bulkSelectAllEl) bulkSelectAllEl.checked = false;
  }

  return { render, clearSelectionUi };
}
