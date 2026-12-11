import fs from 'node:fs';
import path from 'node:path';
import {
  buildSnippet,
  measureSmsSegments,
  normalizePhoneNumber,
  phoneNumbersMatch,
} from './phone-number.mjs';

export function loadUiActionsFromDisk(appRoot) {
  try {
    const raw = fs.readFileSync(path.join(appRoot, 'schemas/ui-actions.json'), 'utf8');
    const parsed = JSON.parse(raw);
    return Array.isArray(parsed.uiActions) ? parsed.uiActions : [];
  } catch {
    return [];
  }
}

export class MessagesActions {
  constructor({ db, rules, device, events = null, log = null, uiActions = [] }) {
    this.db = db;
    this.rules = rules;
    this.device = device;
    this.events = events;
    this.log = log;
    this.uiActions = uiActions;
    this.revision = 1;
    this.changes = [];
    this.lastSyncAtMs = null;
    this.lastModemError = null;
  }

  recordChange(kind, detail = {}) {
    this.revision += 1;
    this.changes.push({ revision: this.revision, kind, detail, atMs: Date.now() });
    if (this.changes.length > 200) {
      this.changes.splice(0, this.changes.length - 200);
    }
    return this.revision;
  }

  viewActions() {
    return { actions: this.uiActions };
  }

  async viewState() {
    const threads = this.db.listThreads({ limit: 100 });
    const unreadTotal = threads.reduce((sum, t) => sum + t.unreadCount, 0);
    return {
      revision: this.revision,
      threads,
      unreadTotal,
      rules: this.rules.listRules(),
      activity: this.db.listActivity({ limit: 30 }),
      lastSyncAtMs: this.lastSyncAtMs,
      lastModemError: this.lastModemError,
    };
  }

  viewChanges({ since = 0, sinceRevision = 0 } = {}) {
    const cursor = Number(since || sinceRevision) || 0;
    const earliest = this.changes.length > 0 ? this.changes[0].revision : this.revision + 1;
    const dropped = cursor > 0 && cursor < earliest - 1;
    const events = this.changes.filter((c) => c.revision > cursor).slice(0, 128);
    return {
      latest: this.revision,
      revision: this.revision,
      dropped,
      changes: events,
    };
  }

  messagesThreads(input = {}) {
    const threads = this.db.listThreads(input);
    return {
      threads,
      total: threads.length,
      unreadTotal: threads.reduce((sum, t) => sum + t.unreadCount, 0),
    };
  }

  messagesRead({ threadId = null, number = null, markRead = false, limit = 100 } = {}) {
    const thread = threadId
      ? this.db.getThread(threadId)
      : number
        ? this.db.findMatchingThread({ number })
        : null;
    if (!thread) {
      return { thread: null, messages: [] };
    }
    const updatedThread = markRead ? this.db.markThreadRead(thread.threadId) : thread;
    if (markRead) {
      this.recordChange('thread_read', { threadId: thread.threadId });
    }
    const messages = this.db.listMessages(thread.threadId, { limit });
    return { thread: updatedThread, messages };
  }

  messagesSearch({ query, limit = 50 }) {
    const threads = this.db.listThreads({ query, limit });
    const messages = this.db.searchMessages(query, { limit });
    return { query, threads, messages };
  }

  messagesSummarizeThread({ threadId = null, number = null, limit = 50 } = {}) {
    const thread = threadId
      ? this.db.getThread(threadId)
      : number
        ? this.db.findMatchingThread({ number })
        : null;
    if (!thread) {
      throw new Error('Thread not found');
    }
    const messages = this.db.listMessages(thread.threadId, { limit });
    const incomingCount = messages.filter((m) => m.direction === 'incoming').length;
    const outgoingCount = messages.filter((m) => m.direction === 'outgoing').length;
    const latest = messages[messages.length - 1] ?? null;
    return {
      thread,
      stats: {
        messageCount: messages.length,
        incomingCount,
        outgoingCount,
        unreadCount: thread.unreadCount,
        latestTimestampMs: latest?.timestampMs ?? null,
      },
      messages: messages.map((m) => ({
        messageId: m.messageId,
        direction: m.direction,
        timestampMs: m.timestampMs,
        text: m.text,
      })),
    };
  }

  async messagesContacts({ query = '', limit = 50 } = {}) {
    try {
      const result = await this.device.call({
        op: 'contacts',
        action: 'list',
        ...(query ? { query: String(query) } : {}),
        limit: Math.max(1, Math.min(200, Number(limit) || 50)),
      });
      const list = result?.contacts?.contacts ?? [];
      return {
        contacts: list.map((c) => ({
          id: c.id,
          name: c.name || '',
          phones: (c.phones || []).map((p) => ({
            number: p.number,
            label: p.label || 'other',
          })),
        })),
        total: Number(result?.contacts?.total ?? list.length),
      };
    } catch (err) {
      this.log?.write('debug', 'contacts lookup unavailable', JSON.stringify({ code: err?.code ?? 'error' }));
      return { contacts: [], total: 0 };
    }
  }

  async resolveContactForNumber(number) {
    const norm = normalizePhoneNumber(number);
    if (!norm) return null;
    const { contacts } = await this.messagesContacts({ query: norm, limit: 10 });
    for (const c of contacts) {
      if (c.phones.some((p) => phoneNumbersMatch(p.number, norm))) {
        return { contactId: c.id, contactName: c.name || '' };
      }
    }
    return null;
  }

  async messagesSendPreview({ recipient = null, threadId = null, text = '' } = {}) {
    let targetNumber = recipient ? normalizePhoneNumber(recipient) : '';
    let contactName = '';
    let resolvedThreadId = threadId || null;

    if (threadId) {
      const thread = this.db.getThread(threadId);
      if (!thread) throw new Error(`Unknown thread: ${threadId}`);
      targetNumber = thread.primaryNumber;
      contactName = thread.contactName;
      resolvedThreadId = thread.threadId;
    } else if (targetNumber) {
      const matched = await this.resolveContactForNumber(targetNumber);
      if (matched) contactName = matched.contactName;
      const existing = this.db.findMatchingThread({
        contactId: matched?.contactId ?? null,
        number: targetNumber,
      });
      if (existing) resolvedThreadId = existing.threadId;
    }

    const segments = measureSmsSegments(text);
    const recipientDisplay = contactName ? `${contactName} (${targetNumber})` : targetNumber;
    return {
      recipient: targetNumber,
      contactName,
      threadId: resolvedThreadId,
      text,
      segments,
      preview: {
        title: `Send SMS to ${recipientDisplay}`,
        rows: [
          { label: 'To', value: recipientDisplay },
          { label: 'Message', value: text },
          {
            label: 'Length',
            value: `${segments.length} chars (${segments.segments} SMS segment${segments.segments === 1 ? '' : 's'}, ${segments.encoding.toUpperCase()})`,
          },
        ],
      },
    };
  }

  async messagesSend({ recipient, text }, { actor = 'user' } = {}) {
    const number = normalizePhoneNumber(recipient);
    if (!number) throw new Error('Recipient phone number is required');
    const body = String(text ?? '');
    if (!body.trim()) throw new Error('SMS text must not be empty');

    const sentResult = await this.device.call({
      op: 'messaging',
      action: 'send',
      number,
      text: body,
    });
    const sms = sentResult?.messaging?.message ?? {
      id: null,
      number,
      text: body,
      direction: 'outgoing',
      state: 'sent',
      timestamp: new Date().toISOString(),
    };

    const contact = await this.resolveContactForNumber(number);
    const { message, thread } = this.db.upsertMessage({
      modemSmsId: sms.id ?? null,
      number: sms.number || number,
      direction: 'outgoing',
      state: sms.state || 'sent',
      text: sms.text || body,
      timestamp: sms.timestamp || new Date().toISOString(),
      contactId: contact?.contactId ?? null,
      contactName: contact?.contactName ?? '',
      isRead: true,
    });

    if (thread.draftReply) {
      this.db.setThreadDraft(thread.threadId, null);
    }

    this.db.recordActivity({
      threadId: thread.threadId,
      messageId: message.messageId,
      actor,
      actionType: 'send',
      summary: `Sent SMS to ${thread.displayName}`,
    });
    this.recordChange('message_sent', { threadId: thread.threadId, messageId: message.messageId });
    return { message, thread: this.db.getThread(thread.threadId) };
  }

  async messagesReply({ threadId, text }, opts = {}) {
    const thread = this.db.getThread(threadId);
    if (!thread) throw new Error(`Unknown thread: ${threadId}`);
    return this.messagesSend({ recipient: thread.primaryNumber, text }, opts);
  }

  /**
   * Sync SMS from ModemManager, resolve contact names from EDS, deduplicate by fingerprint,
   * emit `sms_received` outgoing events once per newly seen incoming SMS, and run standing rules.
   */
  async messagesSync() {
    let modemMessages = [];
    try {
      const listed = await this.device.call({ op: 'messaging', action: 'list' });
      modemMessages = listed?.messaging?.messages ?? [];
      this.lastModemError = null;
    } catch (err) {
      this.lastModemError = err?.message || 'Modem SMS unavailable';
      this.lastSyncAtMs = Date.now();
      this.recordChange('sync_error', { error: this.lastModemError });
      return {
        synced: 0,
        newIncoming: 0,
        error: this.lastModemError,
        threads: this.db.listThreads({ limit: 100 }),
      };
    }

    let contacts = [];
    try {
      const res = await this.messagesContacts({ limit: 200 });
      contacts = res.contacts;
    } catch {
      contacts = [];
    }

    const matchContact = (num) => {
      for (const c of contacts) {
        if (c.phones.some((p) => phoneNumbersMatch(p.number, num))) {
          return { contactId: c.id, contactName: c.name || '' };
        }
      }
      return null;
    };

    let newIncoming = 0;
    const newlyReceived = [];
    for (const sms of modemMessages) {
      if (!sms || !sms.number) continue;
      if (sms.state === 'receiving') continue; // Wait until multipart SMS finishes assembling.
      const contact = matchContact(sms.number);
      const direction = sms.direction === 'outgoing' ? 'outgoing' : 'incoming';
      const { inserted, message, thread } = this.db.upsertMessage({
        modemSmsId: sms.id ?? null,
        number: sms.number,
        direction,
        state: sms.state || (direction === 'incoming' ? 'received' : 'sent'),
        text: sms.text || '',
        timestamp: sms.timestamp ?? null,
        contactId: contact?.contactId ?? null,
        contactName: contact?.contactName ?? '',
      });
      if (inserted && direction === 'incoming') {
        newIncoming += 1;
        newlyReceived.push({ message, thread });
      }
    }

    // Refresh contact names on existing threads too.
    for (const thread of this.db.listThreads({ limit: 200 })) {
      const matched = matchContact(thread.primaryNumber);
      if (matched && (matched.contactId !== thread.contactId || matched.contactName !== thread.contactName)) {
        this.db.refreshThreadContact(thread.threadId, matched);
      }
    }

    for (const { message, thread } of newlyReceived) {
      await this.emitSmsReceivedEvent(message, thread);
      await this.rules.evaluateIncoming({ message, thread });
    }

    this.lastSyncAtMs = Date.now();
    if (newIncoming > 0) {
      this.recordChange('sms_received', { count: newIncoming });
    } else {
      this.recordChange('synced', { count: modemMessages.length });
    }
    return {
      synced: modemMessages.length,
      newIncoming,
      threads: this.db.listThreads({ limit: 100 }),
    };
  }

  async emitSmsReceivedEvent(message, thread) {
    if (!this.events?.emit) return;
    const occurrenceId = `com.chariox.messages.sms_received.${message.fingerprint}`;
    try {
      await this.events.emit({
        eventName: 'sms_received',
        eventVersion: 1,
        occurrenceId,
        occurredAtMs: message.timestampMs,
        payload: {
          threadId: thread.threadId,
          messageId: message.messageId,
          from: message.number,
          contactName: thread.contactName || '',
          snippet: buildSnippet(message.text),
          text: message.text,
          timestampMs: message.timestampMs,
          unreadCount: thread.unreadCount,
        },
      });
    } catch (err) {
      this.log?.write('warn', 'failed to emit sms_received event', JSON.stringify({ code: err?.code ?? 'error' }));
    }
  }

  messagesMarkRead({ threadId }) {
    const thread = this.db.markThreadRead(threadId);
    if (!thread) throw new Error(`Unknown thread: ${threadId}`);
    this.recordChange('thread_read', { threadId });
    return { thread };
  }

  async messagesDelete({ messageId, deleteFromModem = false }) {
    const existing = this.db.getMessage(messageId);
    if (!existing) throw new Error(`Unknown message: ${messageId}`);
    if (deleteFromModem && existing.modemSmsId) {
      try {
        await this.device.call({ op: 'messaging', action: 'delete', id: existing.modemSmsId });
      } catch (err) {
        this.log?.write('debug', 'modem SMS delete skipped', JSON.stringify({ code: err?.code ?? 'error' }));
      }
    }
    this.db.deleteMessage(messageId);
    this.recordChange('message_deleted', { threadId: existing.threadId, messageId });
    return { deleted: true, messageId, threadId: existing.threadId };
  }

  messagesRulesList() {
    return { rules: this.rules.listRules() };
  }

  messagesRuleSave(input) {
    const rule = this.rules.saveRule(input);
    this.recordChange('rules_changed', { ruleId: rule.id });
    return { rule };
  }

  messagesRuleDelete({ id }) {
    const result = this.rules.deleteRule(id);
    this.recordChange('rules_changed', { ruleId: id });
    return result;
  }

  messagesActivityLog({ limit = 50 } = {}) {
    return { activity: this.db.listActivity({ limit }) };
  }
}
