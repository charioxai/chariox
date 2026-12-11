import crypto from 'node:crypto';
import fs from 'node:fs';
import path from 'node:path';
import { DatabaseSync } from 'node:sqlite';
import {
  buildSnippet,
  normalizePhoneNumber,
  parseTimestampMs,
  phoneNumbersMatch,
  smsFingerprint,
  threadIdFor,
} from './phone-number.mjs';

const SCHEMA_SQL = `
CREATE TABLE IF NOT EXISTS threads (
  thread_id TEXT PRIMARY KEY,
  contact_id TEXT,
  contact_name TEXT NOT NULL DEFAULT '',
  primary_number TEXT NOT NULL,
  numbers_json TEXT NOT NULL DEFAULT '[]',
  tags_json TEXT NOT NULL DEFAULT '[]',
  draft_reply TEXT,
  unread_count INTEGER NOT NULL DEFAULT 0,
  last_message_id TEXT,
  last_snippet TEXT NOT NULL DEFAULT '',
  last_timestamp_ms INTEGER NOT NULL DEFAULT 0,
  updated_at_ms INTEGER NOT NULL DEFAULT 0
);

CREATE INDEX IF NOT EXISTS idx_threads_last_ts ON threads(last_timestamp_ms DESC);

CREATE TABLE IF NOT EXISTS messages (
  message_id TEXT PRIMARY KEY,
  fingerprint TEXT NOT NULL UNIQUE,
  modem_sms_id TEXT,
  thread_id TEXT NOT NULL,
  number TEXT NOT NULL,
  direction TEXT NOT NULL,
  state TEXT NOT NULL,
  text TEXT NOT NULL,
  timestamp_iso TEXT,
  timestamp_ms INTEGER NOT NULL,
  is_read INTEGER NOT NULL DEFAULT 0,
  created_at_ms INTEGER NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_messages_thread_ts ON messages(thread_id, timestamp_ms ASC, created_at_ms ASC);
CREATE INDEX IF NOT EXISTS idx_messages_modem_id ON messages(modem_sms_id);

CREATE TABLE IF NOT EXISTS sms_rules (
  id TEXT PRIMARY KEY,
  name TEXT NOT NULL,
  enabled INTEGER NOT NULL DEFAULT 1,
  match_json TEXT NOT NULL,
  actions_json TEXT NOT NULL,
  run_count INTEGER NOT NULL DEFAULT 0,
  last_run_at_ms INTEGER,
  created_at_ms INTEGER NOT NULL,
  updated_at_ms INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS sms_activity (
  id TEXT PRIMARY KEY,
  thread_id TEXT,
  message_id TEXT,
  rule_id TEXT,
  rule_name TEXT,
  actor TEXT NOT NULL,
  action_type TEXT NOT NULL,
  summary TEXT NOT NULL,
  created_at_ms INTEGER NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_sms_activity_created ON sms_activity(created_at_ms DESC);
`;

export class MessagesDatabase {
  constructor(dataDir) {
    fs.mkdirSync(dataDir, { recursive: true });
    this.dbPath = path.join(dataDir, 'messages.sqlite');
    this.db = new DatabaseSync(this.dbPath);
    this.db.exec('PRAGMA journal_mode = WAL; PRAGMA foreign_keys = ON;');
    this.db.exec(SCHEMA_SQL);
  }

  close() {
    this.db.close();
  }

  /**
   * Find an existing thread matching `contactId` or `number` (handling E.164 / national variants).
   */
  findMatchingThread({ contactId = null, number = '' }) {
    if (contactId) {
      const byContact = this.db
        .prepare('SELECT * FROM threads WHERE contact_id = ? LIMIT 1')
        .get(contactId);
      if (byContact) return hydrateThread(byContact);
    }
    const norm = normalizePhoneNumber(number);
    if (!norm) return null;
    const rows = this.db.prepare('SELECT * FROM threads').all();
    for (const row of rows) {
      const thread = hydrateThread(row);
      if (
        phoneNumbersMatch(thread.primaryNumber, norm) ||
        thread.numbers.some((n) => phoneNumbersMatch(n, norm))
      ) {
        return thread;
      }
    }
    return null;
  }

  ensureThread({ contactId = null, contactName = '', number }) {
    const norm = normalizePhoneNumber(number);
    if (!norm) throw new Error('Phone number is required');
    const now = Date.now();
    const existing = this.findMatchingThread({ contactId, number: norm });
    if (existing) {
      const numbers = existing.numbers.some((n) => phoneNumbersMatch(n, norm))
        ? existing.numbers
        : [...existing.numbers, norm];
      const nextContactId = contactId ?? existing.contactId;
      const nextName = contactName || existing.contactName;
      this.db
        .prepare(
          `UPDATE threads SET contact_id = ?, contact_name = ?, numbers_json = ?, updated_at_ms = ?
           WHERE thread_id = ?`,
        )
        .run(nextContactId, nextName, JSON.stringify(numbers), now, existing.threadId);
      return this.getThread(existing.threadId);
    }
    const threadId = threadIdFor({ contactId, number: norm });
    this.db
      .prepare(
        `INSERT INTO threads (thread_id, contact_id, contact_name, primary_number, numbers_json, updated_at_ms)
         VALUES (?, ?, ?, ?, ?, ?)`,
      )
      .run(threadId, contactId, contactName, norm, JSON.stringify([norm]), now);
    return this.getThread(threadId);
  }

  getThread(threadId) {
    const row = this.db.prepare('SELECT * FROM threads WHERE thread_id = ?').get(threadId);
    return row ? hydrateThread(row) : null;
  }

  listThreads({ query = '', unreadOnly = false, limit = 100 } = {}) {
    const capped = Math.max(1, Math.min(200, Number(limit) || 100));
    const rows = this.db
      .prepare('SELECT * FROM threads ORDER BY last_timestamp_ms DESC, updated_at_ms DESC')
      .all()
      .map(hydrateThread);
    const q = String(query ?? '').trim().toLowerCase();
    const filtered = rows.filter((t) => {
      if (unreadOnly && t.unreadCount <= 0) return false;
      if (!q) return true;
      return (
        t.contactName.toLowerCase().includes(q) ||
        t.primaryNumber.toLowerCase().includes(q) ||
        t.numbers.some((n) => n.toLowerCase().includes(q) || phoneNumbersMatch(n, q)) ||
        t.lastSnippet.toLowerCase().includes(q) ||
        t.tags.some((tag) => tag.toLowerCase().includes(q))
      );
    });
    return filtered.slice(0, capped);
  }

  /**
   * Idempotently store a message by fingerprint. Returns `{ message, thread, inserted }`.
   */
  upsertMessage({
    modemSmsId = null,
    number,
    direction,
    state,
    text,
    timestamp = null,
    contactId = null,
    contactName = '',
    isRead = null,
  }) {
    const norm = normalizePhoneNumber(number);
    const tsIso = typeof timestamp === 'string' && timestamp.trim() ? timestamp.trim() : null;
    const fp = smsFingerprint(norm, tsIso, text);
    const existing = this.db
      .prepare('SELECT * FROM messages WHERE fingerprint = ?')
      .get(fp);
    if (existing) {
      if (modemSmsId && !existing.modem_sms_id) {
        this.db
          .prepare('UPDATE messages SET modem_sms_id = ? WHERE message_id = ?')
          .run(modemSmsId, existing.message_id);
      }
      if (contactId || contactName) {
        this.refreshThreadContact(existing.thread_id, { contactId, contactName });
      }
      return {
        inserted: false,
        message: hydrateMessage(
          this.db.prepare('SELECT * FROM messages WHERE message_id = ?').get(existing.message_id),
        ),
        thread: this.getThread(existing.thread_id),
      };
    }

    const thread = this.ensureThread({ contactId, contactName, number: norm });
    const now = Date.now();
    const tsMs = parseTimestampMs(tsIso, now);
    const messageId = `sms_${fp}_${crypto.randomBytes(3).toString('hex')}`;
    const readFlag = isRead !== null ? (isRead ? 1 : 0) : direction === 'outgoing' ? 1 : 0;

    this.db
      .prepare(
        `INSERT INTO messages
           (message_id, fingerprint, modem_sms_id, thread_id, number, direction, state, text, timestamp_iso, timestamp_ms, is_read, created_at_ms)
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)`,
      )
      .run(
        messageId,
        fp,
        modemSmsId,
        thread.threadId,
        norm,
        direction,
        state,
        text,
        tsIso,
        tsMs,
        readFlag,
        now,
      );

    this.recomputeThreadSummary(thread.threadId);
    return {
      inserted: true,
      message: this.getMessage(messageId),
      thread: this.getThread(thread.threadId),
    };
  }

  getMessage(messageId) {
    const row = this.db.prepare('SELECT * FROM messages WHERE message_id = ?').get(messageId);
    return row ? hydrateMessage(row) : null;
  }

  listMessages(threadId, { limit = 100 } = {}) {
    const capped = Math.max(1, Math.min(200, Number(limit) || 100));
    const rows = this.db
      .prepare(
        `SELECT * FROM (
           SELECT * FROM messages WHERE thread_id = ?
           ORDER BY timestamp_ms DESC, created_at_ms DESC
           LIMIT ?
         ) ORDER BY timestamp_ms ASC, created_at_ms ASC`,
      )
      .all(threadId, capped);
    return rows.map(hydrateMessage);
  }

  searchMessages(query, { limit = 50 } = {}) {
    const capped = Math.max(1, Math.min(100, Number(limit) || 50));
    const q = String(query ?? '').trim().toLowerCase();
    if (!q) return [];
    const rows = this.db
      .prepare(
        `SELECT m.*, t.contact_name, t.primary_number
         FROM messages m
         JOIN threads t ON t.thread_id = m.thread_id
         ORDER BY m.timestamp_ms DESC`,
      )
      .all();
    const hits = [];
    for (const row of rows) {
      if (
        String(row.text).toLowerCase().includes(q) ||
        String(row.number).toLowerCase().includes(q) ||
        String(row.contact_name).toLowerCase().includes(q) ||
        phoneNumbersMatch(row.number, q)
      ) {
        hits.push({
          ...hydrateMessage(row),
          contactName: row.contact_name || '',
        });
        if (hits.length >= capped) break;
      }
    }
    return hits;
  }

  markThreadRead(threadId) {
    const thread = this.getThread(threadId);
    if (!thread) return null;
    this.db.prepare('UPDATE messages SET is_read = 1 WHERE thread_id = ?').run(threadId);
    this.recomputeThreadSummary(threadId);
    return this.getThread(threadId);
  }

  deleteMessage(messageId) {
    const msg = this.getMessage(messageId);
    if (!msg) return null;
    this.db.prepare('DELETE FROM messages WHERE message_id = ?').run(messageId);
    this.recomputeThreadSummary(msg.threadId);
    return msg;
  }

  addThreadTag(threadId, tag) {
    const thread = this.getThread(threadId);
    if (!thread) return null;
    const clean = String(tag ?? '').trim();
    if (!clean) return thread;
    const next = thread.tags.includes(clean) ? thread.tags : [...thread.tags, clean];
    this.db
      .prepare('UPDATE threads SET tags_json = ?, updated_at_ms = ? WHERE thread_id = ?')
      .run(JSON.stringify(next), Date.now(), threadId);
    return this.getThread(threadId);
  }

  setThreadDraft(threadId, draftText) {
    this.db
      .prepare('UPDATE threads SET draft_reply = ?, updated_at_ms = ? WHERE thread_id = ?')
      .run(draftText ? String(draftText) : null, Date.now(), threadId);
    return this.getThread(threadId);
  }

  refreshThreadContact(threadId, { contactId = null, contactName = '' }) {
    const thread = this.getThread(threadId);
    if (!thread) return null;
    const nextId = contactId ?? thread.contactId;
    const nextName = contactName || thread.contactName;
    if (nextId === thread.contactId && nextName === thread.contactName) return thread;
    this.db
      .prepare(
        'UPDATE threads SET contact_id = ?, contact_name = ?, updated_at_ms = ? WHERE thread_id = ?',
      )
      .run(nextId, nextName, Date.now(), threadId);
    return this.getThread(threadId);
  }

  recomputeThreadSummary(threadId) {
    const latest = this.db
      .prepare(
        'SELECT message_id, text, timestamp_ms FROM messages WHERE thread_id = ? ORDER BY timestamp_ms DESC, created_at_ms DESC LIMIT 1',
      )
      .get(threadId);
    const unreadRow = this.db
      .prepare('SELECT COUNT(*) AS cnt FROM messages WHERE thread_id = ? AND is_read = 0')
      .get(threadId);
    const unread = Number(unreadRow?.cnt ?? 0);
    this.db
      .prepare(
        `UPDATE threads
         SET unread_count = ?, last_message_id = ?, last_snippet = ?, last_timestamp_ms = ?, updated_at_ms = ?
         WHERE thread_id = ?`,
      )
      .run(
        unread,
        latest?.message_id ?? null,
        latest ? buildSnippet(latest.text) : '',
        latest ? Number(latest.timestamp_ms) : 0,
        Date.now(),
        threadId,
      );
  }

  recordActivity({ threadId = null, messageId = null, ruleId = null, ruleName = null, actor, actionType, summary }) {
    const id = `act_${crypto.randomBytes(6).toString('hex')}`;
    const now = Date.now();
    this.db
      .prepare(
        `INSERT INTO sms_activity (id, thread_id, message_id, rule_id, rule_name, actor, action_type, summary, created_at_ms)
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)`,
      )
      .run(id, threadId, messageId, ruleId, ruleName, actor, actionType, summary, now);
    return { id, threadId, messageId, ruleId, ruleName, actor, actionType, summary, createdAtMs: now };
  }

  listActivity({ limit = 50 } = {}) {
    const capped = Math.max(1, Math.min(200, Number(limit) || 50));
    return this.db
      .prepare('SELECT * FROM sms_activity ORDER BY created_at_ms DESC LIMIT ?')
      .all(capped)
      .map((r) => ({
        id: r.id,
        threadId: r.thread_id ?? null,
        messageId: r.message_id ?? null,
        ruleId: r.rule_id ?? null,
        ruleName: r.rule_name ?? null,
        actor: r.actor,
        actionType: r.action_type,
        summary: r.summary,
        createdAtMs: Number(r.created_at_ms),
      }));
  }
}

function hydrateThread(row) {
  return {
    threadId: row.thread_id,
    contactId: row.contact_id ?? null,
    contactName: row.contact_name || '',
    displayName: row.contact_name || row.primary_number,
    primaryNumber: row.primary_number,
    numbers: safeJsonArray(row.numbers_json),
    tags: safeJsonArray(row.tags_json),
    draftReply: row.draft_reply ?? null,
    unreadCount: Number(row.unread_count ?? 0),
    lastMessageId: row.last_message_id ?? null,
    lastSnippet: row.last_snippet || '',
    lastTimestampMs: Number(row.last_timestamp_ms ?? 0),
    updatedAtMs: Number(row.updated_at_ms ?? 0),
  };
}

function hydrateMessage(row) {
  return {
    messageId: row.message_id,
    fingerprint: row.fingerprint,
    modemSmsId: row.modem_sms_id ?? null,
    threadId: row.thread_id,
    number: row.number,
    direction: row.direction,
    state: row.state,
    text: row.text,
    timestamp: row.timestamp_iso ?? null,
    timestampMs: Number(row.timestamp_ms),
    isRead: Boolean(row.is_read),
    createdAtMs: Number(row.created_at_ms),
  };
}

function safeJsonArray(raw) {
  try {
    const parsed = JSON.parse(raw);
    return Array.isArray(parsed) ? parsed : [];
  } catch {
    return [];
  }
}
