/**
 * Mail Rail Component (Accounts, Unified Inbox, Collapsible Folder Tree, Outbox Badge)
 * Covers: ACC-02, ACC-03, ACC-04, FLD-01, FLD-02, FLD-03, FLD-06, CMP-07.
 */
import {
  ACCOUNT_AVATAR_ICONS,
  buildFolderTree,
  colorForString,
  describeAccountError,
  getMonogram,
  summarizeOutboxCounts,
} from './utils.mjs';

const UNIFIED_FOLDERS = Object.freeze([
  { path: 'inbox', specialUse: 'inbox', label: 'Unified Inbox' },
  { path: 'drafts', specialUse: 'drafts', label: 'Drafts' },
  { path: 'sent', specialUse: 'sent', label: 'Sent' },
  { path: 'archive', specialUse: 'archive', label: 'Archive' },
  { path: 'spam', specialUse: 'spam', label: 'Spam' },
  { path: 'trash', specialUse: 'trash', label: 'Trash' },
]);

function renderAvatarEl(account) {
  const avatar = account.avatar || {};
  const color = account.color || colorForString(account.email || account.id);
  const el = document.createElement('span');
  el.className = 'account-avatar';
  el.style.borderColor = color;
  if (avatar.mode === 'image' && avatar.imageUrl) {
    const img = document.createElement('img');
    img.src = avatar.imageUrl;
    img.alt = account.displayName || account.email;
    img.referrerPolicy = 'no-referrer';
    el.append(img);
  } else if (avatar.mode === 'icon' && avatar.iconId) {
    const icon = ACCOUNT_AVATAR_ICONS.find((i) => i.id === avatar.iconId);
    el.textContent = icon ? icon.glyph : getMonogram(account.displayName || account.email);
  } else {
    el.textContent = avatar.monogram || getMonogram(account.displayName || account.email);
  }
  return el;
}

export function createRailView({
  accountListEl,
  favoritesListEl,
  favoritesSectionEl,
  folderListEl,
  folderFilterInputEl,
  outboxBtnEl,
  outboxSummaryEl,
  unifiedToggleBtnEl,
  callbacks,
}) {
  const collapsedPaths = new Set();
  let folderFilterText = '';

  if (folderFilterInputEl) {
    folderFilterInputEl.addEventListener('input', (e) => {
      folderFilterText = e.target.value;
      callbacks.onFolderFilterChange?.(folderFilterText);
    });
  }

  function renderAccountItem(acc, selectedAccountId, unifiedMode) {
    const li = document.createElement('li');
    const btn = document.createElement('button');
    btn.type = 'button';
    btn.className = `rail-item${!unifiedMode && selectedAccountId === acc.id ? ' active' : ''}`;
    btn.dataset.accountId = acc.id;

    const avatar = renderAvatarEl(acc);
    const label = document.createElement('span');
    label.className = 'rail-item-label';
    label.textContent = acc.displayName || acc.email;
    label.title = acc.email;

    const meta = document.createElement('span');
    meta.className = 'rail-item-meta';

    const dot = document.createElement('span');
    dot.className = `rail-dot${
      acc.lastErrorCode ? ' danger' : acc.status === 'syncing' ? ' warn' : acc.status === 'offline' ? ' muted' : ''
    }`;
    dot.title = describeAccountError(acc.lastErrorCode) || (acc.status === 'syncing' ? 'Fetching mail' : 'Connected');
    meta.append(dot);

    if (acc.unreadCount > 0) {
      const badge = document.createElement('span');
      badge.className = 'rail-pill unread';
      badge.textContent = String(acc.unreadCount);
      meta.append(badge);
    }

    btn.append(avatar, label, meta);
    btn.addEventListener('click', () => callbacks.onSelectAccount(acc.id));
    li.append(btn);
    return li;
  }

  function renderFolderNode(node, state, depth = 0) {
    const frag = document.createDocumentFragment();
    const li = document.createElement('li');
    const key = node.specialUse || node.path;
    const isActive = state.selectedFolder === key || state.selectedFolder === node.path;
    const hasChildren = Array.isArray(node.children) && node.children.length > 0;
    const isCollapsed = collapsedPaths.has(`${node.accountId || 'unified'}:${node.path}`);

    const btn = document.createElement('button');
    btn.type = 'button';
    btn.className = `rail-item${isActive ? ' active' : ''}`;
    btn.style.paddingLeft = `${8 + depth * 14}px`;
    btn.dataset.folderKey = key;

    if (hasChildren) {
      const chev = document.createElement('span');
      chev.className = 'rail-chevron';
      chev.textContent = isCollapsed ? '▸' : '▾';
      chev.title = isCollapsed ? 'Expand folder' : 'Collapse folder';
      chev.addEventListener('click', (ev) => {
        ev.stopPropagation();
        const ck = `${node.accountId || 'unified'}:${node.path}`;
        if (collapsedPaths.has(ck)) collapsedPaths.delete(ck);
        else collapsedPaths.add(ck);
        render(state);
      });
      btn.append(chev);
    }

    const label = document.createElement('span');
    label.className = 'rail-item-label';
    label.textContent = node.label || node.path;
    label.title = node.path;

    const meta = document.createElement('span');
    meta.className = 'rail-item-meta';

    if (node.pushEnabled) {
      const push = document.createElement('span');
      push.className = 'folder-indicator push-on';
      push.textContent = '⚡';
      push.title = 'New mail arrives at once';
      meta.append(push);
    }
    if (node.notifyEnabled) {
      const notify = document.createElement('span');
      notify.className = 'folder-indicator notify-on';
      notify.textContent = '●';
      notify.title = 'Notifications enabled';
      meta.append(notify);
    }
    if (node.unreadCount > 0) {
      const pill = document.createElement('span');
      pill.className = 'rail-pill unread';
      pill.textContent = String(node.unreadCount);
      meta.append(pill);
    }

    btn.append(label, meta);
    btn.addEventListener('click', () => callbacks.onSelectFolder(key, node.accountId ?? null));
    li.append(btn);
    frag.append(li);

    if (hasChildren && !isCollapsed) {
      for (const child of node.children) {
        frag.append(renderFolderNode(child, state, depth + 1));
      }
    }
    return frag;
  }

  function render(state) {
    const accounts = state.accounts ?? [];
    const totalUnread = accounts.reduce((sum, a) => sum + (Number(a.unreadCount) || 0), 0);

    // Unified Inbox toggle button
    if (unifiedToggleBtnEl) {
      unifiedToggleBtnEl.classList.toggle('active', state.unifiedInbox);
      unifiedToggleBtnEl.setAttribute('aria-pressed', String(Boolean(state.unifiedInbox)));
      const badgeEl = unifiedToggleBtnEl.querySelector('.rail-pill');
      if (badgeEl) {
        badgeEl.textContent = String(totalUnread);
        badgeEl.classList.toggle('hidden', totalUnread === 0);
      }
    }

    // Accounts list
    if (accountListEl) {
      const items = accounts.map((acc) => renderAccountItem(acc, state.selectedAccountId, state.unifiedInbox));
      if (items.length === 0) {
        const empty = document.createElement('li');
        empty.className = 'rail-item';
        empty.textContent = 'No accounts configured';
        items.push(empty);
      }
      accountListEl.replaceChildren(...items);
    }

    // Pinned / Top-group favorite folders (FLD-03)
    const activeAccountId = state.unifiedInbox ? null : state.selectedAccountId;
    const pinnedFolders = (state.folders ?? []).filter(
      (f) => f.inTopGroup && (!activeAccountId || f.accountId === activeAccountId),
    );
    if (favoritesSectionEl && favoritesListEl) {
      if (pinnedFolders.length > 0) {
        favoritesSectionEl.classList.remove('hidden');
        favoritesListEl.replaceChildren(...pinnedFolders.map((f) => renderFolderNode({ ...f, children: [] }, state, 0)));
      } else {
        favoritesSectionEl.classList.add('hidden');
        favoritesListEl.replaceChildren();
      }
    }

    // Collapsible nested folder tree (FLD-01 / FLD-02)
    if (folderListEl) {
      if (state.unifiedInbox || !state.selectedAccountId) {
        const unreadByRole = new Map();
        for (const f of state.folders ?? []) {
          const role = f.specialUse || f.path?.toLowerCase();
          if (role) unreadByRole.set(role, (unreadByRole.get(role) || 0) + (Number(f.unreadCount) || 0));
        }
        const filtered = UNIFIED_FOLDERS.filter(
          (f) => !folderFilterText.trim() || f.label.toLowerCase().includes(folderFilterText.trim().toLowerCase()),
        ).map((f) => ({ ...f, unreadCount: unreadByRole.get(f.specialUse) || 0, children: [] }));
        folderListEl.replaceChildren(...filtered.map((n) => renderFolderNode(n, state, 0)));
      } else {
        const accountFolders = (state.folders ?? []).filter((f) => f.accountId === state.selectedAccountId);
        const tree = buildFolderTree(accountFolders, folderFilterText);
        if (tree.length === 0) {
          const empty = document.createElement('li');
          empty.className = 'rail-item';
          empty.textContent = folderFilterText ? 'No matching folders' : 'No folders yet';
          folderListEl.replaceChildren(empty);
        } else {
          folderListEl.replaceChildren(...tree.map((n) => renderFolderNode(n, state, 0)));
        }
      }
    }

    // Outbox badge showing queued / partial_failure / paused_rebind / uncertain / failed counts
    const outboxCounts = summarizeOutboxCounts(state.outboxPending ?? []);
    if (outboxBtnEl && outboxSummaryEl) {
      const parts = [];
      if (outboxCounts.queued > 0) parts.push(`${outboxCounts.queued} waiting`);
      if (outboxCounts.partial_failure > 0) parts.push(`${outboxCounts.partial_failure} partly sent`);
      if (outboxCounts.paused_rebind > 0) parts.push(`${outboxCounts.paused_rebind} paused`);
      if (outboxCounts.uncertain > 0) parts.push(`${outboxCounts.uncertain} not certain`);
      if (outboxCounts.failed > 0) parts.push(`${outboxCounts.failed} not sent`);

      outboxSummaryEl.textContent = outboxCounts.total > 0 ? String(outboxCounts.total) : '0';
      outboxSummaryEl.className = `rail-pill${
        outboxCounts.needsAttention > 0 ? ' warn' : outboxCounts.total > 0 ? ' unread' : ''
      }`;
      outboxBtnEl.title = parts.length > 0 ? `Outbox: ${parts.join(', ')}` : 'Outbox (empty)';
      const detail = outboxBtnEl.querySelector('.outbox-sub');
      if (detail) detail.textContent = parts.join(' · ');
    }
  }

  return { render };
}
