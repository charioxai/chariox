const state = {
  accounts: [],
  folders: [],
  messages: [],
  outboxPending: [],
  selectedAccountId: null,
  selectedFolder: null,
  selectedMessage: null,
  searchQuery: '',
};

const el = (id) => document.getElementById(id);

function setStatus(text) {
  el('status-pill').textContent = text;
}

async function callBackend(method, input = {}) {
  if (!window.chariox?.call) {
    throw new Error('Chariox host bridge unavailable');
  }
  return await window.chariox.call(method, input);
}

async function refreshAll() {
  setStatus('Loading…');
  try {
    const view = await callBackend('view_state', {});
    state.accounts = view.accounts ?? [];
    state.folders = view.folders ?? [];
    state.outboxPending = view.outboxPending ?? [];
    renderAccounts();
    renderFolders();
    renderOutboxBanner();
    await refreshMessages();
    setStatus('Ready');
  } catch (err) {
    setStatus(err?.message || 'Error');
  }
}

async function refreshMessages() {
  const filters = { limit: 100 };
  if (state.selectedAccountId) filters.accountId = state.selectedAccountId;
  if (state.selectedFolder) filters.folder = state.selectedFolder;
  if (state.searchQuery.trim()) filters.query = state.searchQuery.trim();
  const res = await callBackend('mail_search', filters);
  state.messages = res.messages ?? [];
  renderMessageList();
}

function renderAccounts() {
  const ul = el('account-list');
  const items = [];
  const allLi = document.createElement('li');
  allLi.className = `nav-item${state.selectedAccountId === null ? ' active' : ''}`;
  allLi.textContent = 'All Inboxes';
  allLi.onclick = () => {
    state.selectedAccountId = null;
    state.selectedFolder = 'inbox';
    renderAccounts();
    renderFolders();
    refreshMessages();
  };
  items.push(allLi);

  for (const acc of state.accounts) {
    const li = document.createElement('li');
    li.className = `nav-item${state.selectedAccountId === acc.id ? ' active' : ''}`;
    const name = document.createElement('span');
    name.textContent = acc.displayName || acc.email;
    li.append(name);
    if (acc.unreadCount > 0) {
      const badge = document.createElement('span');
      badge.className = 'badge';
      badge.textContent = String(acc.unreadCount);
      li.append(badge);
    }
    li.onclick = () => {
      state.selectedAccountId = acc.id;
      state.selectedFolder = null;
      renderAccounts();
      renderFolders();
      refreshMessages();
    };
    items.push(li);
  }
  ul.replaceChildren(...items);

  const select = el('cmp-account');
  select.replaceChildren(
    ...state.accounts.map((acc) => {
      const opt = document.createElement('option');
      opt.value = acc.id;
      opt.textContent = `${acc.displayName || acc.id} <${acc.email}>`;
      return opt;
    }),
  );
}

function renderFolders() {
  const ul = el('folder-list');
  const visible = state.selectedAccountId
    ? state.folders.filter((f) => f.accountId === state.selectedAccountId)
    : [
        { path: 'inbox', label: 'Inbox' },
        { path: 'sent', label: 'Sent' },
        { path: 'drafts', label: 'Drafts' },
        { path: 'archive', label: 'Archive' },
        { path: 'trash', label: 'Trash' },
      ];
  ul.replaceChildren(
    ...visible.map((f) => {
      const li = document.createElement('li');
      const key = f.specialUse || f.path;
      li.className = `nav-item${state.selectedFolder === key ? ' active' : ''}`;
      const label = document.createElement('span');
      label.textContent = f.label || f.path;
      li.append(label);
      if (f.unreadCount > 0) {
        const b = document.createElement('span');
        b.className = 'badge';
        b.textContent = String(f.unreadCount);
        li.append(b);
      }
      li.onclick = () => {
        state.selectedFolder = key;
        renderFolders();
        refreshMessages();
      };
      return li;
    }),
  );
}

function renderOutboxBanner() {
  const banner = el('outbox-banner');
  const uncertain = state.outboxPending.filter((o) => o.status === 'uncertain');
  if (uncertain.length === 0) {
    banner.classList.add('hidden');
    return;
  }
  banner.classList.remove('hidden');
  banner.textContent = `${uncertain.length} message(s) have uncertain delivery status.`;
  const btn = document.createElement('button');
  btn.type = 'button';
  btn.className = 'btn-ghost';
  btn.textContent = 'Mark as sent';
  btn.onclick = async () => {
    await callBackend('mail_outbox_reconcile', {
      resolveOutboxId: uncertain[0].id,
      resolution: 'mark_sent',
    });
    await refreshAll();
  };
  banner.append(btn);
}

function renderMessageList() {
  const ul = el('message-list');
  if (state.messages.length === 0) {
    const empty = document.createElement('li');
    empty.className = 'msg-row';
    empty.textContent = 'No messages';
    ul.replaceChildren(empty);
    return;
  }
  ul.replaceChildren(
    ...state.messages.map((m) => {
      const li = document.createElement('li');
      li.className = `msg-row${m.unread ? ' unread' : ''}${state.selectedMessage?.id === m.id ? ' selected' : ''}`;
      const top = document.createElement('div');
      top.className = 'msg-top';
      const from = document.createElement('span');
      from.className = 'msg-from';
      from.textContent = m.from?.name || m.from?.address || '(unknown)';
      const date = document.createElement('span');
      date.className = 'msg-date';
      date.textContent = new Date(m.dateMs).toLocaleDateString();
      top.append(from, date);

      const subj = document.createElement('div');
      subj.className = 'msg-subject';
      subj.textContent = m.subject || '(no subject)';
      const snip = document.createElement('div');
      snip.className = 'msg-snippet';
      snip.textContent = m.snippet || '';
      li.append(top, subj, snip);
      li.onclick = () => openMessage(m.id);
      return li;
    }),
  );
}

async function openMessage(messageId) {
  setStatus('Opening…');
  try {
    const res = await callBackend('mail_read', { messageId, markRead: true });
    const msg = res.messages?.[0];
    if (!msg) return;
    state.selectedMessage = msg;
    el('reader-empty').classList.add('hidden');
    el('reader-view').classList.remove('hidden');
    el('reader-subject').textContent = msg.subject || '(no subject)';
    el('reader-meta').textContent = `From: ${msg.from?.name ? `${msg.from.name} <${msg.from.address}>` : msg.from?.address || ''} • Date: ${new Date(msg.dateMs).toLocaleString()}`;
    el('reader-body').textContent = msg.textBody || '(no plain text body)';
    const imgBanner = el('remote-image-banner');
    if (msg.blockedRemoteImages > 0) {
      imgBanner.classList.remove('hidden');
      imgBanner.textContent = `${msg.blockedRemoteImages} remote image(s) blocked for privacy.`;
    } else {
      imgBanner.classList.add('hidden');
    }
    el('reader-attachments').replaceChildren(
      ...(msg.attachments ?? []).map((att) => {
        const chip = document.createElement('span');
        chip.className = 'att-chip';
        chip.textContent = `${att.filename} (${att.sizeBytes} B)`;
        return chip;
      }),
    );
    await refreshMessages();
    setStatus('Ready');
  } catch (err) {
    setStatus(err?.message || 'Failed to read');
  }
}

el('btn-sync').onclick = async () => {
  setStatus('Syncing…');
  try {
    await callBackend('mail_sync', state.selectedAccountId ? { accountId: state.selectedAccountId } : {});
    await refreshAll();
  } catch (err) {
    setStatus(err?.message || 'Sync error');
  }
};

el('search-input').addEventListener('input', (e) => {
  state.searchQuery = e.target.value;
  refreshMessages();
});

el('btn-archive').onclick = async () => {
  if (!state.selectedMessage) return;
  await callBackend('mail_archive', { messageIds: [state.selectedMessage.id] });
  state.selectedMessage = null;
  el('reader-view').classList.add('hidden');
  el('reader-empty').classList.remove('hidden');
  await refreshAll();
};

el('btn-delete').onclick = async () => {
  if (!state.selectedMessage) return;
  await callBackend('mail_delete', { messageIds: [state.selectedMessage.id] });
  state.selectedMessage = null;
  el('reader-view').classList.add('hidden');
  el('reader-empty').classList.remove('hidden');
  await refreshAll();
};

el('btn-toggle-read').onclick = async () => {
  if (!state.selectedMessage) return;
  const markRead = Boolean(state.selectedMessage.unread);
  await callBackend('mail_flag', {
    messageIds: [state.selectedMessage.id],
    read: markRead,
  });
  state.selectedMessage = { ...state.selectedMessage, unread: !markRead };
  await refreshAll();
};

el('btn-star').onclick = async () => {
  if (!state.selectedMessage) return;
  const nextStarred = !state.selectedMessage.starred;
  await callBackend('mail_flag', {
    messageIds: [state.selectedMessage.id],
    starred: nextStarred,
  });
  state.selectedMessage = { ...state.selectedMessage, starred: nextStarred };
  await refreshAll();
};

el('btn-compose').onclick = () => el('compose-modal').classList.remove('hidden');
el('btn-compose-close').onclick = () => el('compose-modal').classList.add('hidden');

el('btn-reply').onclick = () => {
  if (!state.selectedMessage) return;
  el('cmp-to').value = state.selectedMessage.from?.address || '';
  el('cmp-subject').value = state.selectedMessage.subject?.startsWith('Re:')
    ? state.selectedMessage.subject
    : `Re: ${state.selectedMessage.subject || ''}`;
  el('compose-modal').classList.remove('hidden');
};

function splitEmails(val) {
  return String(val || '').split(',').map((s) => s.trim()).filter(Boolean);
}

async function createCurrentDraft() {
  const accountId = el('cmp-account').value || state.accounts[0]?.id;
  if (!accountId) throw new Error('No account configured');
  return await callBackend('mail_draft', {
    accountId,
    to: splitEmails(el('cmp-to').value),
    cc: splitEmails(el('cmp-cc').value),
    bcc: splitEmails(el('cmp-bcc').value),
    subject: el('cmp-subject').value,
    textBody: el('cmp-body').value,
  });
}

el('btn-save-draft').onclick = async () => {
  setStatus('Saving draft…');
  try {
    await createCurrentDraft();
    el('compose-modal').classList.add('hidden');
    setStatus('Draft saved');
  } catch (err) {
    setStatus(err?.message || 'Draft error');
  }
};

el('btn-send-mail').onclick = async () => {
  setStatus('Sending…');
  try {
    const draft = await createCurrentDraft();
    const res = await callBackend('mail_send', draft.sendSnapshot);
    el('compose-modal').classList.add('hidden');
    el('cmp-to').value = '';
    el('cmp-cc').value = '';
    el('cmp-bcc').value = '';
    el('cmp-subject').value = '';
    el('cmp-body').value = '';
    setStatus(res.sent ? 'Sent' : `Outbox: ${res.status}`);
    await refreshAll();
  } catch (err) {
    setStatus(err?.message || 'Send failed');
  }
};

el('btn-add-account').onclick = () => el('setup-modal').classList.remove('hidden');
el('btn-setup-close').onclick = () => el('setup-modal').classList.add('hidden');
el('btn-setup-discover').onclick = async () => {
  const email = el('setup-email').value.trim();
  if (!email) return;
  el('setup-result').textContent = 'Discovering…';
  try {
    const res = await callBackend('mail_setup_discover', { email });
    const lines = [];
    if (res?.imap?.host && res?.smtp?.host) {
      const acctSlug = email.replace(/[^a-zA-Z0-9._-]+/g, '-').toLowerCase();
      lines.push(`Discovered IMAP ${res.imap.host}:${res.imap.port} & SMTP ${res.smtp.host}:${res.smtp.port}.`);
      lines.push('Bind your Vault app-password entry with:');
      lines.push(
        `/app account grant <mail-installation-id> ${acctSlug} mail-secret <vault-entry-id> --allow write --auth-kind secret --tcp-endpoint ${res.imap.host}:${res.imap.port} --tcp-endpoint ${res.smtp.host}:${res.smtp.port}`,
      );
      lines.push('');
    }
    lines.push(JSON.stringify(res, null, 2));
    el('setup-result').textContent = lines.join('\n');
  } catch (err) {
    el('setup-result').textContent = err?.message || 'Discovery failed';
  }
};

async function registerAgentViewBridge() {
  if (!window.chariox?.call) return;
  if (typeof window.chariox.view?.state === 'function') {
    window.chariox.view.state(() => ({
      selectedAccountId: state.selectedAccountId,
      selectedFolder: state.selectedFolder,
      selectedMessageId: state.selectedMessage?.id ?? null,
      accountCount: state.accounts.length,
      unreadTotal: state.accounts.reduce((acc, a) => acc + (a.unreadCount || 0), 0),
      outboxPendingCount: state.outboxPending.length,
    }));
  }
  if (typeof window.chariox.action !== 'function') return;
  try {
    const declarations = await callBackend('view_actions', {});
    if (!Array.isArray(declarations)) return;
    for (const decl of declarations) {
      window.chariox.action(decl, async (input, caller) => {
        const invoker = caller?.call ? caller : window.chariox;
        const result = await invoker.call(decl.name, input ?? {});
        if (decl.effect !== 'read') {
          void refreshAll();
        }
        return result;
      });
    }
  } catch {
    // Host bridge or backend view_actions unavailable during offline bootstrap
  }
}

registerAgentViewBridge();
refreshAll();
