/**
 * Chariox Messages — Single Client-Rendered App View (Desktop Split-Pane + Phone Width)
 * Connects to the kernel App backend via `window.chariox.call` and `window.chariox.changes`.
 */

const el = (id) => document.getElementById(id);

const GSM7_RE = /^[@£$¥èéùìòÇ\nØø\rÅåΔ_ΦΓΛΩΠΨΣΘΞÆæßÉ !"#¤%&'()*+,\-./0-9:;<=>?¡A-ZÄÖÑÜ§¿a-zäöñüà^{}\\[~\]|€]*$/;

function measureSegments(text) {
  const s = String(text ?? '');
  if (!s.length) return '0 chars';
  const gsm = GSM7_RE.test(s);
  const single = gsm ? 160 : 70;
  const multi = gsm ? 153 : 67;
  const segments = s.length <= single ? 1 : Math.ceil(s.length / multi);
  return `${s.length} chars · ${segments} SMS${gsm ? '' : ' (Unicode)'}`;
}

function initialsFor(name) {
  const clean = String(name ?? '').trim();
  if (!clean) return '#';
  const parts = clean.split(/\s+/).filter(Boolean);
  if (parts.length >= 2) return `${parts[0][0]}${parts[1][0]}`.toUpperCase();
  return clean.slice(0, 2).toUpperCase();
}

function formatTime(tsMs) {
  if (!tsMs) return '';
  const d = new Date(tsMs);
  const now = new Date();
  if (d.toDateString() === now.toDateString()) {
    return d.toLocaleTimeString([], { hour: '2-digit', minute: '2-digit' });
  }
  return d.toLocaleDateString([], { month: 'short', day: 'numeric' });
}

export function createMessagesUi(api) {
  const state = {
    revision: 0,
    threads: [],
    selectedThreadId: null,
    selectedThread: null,
    messages: [],
    rules: [],
    activity: [],
    searchQuery: '',
    unreadTotal: 0,
    sending: false,
    syncing: false,
  };

  const shell = el('messages-app');
  const banner = el('banner');
  const bannerText = el('banner-text');
  const unreadBadge = el('unread-badge');
  const threadList = el('thread-list');
  const threadEmpty = el('thread-empty');
  const searchInput = el('search-input');
  const convEmpty = el('conversation-empty');
  const convView = el('conversation-view');
  const convAvatar = el('conv-avatar');
  const convName = el('conv-name');
  const convSub = el('conv-sub');
  const btnMarkRead = el('btn-mark-read');
  const draftBanner = el('draft-banner');
  const draftBannerText = el('draft-banner-text');
  const messageList = el('message-list');
  const replyForm = el('reply-form');
  const replyInput = el('reply-input');
  const segmentInfo = el('segment-info');
  const btnSendReply = el('btn-send-reply');
  const rulesDrawer = el('rules-drawer');
  const rulesList = el('rules-list');
  const activityList = el('activity-list');
  const ruleForm = el('rule-form');
  const composeModal = el('compose-modal');
  const composeForm = el('compose-form');
  const composeTo = el('compose-to');
  const composeText = el('compose-text');
  const composeSegmentInfo = el('compose-segment-info');
  const contactsPicker = el('contacts-picker');

  function showBanner(msg) {
    if (!msg) {
      banner.classList.add('hidden');
      bannerText.textContent = '';
      return;
    }
    bannerText.textContent = msg;
    banner.classList.remove('hidden');
  }

  function renderThreads() {
    unreadBadge.textContent = String(state.unreadTotal);
    unreadBadge.classList.toggle('hidden', state.unreadTotal <= 0);

    threadList.replaceChildren();
    if (!state.threads.length) {
      threadEmpty.classList.remove('hidden');
      return;
    }
    threadEmpty.classList.add('hidden');

    for (const thread of state.threads) {
      const li = document.createElement('li');
      li.className = `thread-item${thread.threadId === state.selectedThreadId ? ' active' : ''}`;
      li.setAttribute('role', 'option');
      li.setAttribute('aria-selected', String(thread.threadId === state.selectedThreadId));
      li.dataset.threadId = thread.threadId;

      const avatar = document.createElement('div');
      avatar.className = 'avatar';
      avatar.textContent = initialsFor(thread.displayName);

      const body = document.createElement('div');
      body.className = 'thread-body';

      const top = document.createElement('div');
      top.className = 'thread-top';
      const name = document.createElement('span');
      name.className = 'thread-name';
      name.textContent = thread.displayName;
      const time = document.createElement('span');
      time.className = 'thread-time';
      time.textContent = formatTime(thread.lastTimestampMs);
      top.append(name, time);

      const bottom = document.createElement('div');
      bottom.className = 'thread-bottom';
      const snippet = document.createElement('span');
      snippet.className = 'thread-snippet';
      snippet.textContent = thread.lastSnippet || thread.primaryNumber;
      bottom.append(snippet);
      if (thread.unreadCount > 0) {
        const pill = document.createElement('span');
        pill.className = 'badge';
        pill.textContent = String(thread.unreadCount);
        bottom.append(pill);
      }

      body.append(top, bottom);

      if (thread.tags?.length) {
        const tags = document.createElement('div');
        tags.className = 'thread-tags';
        for (const tag of thread.tags) {
          const chip = document.createElement('span');
          chip.className = 'tag-chip';
          chip.textContent = tag;
          tags.append(chip);
        }
        body.append(tags);
      }

      li.append(avatar, body);
      li.addEventListener('click', () => {
        void selectThread(thread.threadId);
      });
      threadList.append(li);
    }
  }

  function renderConversation() {
    if (!state.selectedThread) {
      convView.classList.add('hidden');
      convEmpty.classList.remove('hidden');
      return;
    }
    convEmpty.classList.add('hidden');
    convView.classList.remove('hidden');

    const t = state.selectedThread;
    convAvatar.textContent = initialsFor(t.displayName);
    convName.textContent = t.displayName;
    convSub.textContent = t.contactName ? t.primaryNumber : 'SMS';
    btnMarkRead.classList.toggle('hidden', t.unreadCount <= 0);

    if (t.draftReply) {
      draftBannerText.textContent = `Draft reply ready: "${t.draftReply}"`;
      draftBanner.classList.remove('hidden');
    } else {
      draftBanner.classList.add('hidden');
    }

    messageList.replaceChildren();
    for (const msg of state.messages) {
      const row = document.createElement('div');
      row.className = `msg-row ${msg.direction === 'outgoing' ? 'outgoing' : 'incoming'}`;
      row.dataset.messageId = msg.messageId;

      const bubble = document.createElement('div');
      bubble.className = 'msg-bubble';
      bubble.textContent = msg.text;

      const meta = document.createElement('div');
      meta.className = 'msg-meta';
      const ts = document.createElement('span');
      ts.textContent = `${formatTime(msg.timestampMs)}${msg.direction === 'outgoing' ? ` · ${msg.state}` : ''}`;
      const delBtn = document.createElement('button');
      delBtn.type = 'button';
      delBtn.className = 'msg-delete-btn';
      delBtn.textContent = 'Delete';
      delBtn.addEventListener('click', () => {
        void deleteMessage(msg.messageId);
      });
      meta.append(ts, delBtn);

      row.append(bubble, meta);
      messageList.append(row);
    }
    messageList.scrollTop = messageList.scrollHeight;
  }

  function renderRulesAndActivity() {
    rulesList.replaceChildren();
    if (!state.rules.length) {
      const empty = document.createElement('li');
      empty.className = 'activity-meta';
      empty.textContent = 'No standing rules configured.';
      rulesList.append(empty);
    } else {
      for (const rule of state.rules) {
        const li = document.createElement('li');
        li.className = 'rule-card';
        const top = document.createElement('div');
        top.className = 'rule-card-top';
        const title = document.createElement('span');
        title.textContent = rule.name;
        const del = document.createElement('button');
        del.type = 'button';
        del.className = 'ghost-btn';
        del.textContent = 'Remove';
        del.addEventListener('click', () => void deleteRule(rule.id));
        top.append(title, del);

        const meta = document.createElement('div');
        meta.className = 'rule-card-meta';
        const actionSummary = (rule.actions || []).map((a) => a.type).join(', ');
        meta.textContent = `${rule.enabled ? 'Active' : 'Paused'} · ${actionSummary} · ${rule.runCount} runs`;

        li.append(top, meta);
        rulesList.append(li);
      }
    }

    activityList.replaceChildren();
    if (!state.activity.length) {
      const empty = document.createElement('li');
      empty.className = 'activity-meta';
      empty.textContent = 'No recent activity.';
      activityList.append(empty);
    } else {
      for (const act of state.activity) {
        const li = document.createElement('li');
        li.className = 'activity-card';
        const sum = document.createElement('div');
        sum.textContent = act.summary;
        const meta = document.createElement('div');
        meta.className = 'activity-meta';
        meta.textContent = `${act.actor} · ${act.actionType} · ${formatTime(act.createdAtMs)}`;
        li.append(sum, meta);
        activityList.append(li);
      }
    }
  }

  async function refreshState() {
    const res = await api.call('view_state', {});
    state.revision = res.revision ?? state.revision;
    state.unreadTotal = res.unreadTotal ?? 0;
    state.rules = res.rules ?? [];
    state.activity = res.activity ?? [];
    if (res.lastModemError) showBanner(res.lastModemError);
    if (state.searchQuery) {
      const filtered = await api.call('messages_threads', { query: state.searchQuery, limit: 100 });
      state.threads = filtered.threads ?? [];
    } else {
      state.threads = res.threads ?? [];
    }
    renderThreads();
    renderRulesAndActivity();

    if (state.selectedThreadId) {
      const read = await api.call('messages_read', { threadId: state.selectedThreadId, limit: 200 });
      state.selectedThread = read.thread;
      state.messages = read.messages ?? [];
      renderConversation();
    } else if (state.threads.length && window.innerWidth > 720) {
      await selectThread(state.threads[0].threadId);
    }
  }

  async function selectThread(threadId) {
    state.selectedThreadId = threadId;
    shell.dataset.mobilePane = 'conversation';
    const read = await api.call('messages_read', { threadId, markRead: true, limit: 200 });
    state.selectedThread = read.thread;
    state.messages = read.messages ?? [];
    renderThreads();
    renderConversation();
    const threadsRes = await api.call('messages_threads', {
      ...(state.searchQuery ? { query: state.searchQuery } : {}),
      limit: 100,
    });
    state.threads = threadsRes.threads ?? [];
    state.unreadTotal = threadsRes.unreadTotal ?? 0;
    renderThreads();
  }

  async function deleteMessage(messageId) {
    await api.call('messages_delete', { messageId, deleteFromModem: true });
    await refreshState();
  }

  async function deleteRule(id) {
    await api.call('messages_rule_delete', { id });
    await refreshState();
  }

  async function syncModem() {
    if (state.syncing) return;
    state.syncing = true;
    el('btn-sync').disabled = true;
    try {
      const res = await api.call('messages_sync', {});
      if (res.error) showBanner(res.error);
      else showBanner('');
      await refreshState();
    } finally {
      state.syncing = false;
      el('btn-sync').disabled = false;
    }
  }

  function openCompose() {
    composeTo.value = '';
    composeText.value = '';
    composeSegmentInfo.textContent = '0 chars';
    contactsPicker.classList.add('hidden');
    composeModal.classList.remove('hidden');
    composeTo.focus();
    void loadContacts('');
  }

  function closeCompose() {
    composeModal.classList.add('hidden');
  }

  async function loadContacts(query) {
    const res = await api.call('messages_contacts', { query, limit: 20 });
    const contacts = (res.contacts || []).filter((c) => c.phones?.length);
    contactsPicker.replaceChildren();
    if (!contacts.length) {
      contactsPicker.classList.add('hidden');
      return;
    }
    for (const c of contacts) {
      for (const p of c.phones) {
        const li = document.createElement('li');
        li.className = 'contact-pick-item';
        const left = document.createElement('span');
        left.textContent = c.name || p.number;
        const right = document.createElement('span');
        right.className = 'conv-sub';
        right.textContent = p.number;
        li.append(left, right);
        li.addEventListener('click', () => {
          composeTo.value = p.number;
          contactsPicker.classList.add('hidden');
          composeText.focus();
        });
        contactsPicker.append(li);
      }
    }
    contactsPicker.classList.remove('hidden');
  }

  // Event bindings
  el('btn-banner-close').addEventListener('click', () => showBanner(''));
  el('btn-sync').addEventListener('click', () => void syncModem());
  el('btn-new').addEventListener('click', openCompose);
  el('btn-empty-new').addEventListener('click', openCompose);
  el('btn-compose-close').addEventListener('click', closeCompose);
  el('btn-back').addEventListener('click', () => {
    shell.dataset.mobilePane = 'list';
  });
  el('btn-mark-read').addEventListener('click', async () => {
    if (!state.selectedThreadId) return;
    await api.call('messages_mark_read', { threadId: state.selectedThreadId });
    await refreshState();
  });
  el('btn-use-draft').addEventListener('click', () => {
    if (!state.selectedThread?.draftReply) return;
    replyInput.value = state.selectedThread.draftReply;
    segmentInfo.textContent = measureSegments(replyInput.value);
    replyInput.focus();
  });

  el('btn-rules').addEventListener('click', () => {
    const open = rulesDrawer.classList.toggle('hidden') === false;
    shell.dataset.rulesOpen = String(open);
  });
  el('btn-rules-close').addEventListener('click', () => {
    rulesDrawer.classList.add('hidden');
    shell.dataset.rulesOpen = 'false';
  });

  searchInput.addEventListener('input', () => {
    state.searchQuery = searchInput.value.trim();
    void refreshState();
  });

  replyInput.addEventListener('input', () => {
    segmentInfo.textContent = measureSegments(replyInput.value);
  });
  replyInput.addEventListener('keydown', (e) => {
    if (e.key === 'Enter' && !e.shiftKey) {
      e.preventDefault();
      replyForm.requestSubmit();
    }
  });

  replyForm.addEventListener('submit', async (e) => {
    e.preventDefault();
    const text = replyInput.value.trim();
    if (!text || !state.selectedThreadId || state.sending) return;
    state.sending = true;
    btnSendReply.disabled = true;
    try {
      await api.call('messages_reply', { threadId: state.selectedThreadId, text });
      replyInput.value = '';
      segmentInfo.textContent = '0 chars';
      showBanner('');
      await refreshState();
    } catch (err) {
      showBanner(err?.message || 'Failed to send SMS');
    } finally {
      state.sending = false;
      btnSendReply.disabled = false;
    }
  });

  composeTo.addEventListener('input', () => {
    void loadContacts(composeTo.value.trim());
  });
  composeText.addEventListener('input', () => {
    composeSegmentInfo.textContent = measureSegments(composeText.value);
  });

  composeForm.addEventListener('submit', async (e) => {
    e.preventDefault();
    const recipient = composeTo.value.trim();
    const text = composeText.value.trim();
    if (!recipient || !text) return;
    el('btn-compose-send').disabled = true;
    try {
      const res = await api.call('messages_send', { recipient, text });
      closeCompose();
      showBanner('');
      if (res?.thread?.threadId) {
        state.selectedThreadId = res.thread.threadId;
        shell.dataset.mobilePane = 'conversation';
      }
      await refreshState();
    } catch (err) {
      showBanner(err?.message || 'Failed to send SMS');
    } finally {
      el('btn-compose-send').disabled = false;
    }
  });

  ruleForm.addEventListener('submit', async (e) => {
    e.preventDefault();
    const name = el('rule-name').value.trim();
    const senderContains = el('rule-sender').value.trim();
    const textContains = el('rule-text').value.trim();
    const actionType = el('rule-action').value;
    const arg = el('rule-arg').value.trim();
    if (!name) return;
    const match = {};
    if (senderContains) match.senderContains = senderContains;
    if (textContains) match.textContains = textContains;
    const action = { type: actionType };
    if (actionType === 'tag') action.tag = arg || 'important';
    if (actionType === 'draft_reply') action.replyText = arg || 'Thanks, I will get back to you soon.';
    await api.call('messages_rule_save', { name, enabled: true, match, actions: [action] });
    ruleForm.reset();
    await refreshState();
  });

  async function startChangeFeedLoop() {
    if (typeof api.changes !== 'function') return;
    for (;;) {
      try {
        const feed = await api.changes(state.revision, 25000);
        const latest = feed?.latest ?? feed?.revision;
        if (feed?.dropped || (Array.isArray(feed?.changes) && feed.changes.length > 0)) {
          if (typeof latest === 'number') state.revision = latest;
          await refreshState();
        }
      } catch {
        await new Promise((resolve) => setTimeout(resolve, 3000));
      }
    }
  }

  return { refreshState, selectThread, syncModem, startChangeFeedLoop, state };
}

if (typeof window !== 'undefined' && window.chariox && typeof window.chariox.call === 'function') {
  const ui = createMessagesUi(window.chariox);
  void ui.refreshState().then(() => ui.startChangeFeedLoop());
}
