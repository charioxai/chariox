// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
/**
 * Chariox Mail — App View Coordinator (M3)
 * Clean wiring only: connects `window.chariox` (`chariox.call`, `chariox.changes`,
 * `chariox.view.beforeUpdate`, `chariox.view.onHandoff`, `chariox.onNavigate`),
 * global keyboard shortcuts, offline/account health banners, Undo toast, and view modules.
 */
import { ask, closeActionModal, isActionModalOpen, openActionModal, tell } from './components/action-modal.mjs';
import { createComposerController } from './components/composer.mjs';
import { describeSending } from './components/outbox-words.mjs';
import { readLink } from './components/link-address.mjs';
import { createPhoneController } from './components/phone-controller.mjs';
import {
  applyFolderSwitch,
  createMessageListView,
  groupMessagesByThread,
  partitionSelectionByDraft,
  sortMessageItems,
} from './components/message-list.mjs';
import { createRailView } from './components/rail.mjs';
import { createImageLoader } from './components/image-loader.mjs';
import { saveReceivedFile } from './components/received-files.mjs';
import { createReaderView } from './components/reader.mjs';
import { createSettingsController } from './components/settings.mjs';
import { createTriageDrawerView } from './components/triage-drawer.mjs';
import { fetchRest, hasRest } from './components/whole-message.mjs';
import {
  MAX_QUOTED_BYTES,
  accountTrouble,
  applyFlagPatchToSelection,
  createRemoteImagePolicy,
  draftInput,
  formatCount,
  resolveKeyboardShortcut,
  searchesEverywhere,
} from './components/utils.mjs';

const el = (id) => document.getElementById(id);

const UI_PREFS_STORAGE_KEY = 'chariox.mail.uiPrefs.v1';

function loadLocalUiPrefs() {
  try {
    const raw = window.localStorage?.getItem(UI_PREFS_STORAGE_KEY);
    return raw ? JSON.parse(raw) : {};
  } catch {
    return {};
  }
}

function saveLocalUiPrefs(obj) {
  try {
    window.localStorage?.setItem(UI_PREFS_STORAGE_KEY, JSON.stringify(obj));
  } catch {
    // Opaque storage quota fallback
  }
}

const storedUi = loadLocalUiPrefs();

const state = {
  revision: 0,
  offline: false,
  notOpened: null, // { id, text }: the email pressed last, when it did not open for want of a connection
  accounts: [],
  folders: [],
  messages: [],
  outboxPending: [],
  unifiedInbox: true,
  selectedAccountId: null,
  selectedFolder: 'inbox',
  selectedMessage: null,
  selectedThreadId: null,
  selectedThreadMessages: [],
  selectedIds: new Set(),
  quickFilter: 'all',
  sortBy: 'date',
  sortDir: 'desc',
  searchFilters: {
    rawQuery: '',
    query: '',
    from: '',
    to: '',
    folder: '',
    accountId: '',
    unreadOnly: false,
    starredOnly: false,
    hasAttachment: false,
    sinceMs: null,
    beforeMs: null,
  },
  preferences: {
    hideUserAgent: true,
    hideTimezone: false,
    blockRemoteImages: true,
    defaultView: 'unified',
    messageListDensity: 'comfortable',
    swipeLeft: 'archive',
    swipeRight: 'toggle_read',
    confirmDelete: false,
    undoSendDelaySeconds: 0,
    theme: 'system',
  },
  uiPrefs: {
    threadedView: true,
    fontScale: 'default',
    dateFormat: 'contextual',
    previewLines: 2,
    splitViewMode: 'auto',
    deletePolicy: 'trash',
    postRemoveNav: 'next',
    markReadOnDelete: true,
    subscribedOnly: false,
    reducedMotion: false,
    ...storedUi.uiPrefs,
  },
  accountAppearance: storedUi.accountAppearance || {},
  identitiesByAccount: {},
  remoteImagePolicy: createRemoteImagePolicy([]),
  // Remote images the kernel loaded on the person's request, by address (chariox.images.load).
  loadedImages: new Map(),
  lastUndo: null,
  hostThemeTokens: null,
  syncing: false,
  syncingAccountId: null,
};

let manualSyncInFlight = false;
let pendingConnectedEmail = null;
let manualSyncAccountId = null;
function hasSyncingAccount() {
  return (state.accounts ?? []).some((a) => a.status === 'syncing');
}

function persistLocalPrefs() {
  saveLocalUiPrefs({
    uiPrefs: state.uiPrefs,
    accountAppearance: state.accountAppearance,
  });
}

function applyDocumentTokens() {
  const root = document.documentElement;
  const theme = state.preferences.theme || 'system';
  const hostBase = root.dataset.charioxTheme;
  if (theme === 'light' || theme === 'dark') {
    root.dataset.theme = theme;
  } else if (hostBase === 'light' || hostBase === 'dark') {
    root.dataset.theme = hostBase;
  } else {
    delete root.dataset.theme;
  }
  root.dataset.density = state.preferences.messageListDensity || 'comfortable';
  root.dataset.fontScale = state.uiPrefs.fontScale || 'default';
  root.dataset.previewLines = String(state.uiPrefs.previewLines ?? 2);
  root.style.setProperty('--preview-lines', String(state.uiPrefs.previewLines ?? 2));
  root.dataset.reducedMotion = String(Boolean(state.uiPrefs.reducedMotion));

  const shell = el('mail-shell');
  if (shell) {
    shell.dataset.split = state.uiPrefs.splitViewMode || 'auto';
  }
}

function setStatus(text) {
  const pill = el('status-pill');
  if (!pill) return;
  const trimmed = String(text || '').trim();
  const idle = !trimmed || trimmed.toLowerCase() === 'ready';
  pill.textContent = idle ? '' : trimmed;
  pill.classList.toggle('hidden', idle);
}

let toastTimer = null;
let calendarDisconnectedNotice = null;
/** `undoToken`: what the machine takes back; `undo`: what this page takes back, and says so itself. */
function showToast(text, { undoToken = null, undo = null, tone = null } = {}) {
  const bar = el('toast-bar');
  const txt = el('toast-text');
  const undoBtn = el('btn-toast-undo');
  if (!bar || !txt) return;
  txt.textContent = text;
  bar.classList.toggle('tone-danger', tone === 'danger');
  state.lastUndo = undo ?? (undoToken ? () => undoOnMachine(undoToken) : null);
  undoBtn?.classList.toggle('hidden', !state.lastUndo);
  bar.classList.remove('hidden');
  clearTimeout(toastTimer);
  toastTimer = setTimeout(() => {
    bar.classList.add('hidden');
  }, 6000);
}

function showGlobalBanner(text, { tone = 'warn', actionLabel = null, onAction = null } = {}) {
  const banner = el('global-banner');
  const txt = el('global-banner-text');
  const btn = el('btn-banner-action');
  if (!banner || !txt) return;
  if (!text) {
    banner.classList.add('hidden');
    return;
  }
  banner.classList.remove('hidden', 'tone-danger');
  if (tone === 'danger') banner.classList.add('tone-danger');
  txt.textContent = text;
  if (btn) {
    if (actionLabel && onAction) {
      btn.textContent = actionLabel;
      btn.classList.remove('hidden');
      btn.onclick = onAction;
    } else {
      btn.classList.add('hidden');
      btn.onclick = null;
    }
  }
}

// Without a network a call waits until there is one again. Whoever only wants to look is told after a while; what the
// person does is left waiting, so it still happens.
const LOOKING = new Set(['view_state', 'mail_preferences', 'mail_search', 'mail_read', 'mail_draft_get']);
const LOOKING_ENDS_MS = 8000;
const LOOKING_ENDS_OFFLINE_MS = 2000;

function withinTime(call) {
  let timer;
  const late = new Promise((_, reject) => {
    timer = setTimeout(() => reject(Object.assign(new Error('There is no connection right now.'), { code: 'OFFLINE' })), state.offline ? LOOKING_ENDS_OFFLINE_MS : LOOKING_ENDS_MS);
  });
  return Promise.race([call, late]).finally(() => clearTimeout(timer));
}

async function callBackend(method, input = {}) {
  if (!window.chariox?.call) {
    throw new Error('Chariox host bridge unavailable');
  }
  try {
    const call = window.chariox.call(method, input);
    const res = await (LOOKING.has(method) ? withinTime(call) : call);
    if (state.offline) {
      state.offline = false;
      updateHealthBanner();
    }
    return res;
  } catch (err) {
    if (err?.code === 'OFFLINE' || err?.code === 'VIEW_CLOSED' || /network|offline|unavailable/i.test(err?.message || '')) {
      state.offline = true;
      updateHealthBanner();
    }
    throw err;
  }
}

/** Says on the pressed row that it did not open: the bar above the list already says why. */
function answerOnRow(id, text = null) {
  if (!text && !state.notOpened) return;
  state.notOpened = text ? { id, text } : null;
  messageList.render(state);
}

function updateHealthBanner() {
  if (!state.offline) answerOnRow(null);
  if (state.offline) {
    showGlobalBanner('You are offline. Emails open again when there is a connection, and what you send goes out then.', {
      tone: 'warn',
      actionLabel: 'Try again',
      onAction: () => void triggerSync(),
    });
    return;
  }
  const errored = state.accounts.find((a) => a.lastErrorCode);
  if (errored) {
    const { text, action, opens } = accountTrouble(errored);
    showGlobalBanner(text, {
      tone: 'danger',
      actionLabel: action,
      onAction: () => settings.open(state, opens, { account: errored }),
    });
    return;
  }
  const needsOutbox = state.outboxPending.filter((o) =>
    ['paused_rebind', 'partial_failure', 'uncertain', 'failed'].includes(o.status),
  );
  if (needsOutbox.length > 0) {
    showGlobalBanner(needsOutbox.length === 1 ? describeSending(needsOutbox[0]).text : `${needsOutbox.length} messages were not sent.`, {
      tone: 'warn',
      actionLabel: 'Open Outbox',
      onAction: () => composer.openOutbox(state.outboxPending),
    });
    return;
  }
  if (calendarDisconnectedNotice) {
    const { accountId, email, host } = calendarDisconnectedNotice;
    const acc = state.accounts.find((a) => a.id === accountId);
    if (!acc) {
      calendarDisconnectedNotice = null;
    } else {
      showGlobalBanner(
        `Mail account ${email} was saved. Calendar (${host}) was disconnected because the new Vault entry does not authorize it.`,
        {
          tone: 'warn',
          actionLabel: 'Set up again',
          onAction: () => {
            calendarDisconnectedNotice = null;
            updateHealthBanner();
            settings.open(state, 'setup', { account: acc });
          },
        },
      );
      return;
    }
  }
  showGlobalBanner('');
}

function mergeAccountAppearance(accounts) {
  return accounts.map((acc) => {
    const local = state.accountAppearance[acc.id];
    if (!local) return acc;
    return {
      ...acc,
      displayName: local.displayName || acc.displayName,
      color: local.color || acc.color,
      avatar: local.avatar || acc.avatar,
    };
  });
}

// ---- Questions about messages ----
function promptMoveMessages(rawIds) {
  const { messageIds } = partitionSelectionByDraft(state.messages, rawIds);
  if (messageIds.length === 0) return;
  const wrap = document.createElement('label');
  wrap.className = 'field';
  wrap.innerHTML = '<span>Destination folder</span>';
  const sel = document.createElement('select');
  const uniquePaths = [...new Set(['INBOX', 'Archive', 'Trash', 'Spam', ...state.folders.map((f) => f.path)])];
  for (const p of uniquePaths) {
    const opt = document.createElement('option');
    opt.value = p;
    opt.textContent = p;
    sel.append(opt);
  }
  wrap.append(sel);
  openActionModal({
    title: `Move ${formatCount(messageIds.length, 'message')}`,
    bodyEl: wrap,
    confirmLabel: 'Move',
    onConfirm: async () => {
      const res = await callBackend('mail_move', { messageIds, targetFolder: sel.value });
      state.selectedIds.clear();
      showToast(`Moved ${formatCount(res.moved ?? messageIds.length, 'message')} to ${sel.value}`, { undoToken: res.undoToken });
      await refreshAll();
    },
  });
}

function promptLabelMessages(rawIds) {
  const { messageIds } = partitionSelectionByDraft(state.messages, rawIds);
  if (messageIds.length === 0) return;
  const wrap = document.createElement('div');
  wrap.style.display = 'flex';
  wrap.style.flexDirection = 'column';
  wrap.style.gap = '8px';
  const addField = document.createElement('label');
  addField.className = 'field';
  addField.innerHTML = '<span>Add labels (comma-separated)</span>';
  const addInp = document.createElement('input');
  addInp.type = 'text';
  addInp.placeholder = 'Important, Receipts';
  addField.append(addInp);

  const rmField = document.createElement('label');
  rmField.className = 'field';
  rmField.innerHTML = '<span>Remove labels (comma-separated)</span>';
  const rmInp = document.createElement('input');
  rmInp.type = 'text';
  rmInp.placeholder = 'Optional';
  rmField.append(rmInp);
  wrap.append(addField, rmField);

  openActionModal({
    title: `Label ${formatCount(messageIds.length, 'message')}`,
    bodyEl: wrap,
    confirmLabel: 'Apply labels',
    onConfirm: async () => {
      const add = addInp.value.split(',').map((s) => s.trim()).filter(Boolean);
      const remove = rmInp.value.split(',').map((s) => s.trim()).filter(Boolean);
      if (add.length === 0 && remove.length === 0) return;
      const res = await callBackend('mail_label', { messageIds, add, remove });
      showToast(`Updated labels on ${formatCount(res.updated ?? messageIds.length, 'message')}`, { undoToken: res.undoToken });
      await refreshAll();
    },
  });
}

function promptPermanentDelete(rawIds) {
  const { messageIds } = partitionSelectionByDraft(state.messages, rawIds);
  if (messageIds.length === 0) return;
  const p = document.createElement('p');
  p.style.margin = '0';
  p.textContent = `Delete ${formatCount(messageIds.length, 'message')} for good? This cannot be undone.`;
  openActionModal({
    title: 'Delete for good',
    bodyEl: p,
    confirmLabel: 'Delete for good',
    danger: true,
    onConfirm: async () => {
      await callBackend('mail_delete_permanent', { messageIds });
      state.selectedIds.clear();
      if (state.selectedMessage && messageIds.includes(state.selectedMessage.id)) {
        clearReaderSelection();
      }
      showToast(`Deleted for good: ${formatCount(messageIds.length, 'message')}`);
      await refreshAll();
    },
  });
}

// ---- Component instances ----
const rail = createRailView({
  accountListEl: el('account-list'),
  favoritesListEl: el('favorites-list'),
  favoritesSectionEl: el('favorites-section'),
  folderListEl: el('folder-list'),
  folderFilterInputEl: el('folder-filter'),
  outboxBtnEl: el('btn-outbox'),
  outboxSummaryEl: el('outbox-summary-pill'),
  unifiedToggleBtnEl: el('btn-unified-inbox'),
  callbacks: {
    onSelectAccount(accountId) {
      void applyFolderSwitch({
        state,
        folderKey: 'inbox',
        accountId,
        unifiedInbox: false,
        setMobilePane,
        closeDrawer,
        rail,
        messageList,
        refreshMessages,
      });
    },
    onSelectFolder(folderKey, accountId) {
      void applyFolderSwitch({
        state,
        folderKey,
        ...(accountId ? { accountId } : {}),
        setMobilePane,
        closeDrawer,
        rail,
        messageList,
        refreshMessages,
      });
    },
    onFolderFilterChange() {
      rail.render(state);
    },
  },
});

const messageList = createMessageListView({
  searchInputEl: el('search-input'),
  searchAdvToggleEl: el('btn-search-adv'),
  searchAdvPanelEl: el('search-adv-panel'),
  filterFromEl: el('filter-from'),
  filterToEl: el('filter-to'),
  filterAfterEl: el('filter-after'),
  filterBeforeEl: el('filter-before'),
  quickFilterBarEl: el('quick-filter-bar'),
  folderMenuBtnEl: el('btn-folder-menu'),
  folderMenuEl: el('folder-menu'),
  bulkToolbarEl: el('bulk-toolbar'),
  bulkCountEl: el('bulk-count'),
  bulkSelectAllEl: el('bulk-select-all'),
  listEl: el('message-list'),
  statusEl: el('list-summary'),
  callbacks: {
    onRetrySync() {
      void triggerSync();
    },
    onSearchChange(filters) {
      state.searchFilters = filters;
      void refreshMessages();
    },
    onQuickFilter(filter) {
      state.quickFilter = filter;
      void refreshMessages();
    },
    onSortChange(sortBy, sortDir) {
      if (sortBy) state.sortBy = sortBy;
      if (sortDir) state.sortDir = sortDir;
      messageList.render(state);
    },
    onDensityChange(density) {
      void updatePreferences({ messageListDensity: density });
    },
    onToggleThreaded() {
      state.uiPrefs.threadedView = !state.uiPrefs.threadedView;
      persistLocalPrefs();
      messageList.render(state);
    },
    onToggleSelect(messageIdOrIds, checked) {
      const ids = Array.isArray(messageIdOrIds) ? messageIdOrIds : [messageIdOrIds];
      for (const id of ids) {
        if (checked) state.selectedIds.add(id);
        else state.selectedIds.delete(id);
      }
      messageList.render(state);
    },
    onSelectAllToggle(checked) {
      state.selectedIds.clear();
      if (checked) {
        for (const m of state.messages) state.selectedIds.add(m.id);
      }
      messageList.render(state);
    },
    onToggleStar(messageId, starred) {
      void runFlag([messageId], { starred });
    },
    onOpenMessage(msg) {
      void openConversation(msg);
    },
    onAddAccount() {
      settings.open(state, 'setup');
    },
    onBulkAction(action) {
      const ids = [...state.selectedIds];
      if (ids.length === 0) return;
      if (action === 'read') void runFlag(ids, { read: true });
      else if (action === 'unread') void runFlag(ids, { read: false });
      else if (action === 'star') void runFlag(ids, { starred: true });
      else if (action === 'archive') void runArchive(ids);
      else if (action === 'move') promptMoveMessages(ids);
      else if (action === 'label') promptLabelMessages(ids);
      else if (action === 'delete') void runDelete(ids);
      else if (action === 'delete_permanent') promptPermanentDelete(ids);
    },
    async onFolderMaintenance(action) {
      if (action === 'mark_all_read') {
        const unreadIds = state.messages.filter((m) => m.unread).map((m) => m.id);
        if (unreadIds.length > 0) await runFlag(unreadIds, { read: true });
      } else if (action === 'send_queued') {
        await callBackend('mail_outbox_reconcile', {});
        showToast(state.outboxPending.length ? 'Sending the waiting messages' : 'Nothing is waiting to be sent');
        await refreshAll();
      } else if (action === 'empty_trash' || action === 'empty_spam') {
        const folder = action === 'empty_trash' ? 'trash' : 'spam';
        const res = await callBackend('mail_search', { folder, limit: 200 });
        const ids = (res.messages ?? []).map((m) => m.id);
        if (ids.length === 0) {
          showToast(`${action === 'empty_trash' ? 'Trash' : 'Spam'} is already empty`);
          return;
        }
        promptPermanentDelete(ids);
      }
    },
  },
});

// Remote images of the opened conversation, through the kernel (row 961). Not callBackend: an
// image the kernel cannot fetch says nothing about mail being offline.
const imageLoader = createImageLoader({
  call: (method, input) => window.chariox.call(method, input),
  loaded: state.loadedImages,
  render: () => reader.render(state),
  notify: (text) => showToast(text),
});

async function openLink(link) {
  if (link.compose) {
    composer.open(state, { message: state.selectedMessage, restoreDraft: link.compose, title: 'New Message' });
    return;
  }
  const answer = await window.chariox.call('host.open_link', { url: link.href }).catch(() => null);
  if (answer?.state !== 'opened') {
    await tell({ title: 'The link was not opened', text: `Copy this address into a browser:\n${link.href}` });
  }
}

/** Reply, forward and edit as new: with everyone the email went to and all of its text that fits a message. */
async function answer(mode, message) {
  if (!message) return;
  if (hasRest(message, ['to', 'cc']) || hasRest(message, ['text'], MAX_QUOTED_BYTES)) {
    setStatus('Loading the whole email…');
    try {
      await fetchRest(callBackend, message, ['to', 'cc']);
      await fetchRest(callBackend, message, ['text'], MAX_QUOTED_BYTES);
    } catch (err) {
      showToast(`The whole email could not be loaded, so nothing was opened. ${err?.message || ''}`.trim(), { tone: 'danger' });
      return;
    } finally {
      setStatus('');
    }
  }
  composer.open(state, { mode, message });
}

const reader = createReaderView({
  emptyEl: el('reader-empty'),
  shellEl: el('reader-shell'),
  subjectEl: el('reader-subject'),
  bannersEl: el('reader-banners'),
  threadListEl: el('reader-thread-list'),
  toolbarEl: el('reader-toolbar'),
  rawModalEl: el('raw-headers-modal'),
  rawAuthBadgesEl: el('raw-auth-badges'),
  rawHeadersCodeEl: el('raw-headers-code'),
  callbacks: {
    onRerenderReader() {
      reader.render(state);
    },
    onToggleStar(messageId, starred) {
      void runFlag([messageId], { starred });
    },
    onLoadRemoteImages(urls) {
      void imageLoader.request(urls);
    },
    onLoadImagesOnce(messageId) {
      // The person asks again: what failed for a passing reason is tried once more.
      imageLoader.askAgain();
      state.remoteImagePolicy.loadOnce(messageId);
      reader.render(state);
    },
    async onAlwaysAllowSender(senderEmail, accountId) {
      const acct = accountId || state.selectedMessage?.accountId || state.accounts[0]?.id;
      if (!senderEmail || !acct) return;
      try {
        const res = await callBackend('mail_preferences', {
          update: { allowRemoteImageSender: { accountId: acct, senderAddress: senderEmail } },
        });
        if (Array.isArray(res?.remoteImageAllowlist)) {
          state.remoteImagePolicy.replaceAllowedEntries(res.remoteImageAllowlist);
        } else {
          state.remoteImagePolicy.allowSender(senderEmail, acct);
        }
        showToast(`Pictures from ${senderEmail} are always shown`);
        reader.render(state);
      } catch (err) {
        showToast(err?.message || 'This was not saved.', { tone: 'danger' });
      }
    },
    async onOpenExternalLink(link) {
      if (!link?.href) return;
      const why = {
        text: `The link says "${link.text}" but leads to ${link.host}:`,
        name: `The sender put a name in front of the site to hide it. The link leads to ${link.host}:`,
        address: `This is not a usual site name. The link leads to ${link.host}:`,
        letters: `This site's name has letters that look like other letters. The link leads to ${link.host}:`,
      }[link.ask];
      if (why && !(await ask({ title: 'Open this link?', text: `${why}\n${link.shown}`, confirmLabel: 'Open link' }))) return;
      await openLink(link);
    },
    // A long press: the person wants to see where a link leads. Mail shows it and opens it only on their word.
    async onShowLinkAddress(link) {
      if (await ask({ title: 'Link address', text: link.shown, confirmLabel: 'Open link' })) await openLink(link);
    },
    async onLoadRest(messageId) {
      const message = state.selectedThreadMessages.find((m) => m.id === messageId);
      if (!message) return;
      setStatus('Loading the whole email…');
      try {
        await fetchRest(callBackend, message, ['to', 'cc', 'files', 'text', 'html']);
        message.restNotLoaded = null;
      } catch (err) {
        message.restNotLoaded = err;
      } finally {
        setStatus('');
        reader.render(state);
      }
    },
    async onSaveFile(messageId, file) {
      setStatus(`Saving ${file.filename}…`);
      try {
        showToast(`Saved ${await saveReceivedFile(callBackend, messageId, file)}`);
      } catch (err) {
        showToast(`${file.filename} was not saved. ${err?.message || ''}`.trim(), { tone: 'danger' });
      } finally {
        setStatus('');
      }
    },
    async onUnsubscribe({ id: messageId, listUnsubscribe }) {
      let refused = false;
      if (listUnsubscribe.oneClick && listUnsubscribe.http) {
        setStatus('Unsubscribing…');
        const res = await callBackend('mail_unsubscribe', { messageId }).catch(() => null);
        setStatus('');
        if (res?.unsubscribed) {
          showToast('Unsubscribed. The list took your request.');
          return;
        }
        refused = true;
      }
      const link = readLink(listUnsubscribe.http) ?? readLink(listUnsubscribe.mailto);
      if (link?.compose) {
        composer.open(state, { message: state.selectedMessage, restoreDraft: link.compose, title: 'Send this to leave the list' });
        return;
      }
      if (!link) {
        showToast('This mailing list gives no address to unsubscribe.');
        return;
      }
      const text = `${refused ? 'The list did not take the request. You can still leave it on its website:' : 'You leave this list on its website:'}\n${link.shown}`;
      if (await ask({ title: 'Unsubscribe', text, confirmLabel: 'Open website' })) await openLink(link);
    },
    async onReaderAction(action) {
      const msg = state.selectedMessage;
      if (!msg) return;
      if (action === 'reply') await answer('reply', msg);
      else if (action === 'reply_all') await answer('reply_all', msg);
      else if (action === 'forward') await answer('forward', msg);
      else if (action === 'edit_as_new') await answer('edit_as_new', msg);
      else if (action === 'archive') await runArchive([msg.id]);
      else if (action === 'delete') await runDelete([msg.id]);
      else if (action === 'delete_permanent') promptPermanentDelete([msg.id]);
      else if (action === 'move') promptMoveMessages([msg.id]);
      else if (action === 'label') promptLabelMessages([msg.id]);
      else if (action === 'toggle-read') await runFlag([msg.id], { read: Boolean(msg.unread) });
      else if (action === 'star') await runFlag([msg.id], { starred: !msg.starred });
      else if (action === 'raw_headers') {
        const res = await callBackend('mail_read', { messageId: msg.id, includeRawHeaders: true });
        reader.showRawHeadersModal(res.messages?.[0] || msg);
      }
    },
  },
});

const composer = createComposerController({
  modalEl: el('compose-modal'),
  titleEl: el('compose-title'),
  identityBtnEl: el('cmp-identity'),
  identityMenuEl: el('cmp-identities'),
  toWrapEl: el('cmp-to-wrap'),
  toInputEl: el('cmp-to-input'),
  ccWrapEl: el('cmp-cc-wrap'),
  ccInputEl: el('cmp-cc-input'),
  bccWrapEl: el('cmp-bcc-wrap'),
  bccInputEl: el('cmp-bcc-input'),
  subjectInputEl: el('cmp-subject'),
  modeToggleBtnEl: el('btn-compose-mode'),
  formatBarEl: el('cmp-format-bar'),
  plainTextareaEl: el('cmp-plain-body'),
  htmlEditorEl: el('cmp-html-editor'),
  dropzoneEl: el('cmp-dropzone'),
  fileInputEl: el('cmp-file-input'),
  attachmentsEl: el('cmp-attachments'),
  readReceiptEl: el('cmp-read-receipt'),
  scheduleInputEl: el('cmp-schedule'),
  autosaveStatusEl: el('compose-autosave'),
  problemEl: el('compose-problem'),
  noticeEl: el('toast-bar'),
  correspondentDatalistEl: el('correspondent-list'),
  saveDraftBtnEl: el('btn-save-draft'),
  discardBtnEl: el('btn-discard-draft'),
  sendBtnEl: el('btn-send-mail'),
  closeBtnEl: el('btn-compose-close'),
  outboxModalEl: el('outbox-modal'),
  outboxListEl: el('outbox-list'),
  outboxFlushBtnEl: el('btn-outbox-flush'),
  outboxCloseBtnEl: el('btn-outbox-close'),
  micBtnEl: el('btn-compose-mic'),
  dictationBarEl: el('cmp-dictation-bar'),
  dictationLabelEl: el('cmp-dictation-label'),
  dictationStopBtnEl: el('btn-compose-dictation-stop'),
  dictationErrorEl: el('cmp-dictation-error'),
  dictationErrorTextEl: el('cmp-dictation-error-text'),
  dictationErrorDismissBtnEl: el('btn-compose-dictation-dismiss'),
  dictation: window.chariox?.ui?.dictation ? {
    toggle: () => window.chariox.ui.dictation('toggle'),
    stop: () => window.chariox.ui.dictation('stop'),
    cancel: () => window.chariox.ui.dictation('cancel'),
    onEvent: (fn) => window.chariox.ui.onDictation(fn),
  } : null,
  callBackend,
  callbacks: {
    getPreferences: () => state.preferences,
    onDraftSaved: () => {
      showToast('Draft saved');
      void refreshAll();
    },
    onDraftDiscarded: function offer(written) {
      showToast('Draft discarded', { undo: async () => { if (!(await composer.bringBack(state, written))) offer(written); } });
    },
    onUnsavedChanges: (unsaved) => window.chariox?.view?.setUnsavedChanges?.(unsaved),
    onSent: async (res) => {
      const { text } = describeSending(res);
      const refused = ['partial_failure', 'uncertain', 'failed'].includes(res.status);
      if (!refused) showToast(text);
      await refreshAll();
      // The bar above the list says it and stays; the same words again would only cover the buttons.
      if (refused && el('global-banner-text').textContent !== text) showToast(text, { tone: 'danger' });
    },
    onOutboxUpdated: async (done, { edit = false } = {}) => {
      if (edit && done?.draftId) {
        await refreshAll();
        await openDraftById(done.draftId);
        return;
      }
      if (done?.draftId) showToast('Moved to Drafts');
      else if (done?.status && done.status !== 'sent') showToast(describeSending(done).text);
      else if (done?.status) showToast(done.outboxId && done.sent ? 'Message sent' : 'Noted as sent');
      await refreshAll();
      composer.renderOutboxDrawer(state.outboxPending);
    },
  },
});

// Accounts whose mail server let them in, while their first mail is still coming.
const letIn = new Set();

const settings = createSettingsController({
  modalEl: el('settings-modal'),
  tabsEl: el('settings-tabs'),
  panelsByTab: {
    setup: el('settings-panel-setup'),
    accounts: el('settings-panel-accounts'),
    display: el('settings-panel-display'),
    privacy: el('settings-panel-privacy'),
  },
  closeBtnEl: el('btn-settings-close'),
  callBackend,
  callbacks: {
    onTabChange: () => settings.render(state),
    onAccountsChanged: (detail) => {
      if (detail?.disconnectedCalendarHost) {
        calendarDisconnectedNotice = {
          accountId: detail.accountId,
          email: detail.email || '',
          host: detail.disconnectedCalendarHost,
        };
      } else if (detail?.accountId && calendarDisconnectedNotice?.accountId === detail.accountId) {
        calendarDisconnectedNotice = null;
      }
      if (detail?.added) {
        // The form stays until the mail server has let the account in, or says why not.
        letIn.delete(detail.accountId);
        void refreshAll();
        return;
      }
      void refreshAll().then(() => {
        if (settings.isOpen()) settings.render(state);
      });
    },
    async onUpdateAccountAppearance(accountId, patch) {
      state.accountAppearance[accountId] = {
        displayName: patch.displayName,
        color: patch.color,
        avatar: patch.avatar,
      };
      if (patch.identity) {
        const nextIdentities = { [accountId]: [patch.identity] };
        try {
          const res = await callBackend('mail_preferences', {
            update: { identitiesByAccount: nextIdentities },
          });
          if (res?.identitiesByAccount) {
            state.identitiesByAccount = res.identitiesByAccount;
          } else {
            state.identitiesByAccount[accountId] = [patch.identity];
          }
        } catch (err) {
          showToast(err?.message || 'The account was not saved.', { tone: 'danger' });
          return;
        }
      }
      state.accounts = mergeAccountAppearance(state.accounts);
      persistLocalPrefs();
      renderAll();
      showToast('Account saved');
    },
    onUpdatePreferences: (patch) => void updatePreferences(patch),
    onUpdateUiPrefs(patch) {
      state.uiPrefs = { ...state.uiPrefs, ...patch };
      persistLocalPrefs();
      applyDocumentTokens();
      renderAll();
    },
    async onRevokeAllowedSender(senderEntry) {
      const idx = String(senderEntry || '').indexOf(':');
      const accountId = idx > 0 ? senderEntry.slice(0, idx) : (state.selectedAccountId || state.accounts[0]?.id || '');
      const senderAddress = idx > 0 ? senderEntry.slice(idx + 1) : String(senderEntry || '');
      if (accountId && senderAddress) {
        try {
          const res = await callBackend('mail_preferences', {
            update: { removeRemoteImageSender: { accountId, senderAddress } },
          });
          if (Array.isArray(res?.remoteImageAllowlist)) {
            state.remoteImagePolicy.replaceAllowedEntries(res.remoteImageAllowlist);
          } else {
            state.remoteImagePolicy.revokeSender(senderAddress, accountId);
          }
        } catch (err) {
          showToast(err?.message || 'This was not saved.', { tone: 'danger' });
          return;
        }
      } else {
        state.remoteImagePolicy.revokeSender(senderAddress);
      }
      reader.render(state);
    },
    async onImportSettings(parsed) {
      if (parsed.preferences) await updatePreferences(parsed.preferences);
      if (parsed.uiPrefs) state.uiPrefs = { ...state.uiPrefs, ...parsed.uiPrefs };
      if (parsed.accountAppearance) state.accountAppearance = { ...state.accountAppearance, ...parsed.accountAppearance };
      if (parsed.identitiesByAccount) state.identitiesByAccount = { ...state.identitiesByAccount, ...parsed.identitiesByAccount };
      if (Array.isArray(parsed.allowedImageSenders)) {
        for (const s of parsed.allowedImageSenders) state.remoteImagePolicy.allowSender(s);
      }
      persistLocalPrefs();
      applyDocumentTokens();
      renderAll();
      settings.render(state);
      showToast('Settings imported. Sign in to an account again if it asks for it.');
    },
  },
});

// ---- Core Actions & State Refresh ----
let phoneController = null;

function setMobilePane(pane) {
  if (phoneController) {
    phoneController.setPane(pane);
    return;
  }
  const shell = el('mail-shell');
  if (shell) {
    shell.dataset.mobilePane = pane;
    shell.dataset.paneFocus = pane;
  }
}

function closeDrawer() {
  const shell = el('mail-shell');
  if (shell) shell.dataset.drawerOpen = 'false';
}

function clearReaderSelection() {
  state.selectedMessage = null;
  state.selectedThreadId = null;
  state.selectedThreadMessages = [];
  reader.resetOverrides();
  reader.render(state);
  messageList.render(state);
  setMobilePane('list');
}

async function updatePreferences(patch) {
  const previous = { ...state.preferences };
  state.preferences = { ...state.preferences, ...patch };
  applyDocumentTokens();
  renderAll();
  if (settings.isOpen()) settings.render(state);
  try {
    const res = await callBackend('mail_preferences', { update: patch });
    if (res?.preferences) {
      state.preferences = { ...state.preferences, ...res.preferences };
      applyDocumentTokens();
      if (settings.isOpen()) settings.render(state);
    }
  } catch (err) {
    state.preferences = previous;
    applyDocumentTokens();
    renderAll();
    if (settings.isOpen()) settings.render(state);
    showToast(`The setting was not saved. ${err?.message || ''}`.trim(), { tone: 'danger' });
  }
}

function flagged({ read, starred }) {
  if (read !== undefined) return read ? 'Marked as read' : 'Marked as unread';
  return starred ? 'Star added' : 'Star removed';
}

async function runFlag(rawIds, flagPatch) {
  const { messageIds } = partitionSelectionByDraft(state.messages, rawIds);
  if (messageIds.length === 0) return;
  const res = await callBackend('mail_flag', { messageIds, ...flagPatch });
  applyFlagPatchToSelection(state, messageIds, flagPatch);
  reader.render(state);
  showToast(flagged(flagPatch), { undoToken: res?.undoToken });
  await refreshAll();
}

async function runArchive(rawIds) {
  const { messageIds } = partitionSelectionByDraft(state.messages, rawIds);
  if (messageIds.length === 0) return;
  const res = await callBackend('mail_archive', { messageIds });
  state.selectedIds.clear();
  if (state.selectedMessage && messageIds.includes(state.selectedMessage.id)) {
    advanceAfterRemoval(state.selectedMessage.id);
  }
  showToast(`Archived ${formatCount(res?.moved ?? messageIds.length, 'message')}`, { undoToken: res?.undoToken });
  await refreshAll();
}

async function runDelete(rawIds) {
  const { draftIds, messageIds } = partitionSelectionByDraft(state.messages, rawIds);
  if (draftIds.length === 0 && messageIds.length === 0) return;
  if (state.preferences.confirmDelete) {
    const promptText =
      draftIds.length > 0 && messageIds.length > 0
        ? `Discard ${formatCount(draftIds.length, 'draft')} and move ${formatCount(messageIds.length, 'message')} to Trash?`
        : draftIds.length > 0
          ? `Discard ${formatCount(draftIds.length, 'draft')}?`
          : `Move ${formatCount(messageIds.length, 'message')} to Trash?`;
    const confirmLabel = draftIds.length === 0 ? 'Move to Trash' : messageIds.length === 0 ? 'Discard' : 'Delete';
    if (!(await ask({ title: 'Delete', text: promptText, confirmLabel, danger: true }))) return;
  }
  const discardedDrafts = [];
  for (const draftId of draftIds) {
    const draft = await callBackend('mail_draft_get', { draftId }).catch(() => null);
    const res = await callBackend('mail_undo', { undoToken: `draft:${draftId}` });
    if (res?.undone) discardedDrafts.push(draft);
  }
  const discarded = discardedDrafts.length;
  let moveRes = null;
  if (messageIds.length > 0) {
    moveRes = await callBackend('mail_delete', { messageIds });
  }
  state.selectedIds.clear();
  if (state.selectedMessage && messageIds.includes(state.selectedMessage.id)) {
    advanceAfterRemoval(state.selectedMessage.id);
  }
  if (discarded > 0 && messageIds.length > 0) {
    showToast(`Discarded ${formatCount(discarded, 'draft')} and moved ${formatCount(moveRes?.moved ?? messageIds.length, 'message')} to Trash`, {
      undo: () => restoreDrafts(discardedDrafts, moveRes?.undoToken),
    });
  } else if (discarded > 0) {
    showToast(`Discarded ${formatCount(discarded, 'draft')}`, { undo: () => restoreDrafts(discardedDrafts) });
  } else if (messageIds.length > 0) {
    showToast(`Moved ${formatCount(moveRes?.moved ?? messageIds.length, 'message')} to Trash`, { undoToken: moveRes?.undoToken });
  }
  await refreshAll();
}

async function restoreDrafts(drafts, undoToken = null) {
  for (const draft of drafts) if (draft) await callBackend('mail_draft', draftInput(draft));
  if (undoToken) await callBackend('mail_undo', { undoToken });
  showToast('Undone');
  await refreshAll();
}

function getVisibleListItems() {
  const grouped = groupMessagesByThread(state.messages, state.uiPrefs.threadedView !== false);
  return sortMessageItems(grouped, state.sortBy, state.sortDir);
}

function advanceAfterRemoval(removedId) {
  const nav = state.uiPrefs.postRemoveNav || 'next';
  if (nav === 'list') {
    clearReaderSelection();
    return;
  }
  const items = getVisibleListItems();
  const idx = items.findIndex((m) => m.id === removedId);
  const nextItem = nav === 'prev' ? items[idx - 1] : items[idx + 1];
  if (nextItem) {
    void openConversation(nextItem);
  } else {
    clearReaderSelection();
  }
}

let lastAppliedAgentComposeKey = null;

async function openDraftById(draftId, { title = null, rowId = null } = {}) {
  if (!draftId) return false;
  let hydrated;
  try {
    hydrated = await callBackend('mail_draft_get', { draftId });
  } catch (err) {
    if (rowId && state.offline) answerOnRow(rowId, 'Not opened: no connection.');
    else showToast(err?.message || 'Draft is no longer available', { tone: 'danger' });
    return false;
  }
  if (composer.isOpen()) {
    const saveAsCopy = composer.getActiveDraftId() === draftId;
    const preserved = await composer.requestClose({ saveAsCopy });
    if (!preserved) return false;
  }
  composer.open(state, { restoreDraft: hydrated, title });
  return true;
}

async function applyAgentComposeDraft(draftId, draftVersion, { force = false } = {}) {
  if (!draftId) {
    if (composer.isOpen()) {
      const preserved = await composer.requestClose();
      if (!preserved) return;
    }
    composer.open(state, { mode: 'new' });
    return;
  }
  const key = `${draftId}:${draftVersion ?? ''}`;
  if (key === lastAppliedAgentComposeKey && (!force || (composer.isOpen() && composer.getActiveDraftId() === draftId))) {
    return;
  }
  const opened = await openDraftById(draftId, { title: 'Compose' });
  if (opened) lastAppliedAgentComposeKey = key;
}

let openingTurn = 0;

async function openConversation(msg) {
  imageLoader.reset();
  if (!msg) return;
  answerOnRow(msg.id, state.offline ? 'Opening…' : null);
  if (msg.isLocalDraft && msg.draftId) {
    if (await openDraftById(msg.draftId, { rowId: msg.id })) answerOnRow(msg.id);
    return;
  }
  const turn = ++openingTurn;
  setStatus('Opening…');
  try {
    const isThread = state.uiPrefs.threadedView !== false && Boolean(msg.threadId);
    const msgs = [];
    let threadId = msg.threadId || msg.id;
    if (isThread) {
      let cursor = 0;
      for (let page = 0; page < 25; page += 1) {
        const res = await callBackend('mail_read', {
          threadId: msg.threadId,
          messageCursor: cursor,
          messageLimit: 20,
        });
        if (res.threadId) threadId = res.threadId;
        const batch = res.messages ?? [];
        msgs.push(...batch);
        if (res.nextMessageCursor == null || batch.length === 0) break;
        cursor = res.nextMessageCursor;
      }
    } else {
      const res = await callBackend('mail_read', { messageId: msg.id });
      if (res.threadId) threadId = res.threadId;
      msgs.push(...(res.messages ?? []));
    }
    if (msgs.length === 0) {
      answerOnRow(null);
      return;
    }
    const openedIds = msgs.map((m) => m.id);
    for (const m of msgs) m.unread = false;

    // Sort oldest -> newest so conversation reads chronologically and newest is selected by default.
    msgs.sort((a, b) => (a.dateMs || 0) - (b.dateMs || 0));
    const newest = msgs[msgs.length - 1];
    const clicked = msgs.find((m) => m.id === msg.id);
    const selected = isThread ? newest : (clicked || newest);

    // Everyone it went to, all its files, and enough of the text that a newsletter is never cut off.
    // When a later piece does not come, the person still gets what is here, and the button for the rest.
    selected.restNotLoaded = await fetchRest(callBackend, selected, ['to', 'cc', 'files'])
      .then(() => fetchRest(callBackend, selected, [selected.sanitizedHtmlExcerpt ? 'html' : 'text'], 512 * 1024))
      .then(() => null, (err) => err);

    // The person has pressed another mail since.
    if (turn !== openingTurn) return;
    state.notOpened = null;
    state.selectedThreadId = threadId;
    state.selectedThreadMessages = msgs;
    state.selectedMessage = selected;
    reader.resetOverrides();
    setMobilePane('reader');
    renderAll();
    // Also the ones already read elsewhere: this is what clears their notifications.
    try {
      for (let i = 0; i < openedIds.length; i += 200) {
        await callBackend('mail_flag', { messageIds: openedIds.slice(i, i + 200), read: true });
      }
    } catch (err) {
      showToast(`This mail was not marked as read. ${err?.message || ''}`.trim(), { tone: 'danger' });
    }
    void refreshMessages();
    setStatus('');
  } catch (err) {
    if (turn !== openingTurn) return;
    setStatus('');
    if (state.offline) answerOnRow(msg.id, 'Not opened: no connection.');
    else showToast(`This mail was not opened. ${err?.message || ''}`.trim(), { tone: 'danger' });
  }
}

let refreshMessagesSeq = 0;

async function refreshMessages() {
  const seq = ++refreshMessagesSeq;
  const f = state.searchFilters;
  const input = { limit: 150 };
  const effectiveAccount = f.accountId || (!state.unifiedInbox ? state.selectedAccountId : null);
  const effectiveFolder = f.folder || state.selectedFolder;
  if (effectiveAccount) input.accountId = effectiveAccount;
  if (searchesEverywhere(state)) input.everywhere = true;
  else if (effectiveFolder) input.folder = effectiveFolder;
  if (f.query) input.query = f.query;
  if (f.from) input.from = f.from;
  if (f.to) input.to = f.to;
  if (f.sinceMs) input.sinceMs = f.sinceMs;
  if (f.beforeMs) input.beforeMs = f.beforeMs;
  if (f.unreadOnly || state.quickFilter === 'unread') input.unreadOnly = true;
  if (f.starredOnly || state.quickFilter === 'starred') input.starredOnly = true;
  if (f.hasAttachment || state.quickFilter === 'attachments') input.hasAttachment = true;

  const res = await callBackend('mail_search', input);
  if (seq !== refreshMessagesSeq) return;
  state.messages = res.messages ?? [];
  if (state.selectedMessage) {
    const fresh = state.messages.find((m) => m.id === state.selectedMessage.id);
    if (fresh) {
      state.selectedMessage.unread = fresh.unread;
      state.selectedMessage.starred = fresh.starred;
      state.selectedMessage.labels = fresh.labels;
      reader.render(state);
    }
  }
  messageList.render(state);
}

async function refreshAll({ skipAgentCompose = false } = {}) {
  setStatus('Loading…');
  try {
    const [view, prefRes] = await Promise.all([
      callBackend('view_state', {}),
      callBackend('mail_preferences', {}).catch(() => null),
    ]);
    state.revision = view.revision ?? state.revision;
    state.accounts = mergeAccountAppearance(view.accounts ?? []);
    state.folders = view.folders ?? [];
    state.outboxPending = view.outboxPending ?? [];
    if (view.identitiesByAccount && typeof view.identitiesByAccount === 'object') {
      state.identitiesByAccount = view.identitiesByAccount;
    }
    if (Array.isArray(view.remoteImageAllowlist)) {
      state.remoteImagePolicy.replaceAllowedEntries(view.remoteImageAllowlist);
    }
    if (prefRes?.preferences) {
      state.preferences = { ...state.preferences, ...prefRes.preferences };
      applyDocumentTokens();
    }
    if (prefRes?.identitiesByAccount) {
      state.identitiesByAccount = prefRes.identitiesByAccount;
    }
    if (Array.isArray(prefRes?.remoteImageAllowlist)) {
      state.remoteImagePolicy.replaceAllowedEntries(prefRes.remoteImageAllowlist);
    }
    composer.accountsLoaded(state);
    const connected = settings.followNewAccount(state.accounts, letIn);
    if (connected) pendingConnectedEmail = connected;
    if (pendingConnectedEmail) {
      const pendingAcc = state.accounts.find((a) => a.email === pendingConnectedEmail);
      if (pendingAcc?.status === 'error') {
        pendingConnectedEmail = null;
      } else if (pendingAcc?.status === 'connected' && pendingAcc.hasSynced) {
        showToast(`Connected ${pendingConnectedEmail}`);
        pendingConnectedEmail = null;
      }
    }
    updateHealthBanner();
    state.syncing = manualSyncInFlight;
    state.syncingAccountId = manualSyncInFlight ? manualSyncAccountId : null;
    renderAll();
    await refreshMessages();
    if (!skipAgentCompose && view.activeComposeDraft?.draftId) {
      await applyAgentComposeDraft(
        view.activeComposeDraft.draftId,
        view.activeComposeDraft.draftVersion,
      );
    }
    setStatus(state.messages.length > 0 && (manualSyncInFlight || hasSyncingAccount()) ? 'Syncing…' : '');
  } catch (err) {
    setStatus(err?.message || 'Error');
  }
}

async function triggerSync() {
  const targetAccountId = !state.unifiedInbox && state.selectedAccountId ? state.selectedAccountId : null;
  manualSyncInFlight = true;
  manualSyncAccountId = targetAccountId;
  state.syncing = true;
  state.syncingAccountId = targetAccountId;
  setStatus(state.messages.length > 0 ? 'Syncing…' : '');
  messageList.render(state);
  try {
    const input = targetAccountId ? { accountId: targetAccountId } : {};
    await callBackend('mail_sync', input);
    manualSyncInFlight = false;
    manualSyncAccountId = null;
    await refreshAll();
  } catch (err) {
    manualSyncInFlight = false;
    manualSyncAccountId = null;
    state.syncing = false;
    state.syncingAccountId = null;
    messageList.render(state);
    setStatus(err?.message || 'The mail could not be fetched.');
  }
}

function renderAll() {
  rail.render(state);
  messageList.render(state);
  reader.render(state);
}

// ---- Global Buttons & Modals Wiring ----
el('btn-unified-inbox')?.addEventListener('click', () => {
  void applyFolderSwitch({
    state,
    folderKey: 'inbox',
    accountId: null,
    unifiedInbox: true,
    setMobilePane,
    closeDrawer,
    rail,
    messageList,
    refreshMessages,
  });
});

el('btn-sync')?.addEventListener('click', () => void triggerSync());
el('btn-compose')?.addEventListener('click', () => composer.open(state, { mode: 'new' }));
el('btn-mobile-fab')?.addEventListener('click', () => composer.open(state, { mode: 'new' }));
el('btn-outbox')?.addEventListener('click', () => composer.openOutbox(state.outboxPending));
el('btn-add-account')?.addEventListener('click', () => settings.open(state, 'setup'));
el('btn-settings')?.addEventListener('click', () => settings.open(state, 'display'));
el('btn-raw-close')?.addEventListener('click', () => el('raw-headers-modal')?.classList.add('hidden'));
el('btn-action-close')?.addEventListener('click', closeActionModal);
el('btn-action-cancel')?.addEventListener('click', closeActionModal);
el('btn-banner-dismiss')?.addEventListener('click', () => {
  calendarDisconnectedNotice = null;
  showGlobalBanner('');
});
el('btn-toast-close')?.addEventListener('click', () => el('toast-bar')?.classList.add('hidden'));
el('btn-toast-undo')?.addEventListener('click', async () => {
  const undo = state.lastUndo;
  if (!undo) return;
  state.lastUndo = null;
  el('toast-bar')?.classList.add('hidden');
  await undo();
});

async function undoOnMachine(undoToken) {
  await callBackend('mail_undo', { undoToken });
  showToast('Undone');
  await refreshAll();
}

el('btn-clear-search')?.addEventListener('click', () => {
  el('search-input').value = '';
  el('filter-from').value = '';
  el('filter-to').value = '';
  el('filter-after').value = '';
  el('filter-before').value = '';
  state.searchFilters = {
    rawQuery: '', query: '', from: '', to: '', folder: '', accountId: '',
    unreadOnly: false, starredOnly: false, hasAttachment: false,
    sinceMs: null, beforeMs: null,
  };
  void refreshMessages();
});

el('btn-open-drawer')?.addEventListener('click', () => {
  const shell = el('mail-shell');
  if (!shell) return;
  if (window.innerWidth < 768) setMobilePane('rail');
  else shell.dataset.drawerOpen = 'true';
});
el('btn-close-drawer')?.addEventListener('click', () => {
  closeDrawer();
  if (window.innerWidth < 768) setMobilePane('list');
});
el('btn-mobile-back')?.addEventListener('click', () => {
  if (window.innerWidth < 768) {
    clearReaderSelection();
    return;
  }
  setMobilePane('list');
});

// ---- Global Keyboard Shortcuts ----
document.addEventListener('keydown', (event) => {
  const modalOpen =
    composer.isOpen() ||
    settings.isOpen() ||
    !el('outbox-modal')?.classList.contains('hidden') ||
    !el('raw-headers-modal')?.classList.contains('hidden') ||
    isActionModalOpen();

  const action = resolveKeyboardShortcut(event, { modalOpen });
  if (!action) return;

  if (action === 'escape') {
    if (isActionModalOpen()) closeActionModal();
    else if (composer.isOpen()) void composer.requestClose();
    else if (settings.isOpen()) settings.close();
    else if (!el('outbox-modal')?.classList.contains('hidden')) el('outbox-modal')?.classList.add('hidden');
    else if (!el('raw-headers-modal')?.classList.contains('hidden')) el('raw-headers-modal')?.classList.add('hidden');
    else if (state.selectedIds.size > 0) {
      state.selectedIds.clear();
      messageList.render(state);
    }
    return;
  }

  event.preventDefault();
  const items = getVisibleListItems();
  const curIdx = state.selectedMessage
    ? items.findIndex((m) => m.id === state.selectedMessage.id || (m.threadMessageIds || []).includes(state.selectedMessage.id))
    : -1;
  const activeActionIds = () => {
    if (state.uiPrefs.threadedView !== false && state.selectedThreadMessages.length > 0) {
      return state.selectedThreadMessages.map((m) => m.id);
    }
    if (curIdx >= 0 && items[curIdx]?.threadMessageIds?.length) {
      return items[curIdx].threadMessageIds;
    }
    return state.selectedMessage ? [state.selectedMessage.id] : [];
  };

  switch (action) {
    case 'next_message': {
      const next = items[Math.min(items.length - 1, curIdx + 1)];
      if (next) void openConversation(next);
      break;
    }
    case 'prev_message': {
      const prev = items[Math.max(0, curIdx <= 0 ? 0 : curIdx - 1)];
      if (prev) void openConversation(prev);
      break;
    }
    case 'archive': {
      const ids = activeActionIds();
      if (ids.length) void runArchive(ids);
      break;
    }
    case 'delete': {
      const ids = activeActionIds();
      if (ids.length) void runDelete(ids);
      break;
    }
    case 'reply':
      void answer('reply', state.selectedMessage);
      break;
    case 'reply_all':
      void answer('reply_all', state.selectedMessage);
      break;
    case 'forward':
      void answer('forward', state.selectedMessage);
      break;
    case 'compose':
      composer.open(state, { mode: 'new' });
      break;
    case 'star': {
      const ids = activeActionIds();
      if (ids.length && state.selectedMessage) void runFlag(ids, { starred: !state.selectedMessage.starred });
      break;
    }
    case 'focus_search':
      if (!navigator.userActivation?.isActive) break;
      el('search-input')?.focus();
      el('search-input')?.select();
      break;
    case 'undo':
      if (state.lastUndo) el('btn-toast-undo')?.click();
      break;
    case 'help':
      showToast('Shortcuts: j/k next/prev · c compose · r reply · a reply all · f forward · e archive · # delete · s star · / search · u undo');
      break;
  }
});

// ---- Chariox View Host Bridge Integration (beforeUpdate, onHandoff, onNavigate, view_changes) ----
if (window.chariox?.view?.beforeUpdate) {
  window.chariox.view.beforeUpdate(async () => {
    const flushed = await composer.flushBeforeUpdate();
    return flushed || undefined;
  });
}

// What is typed is saved before the window closes, and as soon as the person looks at something else.
window.chariox?.view?.beforeClose?.(() => composer.saveUnsaved());
document.addEventListener('visibilitychange', () => {
  if (document.hidden) void composer.saveUnsaved();
});

function handleHandoffRestore(restore) {
  if (!restore?.draft) return;
  try {
    const parsed = typeof restore.draft === 'string' ? JSON.parse(restore.draft) : restore.draft;
    composer.open(state, { restoreDraft: parsed });
    window.chariox?.view?.handoffApplied?.({
      handoffId: restore.handoffId,
      draftRestored: true,
      appliedThroughSeq: -1,
    });
  } catch {
    // Ignore malformed handoff draft
  }
}

if (window.chariox?.view?.onHandoff) {
  window.chariox.view.onHandoff(handleHandoffRestore);
}
if (window.chariox?.view?.initialDraft) {
  handleHandoffRestore(window.chariox.view.initialDraft);
}

let resolveInitialLoad;
const initialLoad = new Promise((resolve) => {
  resolveInitialLoad = resolve;
});

async function openSignInForAccount({ accountId = null, email = null } = {}) {
  await initialLoad;
  const account =
    (accountId && state.accounts.find((a) => a.id === accountId)) ||
    (email && state.accounts.find((a) => String(a.email).toLowerCase() === String(email).toLowerCase())) ||
    null;
  if (account) settings.open(state, 'setup', { account });
  else if (email) settings.open(state, 'setup', { email });
  else settings.open(state, 'setup');
}

if (window.chariox?.onNavigate) {
  window.chariox.onNavigate((nav) => {
    if (nav.route === 'compose') {
      composer.open(state, { mode: 'new' });
    } else if ((nav.route === '/item' && nav.params?.action === 'sign_in') || nav.route === 'sign_in') {
      void openSignInForAccount({ accountId: nav.params?.accountId ?? null, email: nav.params?.email ?? null });
    } else if ((nav.route === '/item' || nav.route === 'message') && nav.params?.messageId) {
      void initialLoad.then(() => openConversation({ id: nav.params.messageId }));
    } else if (nav.route === 'outbox') {
      composer.openOutbox(state.outboxPending);
    } else if (nav.route === 'settings') {
      settings.open(state, nav.params?.tab || 'setup');
    } else if (nav.route === 'notification_action' && nav.params && phoneController) {
      void phoneController.handleNotificationAction(nav.params).then(() => refreshAll()).catch((err) => {
        showToast(err?.message || 'That did not work.', { tone: 'danger' });
      });
    }
  });
}

const CHANGE_FEED_ERROR_MIN_MS = 3000;
const CHANGE_FEED_ERROR_MAX_MS = 30000;

function waitForDocumentVisible() {
  if (typeof document === 'undefined' || document.hidden !== true) {
    return Promise.resolve();
  }
  return new Promise((resolve) => {
    const onVisibility = () => {
      if (document.hidden !== true) {
        document.removeEventListener('visibilitychange', onVisibility);
        resolve();
      }
    };
    document.addEventListener('visibilitychange', onVisibility);
  });
}

async function startChangeFeedLoop() {
  if (!window.chariox?.changes) return;
  let errorDelayMs = CHANGE_FEED_ERROR_MIN_MS;
  for (;;) {
    await waitForDocumentVisible();
    try {
      const feed = await window.chariox.changes(state.revision, 25000);
      errorDelayMs = CHANGE_FEED_ERROR_MIN_MS;
      if (feed?.dropped || (Array.isArray(feed?.changes) && feed.changes.length > 0)) {
        state.revision = feed.latest ?? state.revision;
        for (const change of feed.changes ?? []) if (change?.delta?.kind === 'account_connected') letIn.add(change.delta.detail?.accountId);
        const composeDelta = Array.isArray(feed.changes)
          ? feed.changes.findLast((c) => c?.delta?.kind === 'open_compose' || c?.delta?.kind === 'close_compose')
          : null;
        await refreshAll({ skipAgentCompose: Boolean(composeDelta) });
        // An agent's mail_open_add_account: show Add Account with the address filled in; the person signs in.
        const addAccount = Array.isArray(feed.changes) ? feed.changes.findLast((c) => c?.delta?.kind === 'open_add_account') : null;
        if (addAccount) settings.open(state, 'setup', { email: addAccount.delta.detail?.email ?? null });
        // An agent's mail_draft / mail_open_compose / mail_send: visibly show or close Compose.
        if (composeDelta?.delta?.kind === 'open_compose') {
          await applyAgentComposeDraft(
            composeDelta.delta.detail?.draftId ?? null,
            composeDelta.delta.detail?.draftVersion ?? null,
            { force: true },
          );
        } else if (composeDelta?.delta?.kind === 'close_compose') {
          const closedId = composeDelta.delta.detail?.draftId ?? null;
          if (!closedId || lastAppliedAgentComposeKey?.startsWith(`${closedId}:`)) {
            lastAppliedAgentComposeKey = null;
          }
          composer.closeIfDraft(closedId);
        }
      }
    } catch {
      await new Promise((r) => setTimeout(r, errorDelayMs));
      errorDelayMs = Math.min(errorDelayMs * 2, CHANGE_FEED_ERROR_MAX_MS);
    }
  }
}

const triageDrawer = createTriageDrawerView({
  containerEl: el('triage-drawer-host'),
  callBackend,
  onToast: (msg, opts) => showToast(msg, opts),
  onOpenDraft: async (draftId) => {
    await openDraftById(draftId);
  },
});
el('btn-triage-drawer')?.addEventListener('click', () => {
  triageDrawer.toggleOpen();
  if (triageDrawer.isOpen()) void triageDrawer.refresh();
});

phoneController = createPhoneController({
  viewportWidth: typeof window !== 'undefined' ? window.innerWidth : 390,
  getPreferences: () => state.preferences,
  getMessageById: (id) => {
    const items = getVisibleListItems();
    return items.find((m) => m.id === id) || state.messages.find((m) => m.id === id) || null;
  },
  callBackend,
  onArchive: (ids) => runArchive(ids),
  onDelete: (ids) => runDelete(ids),
  onFlag: (ids, patch) => runFlag(ids, patch),
  onOpenComposer: (opts) => composer.open(state, opts || { mode: 'new' }),
  onRefresh: () => triggerSync(),
  onSwipeExecuted: () => void refreshAll(),
  onToast: (msg, opts) => showToast(msg, opts),
});
phoneController.bindDom({
  shellEl: el('mail-shell'),
  fabEl: el('btn-mobile-fab'),
  listScrollEl: el('message-list'),
  pullIndicatorEl: el('ptr-indicator'),
});
if (typeof window !== 'undefined') {
  window.addEventListener('online', () => {
    state.offline = false;
    updateHealthBanner();
  });
  window.addEventListener('offline', () => {
    state.offline = true;
    updateHealthBanner();
  });
  document.documentElement.addEventListener('chariox:themechange', (ev) => {
    state.hostThemeTokens = ev?.detail?.tokens ?? null;
    applyDocumentTokens();
    if (state.selectedMessage || state.selectedThreadMessages?.length) reader.render(state);
  });
  window.__charioxMailPhone = phoneController;
}

applyDocumentTokens();
void refreshAll()
  .finally(() => resolveInitialLoad())
  .then(() => {
    void startChangeFeedLoop();
  });
