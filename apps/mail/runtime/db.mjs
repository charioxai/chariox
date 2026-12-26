// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { DatabaseSync } from 'node:sqlite';
import fs from 'node:fs';
import path from 'node:path';
import { filterUserLabels } from './imap-keywords.mjs';
import { sanitizeSenderDisplayName } from './sender-name.mjs';

const SCHEMA_VERSION = 1;

const SCHEMA_SQL = `
PRAGMA journal_mode = WAL;
PRAGMA foreign_keys = ON;
PRAGMA synchronous = NORMAL;

CREATE TABLE IF NOT EXISTS accounts (
  id TEXT PRIMARY KEY,
  email TEXT NOT NULL,
  display_name TEXT NOT NULL DEFAULT '',
  color TEXT NOT NULL DEFAULT '#2563eb',
  avatar_json TEXT NOT NULL DEFAULT '{}',
  imap_config_json TEXT NOT NULL,
  smtp_config_json TEXT NOT NULL,
  auth_kind TEXT NOT NULL DEFAULT 'app_password',
  vault_account_label TEXT NOT NULL,
  vault_binding_id TEXT NOT NULL DEFAULT '',
  provider_id TEXT NOT NULL DEFAULT 'generic',
  sync_settings_json TEXT NOT NULL DEFAULT '{"localFolderSize":250,"maxPushFolders":5,"pollIntervalMinutes":15}',
  delete_policy_json TEXT NOT NULL DEFAULT '{"mode":"trash"}',
  status TEXT NOT NULL DEFAULT 'idle',
  last_error_code TEXT,
  verified_binding_id TEXT NOT NULL DEFAULT '',
  created_at_ms INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS identities (
  id TEXT PRIMARY KEY,
  account_id TEXT NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
  name TEXT NOT NULL DEFAULT '',
  email TEXT NOT NULL,
  reply_to TEXT,
  signature_text TEXT NOT NULL DEFAULT '',
  signature_html TEXT NOT NULL DEFAULT '',
  signature_position TEXT NOT NULL DEFAULT 'below_quote',
  is_default INTEGER NOT NULL DEFAULT 0
);

CREATE TABLE IF NOT EXISTS folders (
  id TEXT PRIMARY KEY,
  account_id TEXT NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
  path TEXT NOT NULL,
  delimiter TEXT NOT NULL DEFAULT '/',
  special_use TEXT,
  uid_validity INTEGER NOT NULL DEFAULT 0,
  uid_next INTEGER NOT NULL DEFAULT 1,
  highest_modseq TEXT NOT NULL DEFAULT '0',
  sync_enabled INTEGER NOT NULL DEFAULT 1,
  push_enabled INTEGER NOT NULL DEFAULT 0,
  notify_enabled INTEGER NOT NULL DEFAULT 0,
  in_top_group INTEGER NOT NULL DEFAULT 0,
  visible INTEGER NOT NULL DEFAULT 1,
  unread_count INTEGER NOT NULL DEFAULT 0,
  total_count INTEGER NOT NULL DEFAULT 0,
  UNIQUE(account_id, path)
);

CREATE TABLE IF NOT EXISTS messages (
  id TEXT PRIMARY KEY,
  occurrence_id TEXT NOT NULL UNIQUE,
  account_id TEXT NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
  folder_id TEXT NOT NULL REFERENCES folders(id) ON DELETE CASCADE,
  uid INTEGER NOT NULL,
  modseq TEXT NOT NULL DEFAULT '0',
  message_id TEXT NOT NULL DEFAULT '',
  in_reply_to TEXT,
  references_json TEXT NOT NULL DEFAULT '[]',
  thread_id TEXT NOT NULL,
  gm_msgid TEXT,
  gm_thrid TEXT,
  subject TEXT NOT NULL DEFAULT '',
  from_json TEXT NOT NULL DEFAULT '{}',
  to_json TEXT NOT NULL DEFAULT '[]',
  cc_json TEXT NOT NULL DEFAULT '[]',
  bcc_json TEXT NOT NULL DEFAULT '[]',
  date_ms INTEGER NOT NULL DEFAULT 0,
  arrival_ms INTEGER NOT NULL DEFAULT 0,
  snippet TEXT NOT NULL DEFAULT '',
  flags_json TEXT NOT NULL DEFAULT '[]',
  labels_json TEXT NOT NULL DEFAULT '[]',
  has_attachments INTEGER NOT NULL DEFAULT 0,
  size_bytes INTEGER NOT NULL DEFAULT 0,
  body_fetched INTEGER NOT NULL DEFAULT 0,
  list_unsubscribe_json TEXT NOT NULL DEFAULT '{}',
  UNIQUE(folder_id, uid)
);

CREATE INDEX IF NOT EXISTS idx_messages_account_folder_date
  ON messages(account_id, folder_id, date_ms DESC);
CREATE INDEX IF NOT EXISTS idx_messages_thread
  ON messages(account_id, thread_id, date_ms ASC);
CREATE INDEX IF NOT EXISTS idx_messages_rfc_id
  ON messages(account_id, message_id);

CREATE TABLE IF NOT EXISTS message_bodies (
  message_id TEXT PRIMARY KEY REFERENCES messages(id) ON DELETE CASCADE,
  text_body TEXT NOT NULL DEFAULT '',
  html_body TEXT NOT NULL DEFAULT '',
  raw_headers TEXT NOT NULL DEFAULT '',
  fetched_at_ms INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS attachments (
  id TEXT PRIMARY KEY,
  message_id TEXT NOT NULL REFERENCES messages(id) ON DELETE CASCADE,
  part_id TEXT NOT NULL,
  filename TEXT NOT NULL,
  content_type TEXT NOT NULL,
  size_bytes INTEGER NOT NULL DEFAULT 0,
  sha256 TEXT NOT NULL DEFAULT '',
  content_id TEXT,
  is_inline INTEGER NOT NULL DEFAULT 0,
  local_blob_path TEXT
);

CREATE TABLE IF NOT EXISTS drafts (
  id TEXT PRIMARY KEY,
  account_id TEXT NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
  identity_id TEXT NOT NULL,
  version INTEGER NOT NULL DEFAULT 1,
  remote_draft_binding_id TEXT,
  remote_mailbox TEXT,
  remote_uid INTEGER,
  remote_uid_validity INTEGER,
  envelope_json TEXT NOT NULL,
  hide_user_agent INTEGER NOT NULL DEFAULT 0,
  hide_timezone INTEGER NOT NULL DEFAULT 0,
  text_body TEXT NOT NULL DEFAULT '',
  html_body TEXT,
  parts_json TEXT NOT NULL DEFAULT '[]',
  message_digest TEXT NOT NULL,
  updated_at_ms INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS discarded_drafts (
  id TEXT PRIMARY KEY,
  account_id TEXT NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
  undo_token TEXT NOT NULL,
  draft_json TEXT NOT NULL,
  discarded_at_ms INTEGER NOT NULL
);

CREATE VIRTUAL TABLE IF NOT EXISTS messages_fts USING fts5(
  message_pk UNINDEXED,
  subject,
  from_text,
  to_text,
  snippet,
  text_body,
  attachment_names
);

CREATE TABLE IF NOT EXISTS outbox (
  id TEXT PRIMARY KEY,
  account_id TEXT NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
  identity_id TEXT NOT NULL,
  vault_binding_id TEXT NOT NULL DEFAULT '',
  draft_id TEXT,
  draft_version INTEGER,
  remote_draft_mailbox TEXT,
  remote_draft_uid INTEGER,
  remote_draft_uid_validity INTEGER,
  remote_draft_binding_id TEXT,
  snapshot_json TEXT NOT NULL,
  message_digest TEXT NOT NULL,
  recipient_outcomes_json TEXT NOT NULL DEFAULT '{}',
  accepted_recipients_json TEXT NOT NULL DEFAULT '[]',
  rejected_recipients_json TEXT NOT NULL DEFAULT '[]',
  send_after_ms INTEGER NOT NULL DEFAULT 0,
  status TEXT NOT NULL DEFAULT 'queued',
  attempts INTEGER NOT NULL DEFAULT 0,
  last_error_code TEXT,
  rfc822_message_id TEXT,
  created_at_ms INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS pending_ops (
  id TEXT PRIMARY KEY,
  account_id TEXT NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
  op_type TEXT NOT NULL,
  payload_json TEXT NOT NULL,
  inverse_json TEXT NOT NULL DEFAULT '{}',
  undo_token TEXT,
  status TEXT NOT NULL DEFAULT 'pending',
  created_at_ms INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS remote_image_allowlist (
  account_id TEXT NOT NULL,
  sender_address TEXT NOT NULL,
  allowed_at_ms INTEGER NOT NULL,
  PRIMARY KEY (account_id, sender_address)
);

-- The last sign-ins an agent asked for, so one under way outlives a restart. Holds no secret.
CREATE TABLE IF NOT EXISTS sign_ins (
  flow_id TEXT PRIMARY KEY,
  email TEXT NOT NULL,
  status TEXT NOT NULL,
  error_code TEXT,
  account_json TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS preferences (
  key TEXT PRIMARY KEY,
  value_json TEXT NOT NULL
);
`;

export const DEFAULT_PREFERENCES = {
  hideUserAgent: false,
  hideTimezone: false,
  blockRemoteImages: true,
  defaultView: 'unified',
  messageListDensity: 'comfortable',
  swipeLeft: 'archive',
  swipeRight: 'toggle_read',
  confirmDelete: false,
  undoSendDelaySeconds: 0,
  theme: 'system',
};

const DISCARDED_DRAFT_DAYS = 30;

export class MailDatabase {
  constructor(dataDir) {
    this.dataDir = dataDir;
    fs.mkdirSync(dataDir, { recursive: true });
    this.blobsDir = path.join(dataDir, 'blobs');
    fs.mkdirSync(this.blobsDir, { recursive: true });
    this.dbPath = path.join(dataDir, 'mail.db');
    this.db = new DatabaseSync(this.dbPath);
    this.migrate();
  }

  migrate() {
    this.db.exec(SCHEMA_SQL);
    const cols = this.db.prepare('PRAGMA table_info(accounts)').all().map((c) => c.name);
    if (!cols.includes('verified_binding_id')) {
      this.db.exec("ALTER TABLE accounts ADD COLUMN verified_binding_id TEXT NOT NULL DEFAULT ''");
    }
    const current = this.db.prepare('PRAGMA user_version').get()?.user_version ?? 0;
    if (current < SCHEMA_VERSION) {
      this.db.exec(`PRAGMA user_version = ${SCHEMA_VERSION}`);
    }
    this.#forgetOldDiscardedDrafts();
    this.#sanitizeLegacySenderNames();
    this.#sanitizeLegacyInternalLabels();
  }

  /**
   * Idempotent startup cleanup (Row 1458): strips raw internal/non-user IMAP
   * keywords (such as "$msa$delivery") from previously synced messages so
   * upgraded devices never render them as label chips.
   */
  #sanitizeLegacyInternalLabels() {
    const rows = this.db
      .prepare("SELECT id, labels_json FROM messages WHERE labels_json != '[]'")
      .all();
    if (rows.length === 0) return;
    const upd = this.db.prepare('UPDATE messages SET labels_json = ? WHERE id = ?');
    for (const row of rows) {
      let parsed;
      try {
        parsed = JSON.parse(row.labels_json || '[]');
      } catch {
        parsed = [];
      }
      const clean = filterUserLabels(Array.isArray(parsed) ? parsed : []);
      const nextJson = JSON.stringify(clean);
      if (nextJson !== row.labels_json) {
        upd.run(nextJson, row.id);
      }
    }
  }

  /**
   * Idempotent startup cleanup (Row 1383): strips stale ISPDB/provider labels
   * (e.g. "Gmail / Google Workspace") and bare email echoes from pre-existing
   * accounts and identities rows so upgraded devices never display or send them.
   */
  #sanitizeLegacySenderNames() {
    const accRows = this.db.prepare('SELECT id, email, display_name FROM accounts').all();
    const updAcc = this.db.prepare('UPDATE accounts SET display_name = ? WHERE id = ?');
    for (const row of accRows) {
      const clean = sanitizeSenderDisplayName(row.display_name, row.email);
      if (clean !== (row.display_name ?? '')) {
        updAcc.run(clean, row.id);
      }
    }
    const idRows = this.db.prepare('SELECT id, email, name FROM identities').all();
    const updIdent = this.db.prepare('UPDATE identities SET name = ? WHERE id = ?');
    for (const row of idRows) {
      const clean = sanitizeSenderDisplayName(row.name, row.email);
      if (clean !== (row.name ?? '')) {
        updIdent.run(clean, row.id);
      }
    }
  }

  close() {
    this.db.close();
  }

  /** Keeps a started sign-in in place of an earlier one for this address, and the newest `keep` in all. */
  addSignIn({ flowId, email, account }, keep) {
    this.db.prepare('DELETE FROM sign_ins WHERE email = ? COLLATE NOCASE').run(email);
    this.db
      .prepare("INSERT INTO sign_ins (flow_id, email, status, account_json) VALUES (?, ?, 'waiting_for_person', ?)")
      .run(flowId, email, JSON.stringify(account));
    this.db
      .prepare('DELETE FROM sign_ins WHERE rowid NOT IN (SELECT rowid FROM sign_ins ORDER BY rowid DESC LIMIT ?)')
      .run(keep);
  }

  endSignIn(flowId, status, errorCode = null) {
    this.db.prepare('UPDATE sign_ins SET status = ?, error_code = ? WHERE flow_id = ?').run(status, errorCode, flowId);
  }

  listSignIns() {
    return this.db
      .prepare('SELECT * FROM sign_ins ORDER BY rowid')
      .all()
      .map((row) => ({
        flowId: row.flow_id,
        email: row.email,
        status: row.status,
        errorCode: row.error_code,
        account: JSON.parse(row.account_json),
      }));
  }

  getPreferences() {
    const row = this.db.prepare("SELECT value_json FROM preferences WHERE key = 'global'").get();
    if (!row) return { ...DEFAULT_PREFERENCES };
    try {
      return { ...DEFAULT_PREFERENCES, ...JSON.parse(row.value_json) };
    } catch {
      return { ...DEFAULT_PREFERENCES };
    }
  }

  updatePreferences(patch) {
    const merged = { ...this.getPreferences(), ...patch };
    this.db
      .prepare("INSERT OR REPLACE INTO preferences (key, value_json) VALUES ('global', ?)")
      .run(JSON.stringify(merged));
    return merged;
  }

  listAccounts() {
    const rows = this.db.prepare('SELECT * FROM accounts ORDER BY created_at_ms ASC').all();
    return rows.map((row) => this.#hydrateAccount(row));
  }

  updateCalendarBinding(accountId, previous, next) {
    const result = this.db
      .prepare('UPDATE accounts SET vault_binding_id = ? WHERE id = ? AND vault_binding_id = ?')
      .run(next, accountId, previous);
    if (!result.changes) throw new Error('The account changed. Reconnect it in Mail.');
  }

  getAccount(accountId) {
    const row = this.db.prepare('SELECT * FROM accounts WHERE id = ?').get(accountId);
    return row ? this.#hydrateAccount(row) : null;
  }

  #hydrateAccount(row) {
    const unread = this.db
      .prepare('SELECT COALESCE(SUM(unread_count), 0) AS c FROM folders WHERE account_id = ? AND special_use = ?')
      .get(row.id, 'inbox')?.c ?? 0;
    const cleanDisplayName = sanitizeSenderDisplayName(row.display_name, row.email);
    return {
      id: row.id,
      email: row.email,
      displayName: cleanDisplayName || row.email,
      color: row.color,
      avatar: JSON.parse(row.avatar_json || '{}'),
      imap: JSON.parse(row.imap_config_json),
      smtp: JSON.parse(row.smtp_config_json),
      authKind: row.auth_kind,
      vaultAccountLabel: row.vault_account_label,
      vaultBindingId: row.vault_binding_id,
      verifiedBindingId: row.verified_binding_id ?? '',
      providerId: row.provider_id,
      syncSettings: JSON.parse(row.sync_settings_json),
      deletePolicy: JSON.parse(row.delete_policy_json),
      status: row.status,
      lastErrorCode: row.last_error_code,
      unreadCount: Number(unread),
      createdAtMs: Number(row.created_at_ms),
    };
  }

  upsertAccount(account) {
    const now = Date.now();
    const prev = this.db.prepare('SELECT vault_binding_id FROM accounts WHERE id = ?').get(account.id);
    const nextBindingId = account.vaultBindingId ?? '';
    const rebound =
      Boolean(prev?.vault_binding_id) &&
      Boolean(nextBindingId) &&
      prev.vault_binding_id !== nextBindingId;

    this.db.exec('BEGIN');
    try {
      if (rebound) {
        // Atomically invalidate all cached mailbox state from the previous binding
        // BEFORE exposing the new binding to sync or mutation paths (leaving `outbox`
        // and `drafts` intact for their own binding guards).
        const oldMsgs = this.db.prepare('SELECT id FROM messages WHERE account_id = ?').all(account.id);
        const delFts = this.db.prepare('DELETE FROM messages_fts WHERE message_pk = ?');
        for (const row of oldMsgs) {
          delFts.run(row.id);
        }
        this.db.prepare('DELETE FROM messages WHERE account_id = ?').run(account.id);
        this.db.prepare('DELETE FROM folders WHERE account_id = ?').run(account.id);
        this.db
          .prepare("UPDATE pending_ops SET status = 'stale_binding' WHERE account_id = ? AND status = 'pending'")
          .run(account.id);
      }

      this.db
        .prepare(
          `INSERT INTO accounts (
            id, email, display_name, color, imap_config_json, smtp_config_json,
            auth_kind, vault_account_label, vault_binding_id, provider_id,
            status, last_error_code, created_at_ms
          ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
          ON CONFLICT(id) DO UPDATE SET
            email = excluded.email,
            display_name = excluded.display_name,
            color = excluded.color,
            imap_config_json = excluded.imap_config_json,
            smtp_config_json = excluded.smtp_config_json,
            auth_kind = excluded.auth_kind,
            vault_account_label = excluded.vault_account_label,
            vault_binding_id = excluded.vault_binding_id,
            provider_id = excluded.provider_id,
            verified_binding_id = CASE
              WHEN accounts.vault_binding_id = excluded.vault_binding_id
                AND lower(accounts.email) = lower(excluded.email)
              THEN accounts.verified_binding_id
              ELSE ''
            END`,
        )
        .run(
          account.id,
          account.email,
          sanitizeSenderDisplayName(account.displayName, account.email),
          account.color ?? '#2563eb',
          JSON.stringify(account.imap),
          JSON.stringify(account.smtp),
          account.authKind ?? 'app_password',
          account.vaultAccountLabel,
          nextBindingId,
          account.providerId ?? 'generic',
          'idle',
          null,
          now,
        );
      const safeName = sanitizeSenderDisplayName(account.displayName, account.email);
      const existingId = this.db
        .prepare('SELECT id, name FROM identities WHERE account_id = ? AND is_default = 1')
        .get(account.id);
      if (!existingId) {
        this.db
          .prepare(
            `INSERT INTO identities (id, account_id, name, email, is_default)
             VALUES (?, ?, ?, ?, 1)`,
          )
          .run(`id-${account.id}-default`, account.id, safeName, account.email);
      } else if (!sanitizeSenderDisplayName(existingId.name, account.email) && existingId.name !== safeName) {
        this.db
          .prepare('UPDATE identities SET name = ? WHERE id = ?')
          .run(safeName, existingId.id);
      }
      this.db.exec('COMMIT');
    } catch (err) {
      this.db.exec('ROLLBACK');
      throw err;
    }
    return this.getAccount(account.id);
  }

  setAccountStatus(accountId, status, lastErrorCode = null) {
    this.db
      .prepare('UPDATE accounts SET status = ?, last_error_code = ? WHERE id = ?')
      .run(status, lastErrorCode, accountId);
  }

  markBindingVerified(accountId, bindingId) {
    if (!bindingId) return;
    this.db
      .prepare('UPDATE accounts SET verified_binding_id = ? WHERE id = ? AND vault_binding_id = ?')
      .run(bindingId, accountId, bindingId);
  }

  clearBindingVerified(accountId) {
    this.db.prepare("UPDATE accounts SET verified_binding_id = '' WHERE id = ?").run(accountId);
  }

  removeAccount(accountId) {
    const msgRows = this.db.prepare('SELECT id FROM messages WHERE account_id = ?').all(accountId);
    const delFts = this.db.prepare('DELETE FROM messages_fts WHERE message_pk = ?');
    for (const row of msgRows) {
      delFts.run(row.id);
    }
    this.db.prepare('DELETE FROM accounts WHERE id = ?').run(accountId);
  }

  getDefaultIdentity(accountId) {
    const row =
      this.db
        .prepare('SELECT * FROM identities WHERE account_id = ? ORDER BY is_default DESC, id ASC LIMIT 1')
        .get(accountId) ?? null;
    return row ? { ...row, name: sanitizeSenderDisplayName(row.name, row.email) } : null;
  }

  getIdentity(identityId) {
    if (!identityId) return null;
    const row = this.db.prepare('SELECT * FROM identities WHERE id = ?').get(identityId) ?? null;
    return row ? { ...row, name: sanitizeSenderDisplayName(row.name, row.email) } : null;
  }

  listIdentities(accountId = null) {
    const rows = accountId
      ? this.db
          .prepare('SELECT * FROM identities WHERE account_id = ? ORDER BY is_default DESC, id ASC')
          .all(accountId)
      : this.db
          .prepare('SELECT * FROM identities ORDER BY account_id ASC, is_default DESC, id ASC')
          .all();
    return rows.map((r) => ({
      id: r.id,
      accountId: r.account_id,
      name: sanitizeSenderDisplayName(r.name, r.email),
      email: r.email,
      replyTo: r.reply_to || '',
      signatureText: r.signature_text || '',
      signatureHtml: r.signature_html || '',
      signaturePosition: r.signature_position || 'below_quote',
      isDefault: Boolean(r.is_default),
    }));
  }

  listAllIdentitiesByAccount() {
    const map = {};
    for (const ident of this.listIdentities()) {
      if (!map[ident.accountId]) map[ident.accountId] = [];
      map[ident.accountId].push(ident);
    }
    return map;
  }

  replaceAccountIdentities(accountId, identities) {
    const acc = this.getAccount(accountId);
    if (!acc) return [];
    const list = Array.isArray(identities) && identities.length > 0
      ? identities
      : [{
          id: `id-${accountId}-default`,
          name: sanitizeSenderDisplayName(acc.displayName, acc.email),
          email: acc.email,
          isDefault: true,
        }];
    let hasDefault = list.some((it) => Boolean(it.isDefault));
    this.db.exec('BEGIN IMMEDIATE');
    try {
      this.db.prepare('DELETE FROM identities WHERE account_id = ?').run(accountId);
      const ins = this.db.prepare(
        `INSERT INTO identities (
          id, account_id, name, email, reply_to, signature_text, signature_html, signature_position, is_default
        ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)`,
      );
      list.forEach((it, idx) => {
        const isDef = it.isDefault || (!hasDefault && idx === 0);
        if (isDef) hasDefault = true;
        const email = String(it.email || acc.email);
        ins.run(
          String(it.id || `id-${accountId}-${idx}`),
          accountId,
          sanitizeSenderDisplayName(it.name, email),
          email,
          it.replyTo ? String(it.replyTo) : null,
          String(it.signatureText ?? ''),
          String(it.signatureHtml ?? ''),
          String(it.signaturePosition || 'below_quote'),
          isDef ? 1 : 0,
        );
      });
      this.db.exec('COMMIT');
    } catch (err) {
      this.db.exec('ROLLBACK');
      throw err;
    }
    return this.listIdentities(accountId);
  }

  listRemoteImageAllowlist(accountId = null) {
    const rows = accountId
      ? this.db
          .prepare('SELECT account_id, sender_address, allowed_at_ms FROM remote_image_allowlist WHERE account_id = ? ORDER BY sender_address ASC')
          .all(accountId)
      : this.db
          .prepare('SELECT account_id, sender_address, allowed_at_ms FROM remote_image_allowlist ORDER BY account_id ASC, sender_address ASC')
          .all();
    return rows.map((r) => ({
      accountId: r.account_id,
      senderAddress: r.sender_address,
      allowedAtMs: r.allowed_at_ms,
    }));
  }

  allowRemoteImageSender(accountId, senderAddress) {
    const acc = String(accountId || '').trim();
    const sender = String(senderAddress || '').trim().toLowerCase();
    if (!acc || !sender) return;
    this.db
      .prepare(
        `INSERT INTO remote_image_allowlist (account_id, sender_address, allowed_at_ms)
         VALUES (?, ?, ?)
         ON CONFLICT(account_id, sender_address) DO UPDATE SET allowed_at_ms = excluded.allowed_at_ms`,
      )
      .run(acc, sender, Date.now());
  }

  removeRemoteImageSender(accountId, senderAddress) {
    const acc = String(accountId || '').trim();
    const sender = String(senderAddress || '').trim().toLowerCase();
    if (!acc || !sender) return;
    this.db
      .prepare('DELETE FROM remote_image_allowlist WHERE account_id = ? AND sender_address = ?')
      .run(acc, sender);
  }

  upsertFolder(folder) {
    const id = folder.id ?? `${folder.accountId}::${folder.path}`;
    const isInbox = folder.specialUse === 'inbox' || folder.path.toUpperCase() === 'INBOX';
    const parsedUidNext = folder.uidNext == null ? 0 : Number(folder.uidNext);
    const hasExplicitUidNext = Number.isFinite(parsedUidNext) && parsedUidNext > 0;
    const uidNextForInsert = hasExplicitUidNext ? parsedUidNext : 1;
    const uidNextForUpdate = hasExplicitUidNext ? parsedUidNext : 0;
    this.db
      .prepare(
        `INSERT INTO folders (
          id, account_id, path, delimiter, special_use, uid_validity, uid_next,
          highest_modseq, sync_enabled, push_enabled, notify_enabled, in_top_group,
          visible, unread_count, total_count
        ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
        ON CONFLICT(account_id, path) DO UPDATE SET
          delimiter = excluded.delimiter,
          special_use = COALESCE(excluded.special_use, folders.special_use),
          uid_validity = CASE WHEN excluded.uid_validity > 0 THEN excluded.uid_validity ELSE folders.uid_validity END,
          uid_next = CASE WHEN ? > 0 THEN ? ELSE folders.uid_next END,
          highest_modseq = CASE WHEN excluded.highest_modseq != '0' THEN excluded.highest_modseq ELSE folders.highest_modseq END`,
      )
      .run(
        id,
        folder.accountId,
        folder.path,
        folder.delimiter ?? '/',
        folder.specialUse ?? (isInbox ? 'inbox' : null),
        folder.uidValidity ?? 0,
        uidNextForInsert,
        String(folder.highestModseq ?? '0'),
        folder.syncEnabled === false ? 0 : 1,
        folder.pushEnabled != null ? (folder.pushEnabled ? 1 : 0) : isInbox ? 1 : 0,
        folder.notifyEnabled != null ? (folder.notifyEnabled ? 1 : 0) : isInbox ? 1 : 0,
        isInbox ? 1 : 0,
        1,
        folder.unreadCount ?? 0,
        folder.totalCount ?? 0,
        uidNextForUpdate,
        uidNextForUpdate,
      );
    return this.getFolderByPath(folder.accountId, folder.path);
  }

  getFolderByPath(accountId, folderPath) {
    return (
      this.db
        .prepare('SELECT * FROM folders WHERE account_id = ? AND path = ?')
        .get(accountId, folderPath) ?? null
    );
  }

  getFolderBySpecialUse(accountId, specialUse) {
    return (
      this.db
        .prepare('SELECT * FROM folders WHERE account_id = ? AND special_use = ? LIMIT 1')
        .get(accountId, specialUse) ?? null
    );
  }

  listFolders(accountId = null) {
    const rows = accountId
      ? this.db.prepare('SELECT * FROM folders WHERE account_id = ? ORDER BY in_top_group DESC, path ASC').all(accountId)
      : this.db.prepare('SELECT * FROM folders ORDER BY account_id ASC, in_top_group DESC, path ASC').all();
    const draftCounts = new Map();
    const draftCountRows = accountId
      ? this.db.prepare('SELECT account_id, COUNT(*) AS c FROM drafts WHERE account_id = ? GROUP BY account_id').all(accountId)
      : this.db.prepare('SELECT account_id, COUNT(*) AS c FROM drafts GROUP BY account_id').all();
    for (const r of draftCountRows) {
      draftCounts.set(r.account_id, Number(r.c));
    }
    return rows.map((r) => ({
      id: r.id,
      accountId: r.account_id,
      path: r.path,
      delimiter: r.delimiter,
      specialUse: r.special_use,
      uidValidity: Number(r.uid_validity),
      uidNext: Number(r.uid_next),
      highestModseq: r.highest_modseq,
      syncEnabled: Boolean(r.sync_enabled),
      pushEnabled: Boolean(r.push_enabled),
      notifyEnabled: Boolean(r.notify_enabled),
      unreadCount: Number(r.unread_count),
      totalCount: Number(r.total_count) + (r.special_use === 'drafts' ? (draftCounts.get(r.account_id) ?? 0) : 0),
    }));
  }

  updateFolderSyncCursor(folderId, { uidValidity, uidNext, highestModseq }) {
    this.db
      .prepare('UPDATE folders SET uid_validity = ?, uid_next = ?, highest_modseq = ? WHERE id = ?')
      .run(uidValidity, uidNext, String(highestModseq ?? '0'), folderId);
  }

  recomputeFolderCounts(folderId) {
    const total = this.db.prepare('SELECT COUNT(*) AS c FROM messages WHERE folder_id = ?').get(folderId)?.c ?? 0;
    const unread = this.db
      .prepare(`SELECT COUNT(*) AS c FROM messages WHERE folder_id = ? AND flags_json NOT LIKE '%"\\\\Seen"%'`)
      .get(folderId)?.c ?? 0;
    this.db
      .prepare('UPDATE folders SET total_count = ?, unread_count = ? WHERE id = ?')
      .run(total, unread, folderId);
  }

  /**
   * Invalidates all cached messages in a folder when UIDVALIDITY changes.
   */
  purgeFolderMessages(folderId) {
    const ids = this.db.prepare('SELECT id FROM messages WHERE folder_id = ?').all(folderId);
    const delFts = this.db.prepare('DELETE FROM messages_fts WHERE message_pk = ?');
    for (const row of ids) {
      delFts.run(row.id);
    }
    this.db.prepare('DELETE FROM messages WHERE folder_id = ?').run(folderId);
    this.recomputeFolderCounts(folderId);
    return ids.length;
  }

  /**
   * Atomically purges expunged UIDs from `messages`, `message_bodies` (CASCADE),
   * `attachments` (CASCADE), and `messages_fts`.
   */
  purgeExpungedUids(folderId, expungedUids) {
    if (!expungedUids || expungedUids.length === 0) return 0;
    const sel = this.db.prepare('SELECT id FROM messages WHERE folder_id = ? AND uid = ?');
    const delFts = this.db.prepare('DELETE FROM messages_fts WHERE message_pk = ?');
    const delMsg = this.db.prepare('DELETE FROM messages WHERE id = ?');
    let removed = 0;
    this.db.exec('BEGIN');
    try {
      for (const uid of expungedUids) {
        const row = sel.get(folderId, uid);
        if (row) {
          delFts.run(row.id);
          delMsg.run(row.id);
          removed += 1;
        }
      }
      this.recomputeFolderCounts(folderId);
      this.db.exec('COMMIT');
    } catch (err) {
      this.db.exec('ROLLBACK');
      throw err;
    }
    return removed;
  }

  listFolderCachedUids(folderId) {
    return this.db
      .prepare('SELECT uid FROM messages WHERE folder_id = ? AND uid > 0 ORDER BY uid ASC')
      .all(folderId)
      .map((r) => Number(r.uid));
  }

  nextLocalTempUid(folderId) {
    const row = this.db
      .prepare('SELECT MIN(uid) AS min_uid FROM messages WHERE folder_id = ?')
      .get(folderId);
    const min = row?.min_uid != null ? Number(row.min_uid) : 0;
    return Math.min(0, min) - 1;
  }

  upsertMessage(msg, body = null, attachments = []) {
    const fromText = [msg.from?.name, msg.from?.address].filter(Boolean).join(' ');
    const toText = (msg.to ?? []).map((a) => [a.name, a.address].filter(Boolean).join(' ')).join(', ');
    const attNames = (attachments ?? []).map((a) => a.filename).join(' ');

    this.db.exec('BEGIN');
    try {
      const existing = this.db
        .prepare('SELECT id, occurrence_id FROM messages WHERE folder_id = ? AND uid = ?')
        .get(msg.folderId, msg.uid);
      const inserted = !existing;
      this.db
        .prepare(
          `INSERT INTO messages (
            id, occurrence_id, account_id, folder_id, uid, modseq, message_id,
            in_reply_to, references_json, thread_id, gm_msgid, gm_thrid,
            subject, from_json, to_json, cc_json, bcc_json, date_ms, arrival_ms,
            snippet, flags_json, labels_json, has_attachments, size_bytes,
            body_fetched, list_unsubscribe_json
          ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
          ON CONFLICT(folder_id, uid) DO UPDATE SET
            modseq = excluded.modseq,
            flags_json = excluded.flags_json,
            labels_json = CASE WHEN excluded.labels_json != '[]' THEN excluded.labels_json ELSE messages.labels_json END,
            snippet = CASE WHEN excluded.snippet != '' THEN excluded.snippet ELSE messages.snippet END,
            body_fetched = MAX(messages.body_fetched, excluded.body_fetched)`,
        )
        .run(
          msg.id,
          msg.occurrenceId,
          msg.accountId,
          msg.folderId,
          msg.uid,
          String(msg.modseq ?? '0'),
          msg.messageId ?? '',
          msg.inReplyTo ?? null,
          JSON.stringify(msg.references ?? []),
          msg.threadId,
          msg.gmMsgid ?? null,
          msg.gmThrid ?? null,
          msg.subject ?? '',
          JSON.stringify(msg.from ?? {}),
          JSON.stringify(msg.to ?? []),
          JSON.stringify(msg.cc ?? []),
          JSON.stringify(msg.bcc ?? []),
          msg.dateMs ?? Date.now(),
          msg.arrivalMs ?? Date.now(),
          msg.snippet ?? '',
          JSON.stringify(msg.flags ?? []),
          JSON.stringify(filterUserLabels(msg.labels ?? [])),
          msg.hasAttachments ? 1 : 0,
          msg.sizeBytes ?? 0,
          body ? 1 : 0,
          JSON.stringify(msg.listUnsubscribe ?? {}),
        );

      const stored = existing ?? { id: msg.id, occurrence_id: msg.occurrenceId };
      const pk = stored.id;
      const storedOccurrenceId = stored.occurrence_id;

      if (body) {
        this.db
          .prepare(
            `INSERT OR REPLACE INTO message_bodies (message_id, text_body, html_body, raw_headers, fetched_at_ms)
             VALUES (?, ?, ?, ?, ?)`,
          )
          .run(pk, body.textBody ?? '', body.htmlBody ?? '', body.rawHeaders ?? '', Date.now());
      }

      if (attachments && attachments.length > 0) {
        this.db.prepare('DELETE FROM attachments WHERE message_id = ?').run(pk);
        const insAtt = this.db.prepare(
          `INSERT INTO attachments (id, message_id, part_id, filename, content_type, size_bytes, sha256, content_id, is_inline, local_blob_path)
           VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)`,
        );
        for (let idx = 0; idx < attachments.length; idx += 1) {
          const att = attachments[idx];
          insAtt.run(
            att.id ?? `${pk}-att-${idx + 1}`,
            pk,
            att.partId ?? String(idx + 1),
            att.filename ?? 'attachment',
            att.contentType ?? 'application/octet-stream',
            att.sizeBytes ?? 0,
            att.sha256 ?? '',
            att.contentId ?? null,
            att.isInline ? 1 : 0,
            att.localBlobPath ?? null,
          );
        }
      }

      this.db.prepare('DELETE FROM messages_fts WHERE message_pk = ?').run(pk);
      this.db
        .prepare(
          `INSERT INTO messages_fts (message_pk, subject, from_text, to_text, snippet, text_body, attachment_names)
           VALUES (?, ?, ?, ?, ?, ?, ?)`,
        )
        .run(
          pk,
          msg.subject ?? '',
          fromText,
          toText,
          msg.snippet ?? '',
          body?.textBody ?? '',
          attNames,
        );

      this.recomputeFolderCounts(msg.folderId);
      this.db.exec('COMMIT');
      return { id: pk, occurrenceId: storedOccurrenceId, inserted };
    } catch (err) {
      this.db.exec('ROLLBACK');
      throw err;
    }
  }

  updateMessageFlags(messageId, flags) {
    const row = this.db.prepare('SELECT folder_id FROM messages WHERE id = ?').get(messageId);
    if (!row) return false;
    this.db.prepare('UPDATE messages SET flags_json = ? WHERE id = ?').run(JSON.stringify(flags), messageId);
    this.recomputeFolderCounts(row.folder_id);
    return true;
  }

  updateMessageLabels(messageId, labels) {
    this.db.prepare('UPDATE messages SET labels_json = ? WHERE id = ?').run(JSON.stringify(filterUserLabels(labels)), messageId);
  }

  getMessageById(id) {
    const row = this.db
      .prepare(
        `SELECT m.*, f.path AS folder_path, f.special_use AS folder_special_use
         FROM messages m JOIN folders f ON f.id = m.folder_id
         WHERE m.id = ?`,
      )
      .get(id);
    return row ? this.#hydrateMessage(row) : null;
  }

  getMessageByOccurrenceId(occurrenceId) {
    const row = this.db
      .prepare(
        `SELECT m.*, f.path AS folder_path, f.special_use AS folder_special_use
         FROM messages m JOIN folders f ON f.id = m.folder_id
         WHERE m.occurrence_id = ?`,
      )
      .get(occurrenceId);
    return row ? this.#hydrateMessage(row) : null;
  }

  getThreadMessages(threadId, accountId = null) {
    const rows = accountId
      ? this.db
          .prepare(
            `SELECT m.*, f.path AS folder_path, f.special_use AS folder_special_use
             FROM messages m JOIN folders f ON f.id = m.folder_id
             WHERE m.thread_id = ? AND m.account_id = ? ORDER BY m.date_ms ASC`,
          )
          .all(threadId, accountId)
      : this.db
          .prepare(
            `SELECT m.*, f.path AS folder_path, f.special_use AS folder_special_use
             FROM messages m JOIN folders f ON f.id = m.folder_id
             WHERE m.thread_id = ? ORDER BY m.date_ms ASC`,
          )
          .all(threadId);
    return this.#oncePerMessage(rows).map((r) => this.#hydrateMessage(r));
  }

  #oncePerMessage(rows) {
    // Gmail exposes one RFC 5322 message in multiple IMAP folders (e.g. INBOX, Sent Mail,
    // All Mail). Deduplicate by (account_id, message_id) so a single email does not render
    // as 2-3 identical stacked cards in thread view, preferring INBOX over Sent/All Mail.
    const folderRank = (row) => {
      const su = String(row.folder_special_use ?? '').toLowerCase();
      const fp = String(row.folder_path ?? '').toUpperCase();
      if (su === 'inbox' || fp === 'INBOX') return 0;
      if (su === 'sent') return 2;
      if (su === 'all') return 3;
      if (su === 'trash' || su === 'spam') return 4;
      return 1;
    };
    const deduped = [];
    const byKey = new Map();
    for (const row of rows) {
      const mid = typeof row.message_id === 'string' ? row.message_id.trim() : '';
      if (!mid) {
        deduped.push(row);
        continue;
      }
      const key = `${row.account_id}::${mid}`;
      const existingIdx = byKey.get(key);
      if (existingIdx === undefined) {
        byKey.set(key, deduped.length);
        deduped.push(row);
      } else if (folderRank(row) < folderRank(deduped[existingIdx])) {
        deduped[existingIdx] = row;
      }
    }
    return deduped;
  }

  getMessageBody(messageId) {
    return this.db.prepare('SELECT * FROM message_bodies WHERE message_id = ?').get(messageId) ?? null;
  }

  /** The files a draft or a mail that is not sent yet still needs. */
  stagedPartIdsInUse() {
    const kept = [
      ...this.db.prepare('SELECT parts_json AS json FROM drafts').all(),
      // Undo can still bring these back, with their files.
      ...this.db.prepare("SELECT json_extract(draft_json, '$.parts_json') AS json FROM discarded_drafts").all(),
      ...this.db.prepare("SELECT json_extract(snapshot_json, '$.parts') AS json FROM outbox WHERE status NOT IN ('sent', 'drafted')").all(),
    ];
    return new Set(kept.flatMap(({ json }) => JSON.parse(json || '[]').map((part) => part.id)));
  }

  getMessageAttachments(messageId) {
    return this.db
      .prepare('SELECT * FROM attachments WHERE message_id = ? ORDER BY id ASC')
      .all(messageId)
      .map((a) => ({
        id: a.id,
        partId: a.part_id,
        filename: a.filename,
        contentType: a.content_type,
        sizeBytes: Number(a.size_bytes),
        sha256: a.sha256,
        contentId: a.content_id,
        isInline: Boolean(a.is_inline),
        localBlobPath: a.local_blob_path,
      }));
  }

  searchMessages(filters = {}) {
    const where = [];
    const params = [];
    let joinFts = false;

    if (filters.query && filters.query.trim().length > 0) {
      joinFts = true;
      const sanitized = filters.query
        .trim()
        .replace(/["*^():]/g, ' ')
        .split(/\s+/)
        .filter(Boolean)
        .map((t) => `"${t}"*`)
        .join(' AND ');
      if (sanitized) {
        where.push('messages_fts MATCH ?');
        params.push(sanitized);
      }
    }
    if (filters.accountId) {
      where.push('m.account_id = ?');
      params.push(filters.accountId);
    }
    if (filters.folder) {
      where.push('(f.path = ? OR f.special_use = ?)');
      params.push(filters.folder, filters.folder.toLowerCase());
    }
    if (filters.everywhere) where.push("COALESCE(f.special_use, '') NOT IN ('trash', 'spam')");
    if (filters.from) {
      where.push('LOWER(m.from_json) LIKE ?');
      params.push(`%${filters.from.toLowerCase()}%`);
    }
    if (filters.to) {
      where.push('LOWER(m.to_json) LIKE ?');
      params.push(`%${filters.to.toLowerCase()}%`);
    }
    if (filters.unreadOnly) {
      where.push(`m.flags_json NOT LIKE '%"\\\\Seen"%'`);
    }
    if (filters.starredOnly) {
      where.push(`m.flags_json LIKE '%"\\\\Flagged"%'`);
    }
    if (filters.hasAttachment) {
      where.push('m.has_attachments = 1');
    }
    if (typeof filters.sinceMs === 'number') {
      where.push('m.date_ms >= ?');
      params.push(filters.sinceMs);
    }
    if (typeof filters.beforeMs === 'number') {
      where.push('m.date_ms <= ?');
      params.push(filters.beforeMs);
    }
    const limit = Math.min(Math.max(Number(filters.limit ?? 50), 1), 200);
    params.push(limit);

    const sql = `
      SELECT m.*, f.path AS folder_path, f.special_use AS folder_special_use
      FROM messages m
      JOIN folders f ON f.id = m.folder_id
      ${joinFts ? 'JOIN messages_fts ON messages_fts.message_pk = m.id' : ''}
      ${where.length ? `WHERE ${where.join(' AND ')}` : ''}
      ORDER BY m.date_ms DESC, m.id
      LIMIT ? OFFSET ?
    `;
    const page = this.db.prepare(sql);
    let rows = page.all(...params, 0);
    if (filters.everywhere) {
      // The limit counts mails, not their copies in several folders.
      let mails = this.#oncePerMessage(rows);
      for (let more = rows; more.length === limit && mails.length < limit; mails = this.#oncePerMessage(rows)) {
        more = page.all(...params, rows.length);
        rows = rows.concat(more);
      }
      rows = mails.slice(0, limit);
    }
    return rows.map((r) => this.#hydrateMessage(r));
  }

  #hydrateMessage(r) {
    const flags = JSON.parse(r.flags_json || '[]');
    return {
      id: r.id,
      occurrenceId: r.occurrence_id,
      accountId: r.account_id,
      folderId: r.folder_id,
      folder: r.folder_path,
      folderSpecialUse: r.folder_special_use,
      uid: Number(r.uid),
      modseq: r.modseq,
      messageId: r.message_id,
      inReplyTo: r.in_reply_to,
      references: JSON.parse(r.references_json || '[]'),
      threadId: r.thread_id,
      subject: r.subject,
      from: JSON.parse(r.from_json || '{}'),
      to: JSON.parse(r.to_json || '[]'),
      cc: JSON.parse(r.cc_json || '[]'),
      bcc: JSON.parse(r.bcc_json || '[]'),
      dateMs: Number(r.date_ms),
      arrivalMs: Number(r.arrival_ms),
      snippet: r.snippet,
      flags,
      unread: !flags.includes('\\Seen'),
      starred: flags.includes('\\Flagged'),
      labels: filterUserLabels(JSON.parse(r.labels_json || '[]')),
      hasAttachments: Boolean(r.has_attachments),
      sizeBytes: Number(r.size_bytes),
      bodyFetched: Boolean(r.body_fetched),
      listUnsubscribe: JSON.parse(r.list_unsubscribe_json || '{}'),
    };
  }

  saveDraft(draft) {
    const existing = draft.id
      ? this.db.prepare('SELECT version FROM drafts WHERE id = ?').get(draft.id)
      : null;
    const version = existing ? Number(existing.version) + 1 : 1;
    const now = Date.now();
    this.db
      .prepare(
        `INSERT OR REPLACE INTO drafts (
          id, account_id, identity_id, version,
          remote_draft_binding_id, remote_mailbox, remote_uid, remote_uid_validity, envelope_json,
          hide_user_agent, hide_timezone, text_body, html_body, parts_json,
          message_digest, updated_at_ms
        ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)`,
      )
      .run(
        draft.id,
        draft.accountId,
        draft.identityId,
        version,
        draft.remoteDraftBindingId ?? null,
        draft.remoteMailbox ?? null,
        draft.remoteUid ?? null,
        draft.remoteUidValidity ?? null,
        JSON.stringify(draft.envelope),
        draft.hideUserAgent ? 1 : 0,
        draft.hideTimezone ? 1 : 0,
        draft.textBody ?? '',
        draft.htmlBody ?? null,
        JSON.stringify(draft.parts ?? []),
        draft.messageDigest,
        now,
      );
    return { ...draft, version, updatedAtMs: now };
  }

  setDraftRemoteTuple(draftId, draftVersion, { bindingId, mailbox, uid, uidValidity } = {}) {
    if (!bindingId || !mailbox || !uid || !uidValidity) {
      this.db
        .prepare(
          `UPDATE drafts SET remote_draft_binding_id = NULL, remote_mailbox = NULL,
             remote_uid = NULL, remote_uid_validity = NULL
           WHERE id = ? AND version = ?`,
        )
        .run(draftId, draftVersion);
      return false;
    }
    const res = this.db
      .prepare(
        `UPDATE drafts SET remote_draft_binding_id = ?, remote_mailbox = ?,
           remote_uid = ?, remote_uid_validity = ?
         WHERE id = ? AND version = ?`,
      )
      .run(String(bindingId), String(mailbox), Number(uid), Number(uidValidity), draftId, draftVersion);
    return Number(res?.changes ?? 0) > 0;
  }

  getDraft(draftId) {
    const r = this.db.prepare('SELECT * FROM drafts WHERE id = ?').get(draftId);
    if (!r) return null;
    const hasCompleteRemote =
      Boolean(r.remote_draft_binding_id) &&
      Boolean(r.remote_mailbox) &&
      r.remote_uid != null &&
      r.remote_uid_validity != null;
    return {
      id: r.id,
      accountId: r.account_id,
      identityId: r.identity_id,
      version: Number(r.version),
      remoteDraftBindingId: hasCompleteRemote ? r.remote_draft_binding_id : null,
      remoteMailbox: hasCompleteRemote ? r.remote_mailbox : null,
      remoteUid: hasCompleteRemote ? Number(r.remote_uid) : null,
      remoteUidValidity: hasCompleteRemote ? Number(r.remote_uid_validity) : null,
      envelope: JSON.parse(r.envelope_json),
      hideUserAgent: Boolean(r.hide_user_agent),
      hideTimezone: Boolean(r.hide_timezone),
      textBody: r.text_body,
      htmlBody: r.html_body,
      parts: JSON.parse(r.parts_json || '[]'),
      messageDigest: r.message_digest,
      updatedAtMs: Number(r.updated_at_ms),
    };
  }

  listDrafts(filters = {}) {
    const where = [];
    const params = [];
    if (filters.accountId) {
      where.push('account_id = ?');
      params.push(filters.accountId);
    }
    if (filters.sinceMs != null && Number.isFinite(Number(filters.sinceMs))) {
      where.push('updated_at_ms >= ?');
      params.push(Number(filters.sinceMs));
    }
    if (filters.beforeMs != null && Number.isFinite(Number(filters.beforeMs))) {
      where.push('updated_at_ms <= ?');
      params.push(Number(filters.beforeMs));
    }
    const whereSql = where.length ? `WHERE ${where.join(' AND ')}` : '';
    const limit = Math.min(Math.max(1, Number(filters.limit ?? 150)), 500);
    const q = String(filters.query ?? '').trim().toLowerCase();
    const toFilter = String(filters.to ?? '').trim().toLowerCase();
    const fromFilter = String(filters.from ?? '').trim().toLowerCase();
    const hasJsFilter = Boolean(filters.hasAttachment || toFilter || fromFilter || q);
    const rows = hasJsFilter
      ? this.db
          .prepare(`SELECT * FROM drafts ${whereSql} ORDER BY updated_at_ms DESC`)
          .iterate(...params)
      : this.db
          .prepare(`SELECT * FROM drafts ${whereSql} ORDER BY updated_at_ms DESC LIMIT ?`)
          .all(...params, limit);
    const results = [];
    for (const r of rows) {
      if (results.length >= limit) break;
      let envelope = {};
      try {
        envelope = JSON.parse(r.envelope_json || '{}');
      } catch {
        envelope = {};
      }
      let parts = [];
      try {
        parts = JSON.parse(r.parts_json || '[]');
      } catch {
        parts = [];
      }
      if (filters.hasAttachment && parts.length === 0) continue;
      if (toFilter && !(envelope.to ?? []).some((a) => String(a).toLowerCase().includes(toFilter))) continue;
      if (fromFilter && !String(envelope.from ?? '').toLowerCase().includes(fromFilter)) continue;
      if (q) {
        const hay = `${envelope.subject ?? ''} ${r.text_body ?? ''} ${(envelope.to ?? []).join(' ')} ${envelope.from ?? ''}`.toLowerCase();
        if (!hay.includes(q)) continue;
      }
      const hasCompleteRemote =
        Boolean(r.remote_draft_binding_id) &&
        Boolean(r.remote_mailbox) &&
        r.remote_uid != null &&
        r.remote_uid_validity != null;
      results.push({
        id: r.id,
        accountId: r.account_id,
        identityId: r.identity_id,
        version: Number(r.version),
        remoteDraftBindingId: hasCompleteRemote ? r.remote_draft_binding_id : null,
        remoteMailbox: hasCompleteRemote ? r.remote_mailbox : null,
        remoteUid: hasCompleteRemote ? Number(r.remote_uid) : null,
        remoteUidValidity: hasCompleteRemote ? Number(r.remote_uid_validity) : null,
        envelope,
        hideUserAgent: Boolean(r.hide_user_agent),
        hideTimezone: Boolean(r.hide_timezone),
        textBody: r.text_body ?? '',
        htmlBody: r.html_body ?? null,
        parts,
        messageDigest: r.message_digest,
        updatedAtMs: Number(r.updated_at_ms),
      });
    }
    return results;
  }

  #atOnce(work) {
    this.db.exec('BEGIN IMMEDIATE');
    try {
      const result = work();
      this.db.exec('COMMIT');
      return result;
    } catch (err) {
      this.db.exec('ROLLBACK');
      throw err;
    }
  }

  /** Takes a draft away but keeps it for DISCARDED_DRAFT_DAYS, so that `undoToken` can bring it back. */
  discardDraft(draftId, undoToken) {
    const row = draftId ? this.db.prepare('SELECT * FROM drafts WHERE id = ?').get(draftId) : null;
    if (!row) return false;
    this.#atOnce(() => {
      this.db
        .prepare(
          `INSERT OR REPLACE INTO discarded_drafts (id, account_id, undo_token, draft_json, discarded_at_ms)
           VALUES (?, ?, ?, ?, ?)`,
        )
        .run(row.id, row.account_id, undoToken, JSON.stringify(row), Date.now());
      this.db.prepare('DELETE FROM drafts WHERE id = ?').run(row.id);
    });
    this.#forgetOldDiscardedDrafts();
    return true;
  }

  /** Puts back what one undo token discarded. A draft that exists again under the same id stays as it is. */
  restoreDiscardedDrafts(undoToken) {
    const rows = this.db.prepare('SELECT id, draft_json FROM discarded_drafts WHERE undo_token = ?').all(undoToken);
    return rows.flatMap(({ id, draft_json }) => {
      const row = JSON.parse(draft_json);
      const columns = Object.keys(row);
      const { changes } = this.#atOnce(() => {
        this.db.prepare('DELETE FROM discarded_drafts WHERE id = ?').run(id);
        return this.db
          .prepare(`INSERT OR IGNORE INTO drafts (${columns.join(', ')}) VALUES (${columns.map(() => '?').join(', ')})`)
          .run(...Object.values(row));
      });
      return Number(changes) > 0 ? [id] : [];
    });
  }

  #forgetOldDiscardedDrafts() {
    this.db
      .prepare('DELETE FROM discarded_drafts WHERE discarded_at_ms < ?')
      .run(Date.now() - DISCARDED_DRAFT_DAYS * 86_400_000);
  }

  deleteDraftIfVersion(draftId, draftVersion) {
    if (!draftId || draftVersion == null) return false;
    const res = this.db
      .prepare('DELETE FROM drafts WHERE id = ? AND version = ?')
      .run(draftId, draftVersion);
    return Number(res?.changes ?? 0) > 0;
  }

  enqueueOutbox(entry) {
    const initialOutcomes = entry.recipientOutcomes ?? {};
    this.db
      .prepare(
        `INSERT INTO outbox (
          id, account_id, identity_id, vault_binding_id, draft_id, draft_version,
          remote_draft_mailbox, remote_draft_uid, remote_draft_uid_validity, remote_draft_binding_id,
          snapshot_json, message_digest, recipient_outcomes_json, send_after_ms, status,
          attempts, last_error_code, rfc822_message_id, created_at_ms
        ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)`,
      )
      .run(
        entry.id,
        entry.accountId,
        entry.identityId ?? '',
        entry.vaultBindingId ?? '',
        entry.draftId ?? null,
        entry.draftVersion ?? null,
        entry.remoteDraftMailbox ?? null,
        entry.remoteDraftUid ?? null,
        entry.remoteDraftUidValidity ?? null,
        entry.remoteDraftBindingId ?? null,
        JSON.stringify(entry.snapshot),
        entry.messageDigest,
        JSON.stringify(initialOutcomes),
        entry.sendAfterMs ?? 0,
        entry.status ?? 'queued',
        entry.attempts ?? 0,
        entry.lastErrorCode ?? null,
        entry.rfc822MessageId ?? null,
        entry.createdAtMs ?? Date.now(),
      );
    return this.getOutboxRow(entry.id);
  }

  getOutboxRow(id) {
    const r = this.db.prepare('SELECT * FROM outbox WHERE id = ?').get(id);
    return r ? this.#hydrateOutbox(r) : null;
  }

  listOutbox(statuses = null) {
    const rows = statuses
      ? this.db
          .prepare(`SELECT * FROM outbox WHERE status IN (${statuses.map(() => '?').join(',')}) ORDER BY created_at_ms ASC`)
          .all(...statuses)
      : this.db.prepare('SELECT * FROM outbox ORDER BY created_at_ms DESC LIMIT 100').all();
    return rows.map((r) => this.#hydrateOutbox(r));
  }

  settleFailedOutboxOf(draftId) {
    this.db.prepare("UPDATE outbox SET status = 'drafted' WHERE draft_id = ? AND status = 'failed'").run(draftId);
  }

  updateOutboxStatus(
    id,
    status,
    {
      lastErrorCode = null,
      rfc822MessageId = null,
      sendAfterMs = null,
      vaultBindingId = null,
      recipientOutcomes = null,
      acceptedRecipients = null,
      rejectedRecipients = null,
      incrementAttempts = false,
    } = {},
  ) {
    this.db
      .prepare(
        `UPDATE outbox SET
           status = ?,
           last_error_code = ?,
           rfc822_message_id = COALESCE(?, rfc822_message_id),
           send_after_ms = COALESCE(?, send_after_ms),
           vault_binding_id = COALESCE(?, vault_binding_id),
           recipient_outcomes_json = COALESCE(?, recipient_outcomes_json),
           accepted_recipients_json = COALESCE(?, accepted_recipients_json),
           rejected_recipients_json = COALESCE(?, rejected_recipients_json),
           attempts = attempts + ?
         WHERE id = ?`,
      )
      .run(
        status,
        lastErrorCode,
        rfc822MessageId,
        sendAfterMs,
        vaultBindingId,
        recipientOutcomes ? JSON.stringify(recipientOutcomes) : null,
        acceptedRecipients ? JSON.stringify(acceptedRecipients) : null,
        rejectedRecipients ? JSON.stringify(rejectedRecipients) : null,
        incrementAttempts ? 1 : 0,
        id,
      );
    return this.getOutboxRow(id);
  }

  #hydrateOutbox(r) {
    return {
      id: r.id,
      accountId: r.account_id,
      identityId: r.identity_id,
      vaultBindingId: r.vault_binding_id ?? '',
      draftId: r.draft_id ?? null,
      draftVersion: r.draft_version == null ? null : Number(r.draft_version),
      remoteDraftMailbox: r.remote_draft_mailbox ?? null,
      remoteDraftUid: r.remote_draft_uid == null ? null : Number(r.remote_draft_uid),
      remoteDraftUidValidity: r.remote_draft_uid_validity == null ? null : Number(r.remote_draft_uid_validity),
      remoteDraftBindingId: r.remote_draft_binding_id ?? null,
      snapshot: JSON.parse(r.snapshot_json),
      messageDigest: r.message_digest,
      recipientOutcomes: JSON.parse(r.recipient_outcomes_json || '{}'),
      acceptedRecipients: JSON.parse(r.accepted_recipients_json || '[]'),
      rejectedRecipients: JSON.parse(r.rejected_recipients_json || '[]'),
      sendAfterMs: Number(r.send_after_ms),
      status: r.status,
      attempts: Number(r.attempts),
      lastErrorCode: r.last_error_code,
      rfc822MessageId: r.rfc822_message_id,
      createdAtMs: Number(r.created_at_ms),
    };
  }

  recordPendingOp({ id, accountId, opType, payload, inverse = {}, undoToken = null }) {
    this.db
      .prepare(
        `INSERT INTO pending_ops (id, account_id, op_type, payload_json, inverse_json, undo_token, status, created_at_ms)
         VALUES (?, ?, ?, ?, ?, ?, 'pending', ?)`,
      )
      .run(id, accountId, opType, JSON.stringify(payload), JSON.stringify(inverse), undoToken, Date.now());
  }

  listPendingOps(accountId = null) {
    const rows = accountId
      ? this.db
          .prepare("SELECT * FROM pending_ops WHERE account_id = ? AND status = 'pending' ORDER BY created_at_ms ASC")
          .all(accountId)
      : this.db
          .prepare("SELECT * FROM pending_ops WHERE status = 'pending' ORDER BY created_at_ms ASC")
          .all();
    return rows.map((r) => ({
      id: r.id,
      accountId: r.account_id,
      opType: r.op_type,
      payload: JSON.parse(r.payload_json),
      inverse: JSON.parse(r.inverse_json),
      undoToken: r.undo_token,
      status: r.status,
      createdAtMs: Number(r.created_at_ms),
    }));
  }

  claimOutboxRowForSend(
    id,
    { allowedStatuses = ['queued'], rfc822MessageId = null, recipientOutcomes = null, vaultBindingId = null } = {},
  ) {
    const placeholders = allowedStatuses.map(() => '?').join(',');
    const sets = ["status = 'sending'", 'attempts = attempts + 1'];
    const params = [];
    if (rfc822MessageId !== null) {
      sets.push('rfc822_message_id = ?');
      params.push(rfc822MessageId);
    }
    if (recipientOutcomes !== null) {
      sets.push('recipient_outcomes_json = ?');
      params.push(JSON.stringify(recipientOutcomes));
    }
    if (vaultBindingId !== null) {
      sets.push('vault_binding_id = ?', 'last_error_code = NULL');
      params.push(vaultBindingId);
    }
    params.push(id, ...allowedStatuses);
    const res = this.db
      .prepare(`UPDATE outbox SET ${sets.join(', ')} WHERE id = ? AND status IN (${placeholders})`)
      .run(...params);
    return Number(res.changes ?? 0) === 1;
  }

  getPendingOpByUndoToken(undoToken) {
    const r = this.db.prepare('SELECT * FROM pending_ops WHERE undo_token = ?').get(undoToken);
    if (!r) return null;
    return {
      id: r.id,
      accountId: r.account_id,
      opType: r.op_type,
      payload: JSON.parse(r.payload_json),
      inverse: JSON.parse(r.inverse_json),
      undoToken: r.undo_token,
      status: r.status,
    };
  }

  listPendingOpsByUndoToken(undoToken) {
    return this.db
      .prepare('SELECT * FROM pending_ops WHERE undo_token = ? ORDER BY created_at_ms ASC')
      .all(undoToken)
      .map((r) => ({
        id: r.id,
        accountId: r.account_id,
        opType: r.op_type,
        payload: JSON.parse(r.payload_json),
        inverse: JSON.parse(r.inverse_json),
        undoToken: r.undo_token,
        status: r.status,
      }));
  }

  getPendingOp(id) {
    const r = this.db.prepare('SELECT * FROM pending_ops WHERE id = ?').get(id);
    if (!r) return null;
    return {
      id: r.id,
      accountId: r.account_id,
      opType: r.op_type,
      payload: JSON.parse(r.payload_json),
      inverse: JSON.parse(r.inverse_json),
      undoToken: r.undo_token,
      status: r.status,
      createdAtMs: Number(r.created_at_ms),
    };
  }

  claimPendingOpForRun(id) {
    const res = this.db
      .prepare("UPDATE pending_ops SET status = 'running' WHERE id = ? AND status = 'pending'")
      .run(id);
    return Number(res.changes ?? 0) === 1;
  }

  requeueRunningPendingOp(id) {
    this.db
      .prepare("UPDATE pending_ops SET status = 'pending' WHERE id = ? AND status = 'running'")
      .run(id);
  }

  markPendingOpUndoRequested(id) {
    const res = this.db
      .prepare("UPDATE pending_ops SET status = 'undo_requested' WHERE id = ? AND status = 'running'")
      .run(id);
    return Number(res.changes ?? 0) === 1;
  }

  cancelPendingOp(id) {
    const res = this.db
      .prepare("UPDATE pending_ops SET status = 'cancelled' WHERE id = ? AND status = 'pending'")
      .run(id);
    return Number(res.changes ?? 0) === 1;
  }

  markPendingOpUndone(id) {
    const res = this.db
      .prepare("UPDATE pending_ops SET status = 'undone' WHERE id = ? AND status = 'done'")
      .run(id);
    return Number(res.changes ?? 0) === 1;
  }

  cancelPendingOpAny(id) {
    const res = this.db
      .prepare("UPDATE pending_ops SET status = 'cancelled' WHERE id = ? AND status IN ('pending', 'running', 'undo_requested')")
      .run(id);
    return Number(res.changes ?? 0) === 1;
  }

  restoreLocalOpInverse(op) {
    if (!op?.inverse) return;
    if (op.inverse.opType === 'move') {
      const touched = new Set();
      this.db.exec('BEGIN IMMEDIATE');
      try {
        for (const item of op.inverse.items ?? []) {
          const cur = this.getMessageById(item.messageId);
          if (!cur) continue;
          if (Number(cur.uid) <= 0 || cur.folderId === op.inverse.targetFolderId) {
            this.db
              .prepare('UPDATE messages SET folder_id = ?, uid = ? WHERE id = ?')
              .run(item.sourceFolderId, item.sourceUid, item.messageId);
            touched.add(item.sourceFolderId);
            if (op.inverse.targetFolderId) touched.add(op.inverse.targetFolderId);
          }
        }
        for (const fid of touched) this.recomputeFolderCounts(fid);
        this.db.exec('COMMIT');
      } catch (err) {
        this.db.exec('ROLLBACK');
        throw err;
      }
    } else if (op.inverse.opType === 'restore_flags') {
      for (const item of op.inverse.items ?? []) {
        this.updateMessageFlags(item.messageId, item.flags ?? []);
      }
    } else if (op.inverse.opType === 'restore_labels') {
      for (const item of op.inverse.items ?? []) {
        this.updateMessageLabels(item.messageId, item.labels ?? []);
      }
    }
  }

  recoverInterruptedPendingOps() {
    const requeued = Number(
      this.db.prepare("UPDATE pending_ops SET status = 'pending' WHERE status = 'running'").run().changes ?? 0,
    );
    const interruptedUndos = this.db
      .prepare("SELECT * FROM pending_ops WHERE status = 'undo_requested' ORDER BY created_at_ms ASC")
      .all()
      .map((r) => ({
        id: r.id,
        accountId: r.account_id,
        opType: r.op_type,
        payload: JSON.parse(r.payload_json),
        inverse: JSON.parse(r.inverse_json),
        undoToken: r.undo_token,
        status: r.status,
      }));
    for (const op of interruptedUndos) {
      this.restoreLocalOpInverse(op);
      this.cancelPendingOpAny(op.id);
    }
    return { requeued, restoredUndos: interruptedUndos.length };
  }

  updatePendingOpInverse(id, inverse) {
    this.db.prepare('UPDATE pending_ops SET inverse_json = ? WHERE id = ?').run(JSON.stringify(inverse), id);
  }

  requeuePendingOpWithPayload(id, payload) {
    this.db
      .prepare(
        "UPDATE pending_ops SET payload_json = ?, status = 'pending' WHERE id = ? AND status = 'running'",
      )
      .run(JSON.stringify(payload), id);
  }

  markPendingOpUndoCompleted(id) {
    this.db
      .prepare("UPDATE pending_ops SET status = 'undone' WHERE id = ? AND status = 'undo_requested'")
      .run(id);
  }

  markPendingOpDone(id) {
    this.db
      .prepare("UPDATE pending_ops SET status = 'done' WHERE id = ? AND status IN ('pending', 'running', 'undo_requested')")
      .run(id);
  }

  markPendingOpStale(id, reason = 'stale_uid_validity') {
    this.db.prepare('UPDATE pending_ops SET status = ? WHERE id = ?').run(reason, id);
  }
}
