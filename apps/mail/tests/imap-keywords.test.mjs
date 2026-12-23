import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { describe, it } from 'node:test';
import { DatabaseSync } from 'node:sqlite';
import { MailDatabase } from '../runtime/db.mjs';
import { MailActions } from '../runtime/actions.mjs';
import { MailSyncEngine } from '../runtime/sync-engine.mjs';
import { createMessageListView } from '../ui/components/message-list.mjs';

function makeTempDir(prefix) {
  return fs.mkdtempSync(path.join(os.tmpdir(), prefix));
}

function makeFakeElement(tag) {
  const classes = new Set();
  const children = [];
  const attrs = new Map();
  const listeners = new Map();
  const el = {
    tagName: tag.toUpperCase(),
    _text: '',
    children,
    dataset: {},
    style: {},
    classList: {
      add(...names) { for (const n of names) classes.add(n); },
      remove(...names) { for (const n of names) classes.delete(n); },
      toggle(n, force) {
        const next = force === undefined ? !classes.has(n) : Boolean(force);
        if (next) classes.add(n); else classes.delete(n);
      },
      contains(n) { return classes.has(n); },
    },
    set className(v) {
      classes.clear();
      for (const part of String(v || '').split(/\s+/).filter(Boolean)) classes.add(part);
    },
    get className() { return [...classes].join(' '); },
    set textContent(v) { this._text = String(v ?? ''); },
    get textContent() {
      if (children.length === 0) return this._text;
      return this._text + children.map((c) => c.textContent).join('');
    },
    setAttribute(k, v) { attrs.set(k, String(v)); },
    getAttribute(k) { return attrs.get(k) ?? null; },
    append(...nodes) {
      for (const n of nodes) {
        if (n) children.push(typeof n === 'string' ? { textContent: n, children: [], classList: { contains: () => false } } : n);
      }
    },
    replaceChildren(...nodes) {
      children.length = 0;
      this.append(...nodes);
    },
    addEventListener(evt, fn) {
      listeners.set(evt, fn);
    },
    querySelectorAll(selector) {
      const cls = selector.startsWith('.') ? selector.slice(1) : null;
      const out = [];
      const visit = (node) => {
        for (const ch of node.children ?? []) {
          if (cls && ch.classList?.contains(cls)) out.push(ch);
          visit(ch);
        }
      };
      visit(el);
      return out;
    },
  };
  return el;
}

describe('Row 1458: filter internal/non-user IMAP keywords from Mail labels and chips', () => {
  it('sync-engine filters $msa$delivery and other internal IMAP flags while keeping user labels', async () => {
    const dir = makeTempDir('mail-r1458-sync-');
    const db = new MailDatabase(dir);
    try {
      db.upsertAccount({
        id: 'acc-1',
        email: 'user@example.test',
        displayName: 'User',
        vaultAccountLabel: 'acc-1',
        vaultBindingId: 'bind-1',
        imap: { host: 'imap.example.test', port: 993, tls: true, starttls: false },
        smtp: { host: 'smtp.example.test', port: 465, tls: true, starttls: false },
      });
      const folder = db.upsertFolder({
        accountId: 'acc-1',
        path: 'INBOX',
        specialUse: 'inbox',
        uidValidity: 42,
      });
      const rawMime = [
        'From: Alice <alice@example.test>',
        'To: user@example.test',
        'Subject: Delivery test',
        'Message-ID: <r1458-1@example.test>',
        'Date: Sun, 20 Dec 2026 12:00:00 +0000',
        '',
        'Hello world.',
      ].join('\r\n');
      const rawMime2 = [
        'From: Bob <bob@example.test>',
        'To: user@example.test',
        'Subject: Work update',
        'Message-ID: <r1458-2@example.test>',
        'Date: Sun, 20 Dec 2026 12:05:00 +0000',
        '',
        'See attached.',
      ].join('\r\n');

      const fakeClient = {
        mailbox: { uidValidity: 42n, highestModseq: 10n },
        async getMailboxLock() { return { release() {} }; },
        async search() { return [1, 2]; },
        async *fetch() {
          yield {
            uid: 1,
            flags: new Set(['\\Seen', '$msa$delivery', '$Forwarded', '$MDNSent', 'NonJunk']),
            labels: new Set(['$msa$delivery', '$Important']),
            size: rawMime.length,
            modseq: 10n,
            source: Buffer.from(rawMime),
          };
          yield {
            uid: 2,
            flags: new Set(['\\Flagged', '$msa$delivery', 'Work', 'Receipts']),
            labels: new Set(['$msa$delivery', 'Work']),
            size: rawMime2.length,
            modseq: 11n,
            source: Buffer.from(rawMime2),
          };
        },
      };

      const engine = new MailSyncEngine({ db, logger: { info() {}, warn() {}, error() {} } });
      await engine.syncFolder(db.getAccount('acc-1'), folder, fakeClient);

      const actions = new MailActions({ db, syncEngine: engine });
      const listed = actions.mailSearch({ accountId: 'acc-1', folder: 'INBOX' });
      const msg1 = listed.messages.find((m) => m.subject === 'Delivery test');
      const msg2 = listed.messages.find((m) => m.subject === 'Work update');
      assert.ok(msg1, 'first synced message exists');
      assert.ok(msg2, 'second synced message exists');
      assert.deepEqual(msg1.labels, [], 'internal IMAP flags like $msa$delivery must not appear in labels');
      assert.deepEqual(msg2.labels, ['Work', 'Receipts'], 'real user labels stay while $msa$delivery is filtered');
      assert.ok(db.getMessageById(msg1.id).flags.includes('$msa$delivery'), 'raw IMAP flags_json remains intact for protocol fidelity');
    } finally {
      db.close();
      fs.rmSync(dir, { recursive: true, force: true });
    }
  });

  it('startup migration strips pre-existing $msa$delivery labels from SQLite messages', () => {
    const dir = makeTempDir('mail-r1458-mig-');
    const dbPath = path.join(dir, 'mail.db');
    let db = new MailDatabase(dir);
    db.upsertAccount({
      id: 'acc-1',
      email: 'user@example.test',
      displayName: 'User',
      vaultAccountLabel: 'acc-1',
      imap: { host: 'imap.example.test', port: 993, tls: true, starttls: false },
      smtp: { host: 'smtp.example.test', port: 465, tls: true, starttls: false },
    });
    const inbox = db.upsertFolder({
      accountId: 'acc-1',
      path: 'INBOX',
      specialUse: 'inbox',
      uidValidity: 1,
    });
    db.upsertMessage({
      id: 'msg-legacy',
      occurrenceId: 'occ-1',
      accountId: 'acc-1',
      folderId: inbox.id,
      uid: 10,
      threadId: 'thr-legacy',
      subject: 'Legacy row',
      from: { name: 'Alice', address: 'alice@example.test' },
      to: [],
      cc: [],
      bcc: [],
      dateMs: 1700000000000,
      arrivalMs: 1700000000000,
      snippet: 'hi',
      flags: ['\\Seen', '$msa$delivery'],
      labels: ['Work'],
    });
    db.close();

    // Simulate pre-fix database row containing raw internal IMAP keywords.
    const raw = new DatabaseSync(dbPath);
    raw.prepare("UPDATE messages SET labels_json = ? WHERE id = 'msg-legacy'")
      .run(JSON.stringify(['$msa$delivery', '$Junk', 'NonJunk', 'Work', 'Draft']));
    raw.close();

    db = new MailDatabase(dir);
    try {
      const hydrated = db.getMessageById('msg-legacy');
      assert.deepEqual(hydrated.labels, ['Work', 'Draft']);
    } finally {
      db.close();
      fs.rmSync(dir, { recursive: true, force: true });
    }
  });

  it('message-list UI omits internal IMAP keyword chips even if passed raw labels', () => {
    const prevDocument = globalThis.document;
    globalThis.document = {
      createElement: (tag) => makeFakeElement(tag),
      addEventListener() {},
      removeEventListener() {},
    };
    try {
      const listEl = makeFakeElement('ul');
      const countEl = makeFakeElement('span');
      const view = createMessageListView({ listEl, countEl }, { onOpenMessage() {} });
      view.render({
        accounts: [],
        activeFolder: 'INBOX',
        uiPrefs: { threadedView: false, density: 'comfortable' },
        sortBy: 'date',
        sortDir: 'desc',
        selectedIds: new Set(),
        selectedMessage: null,
        selectedThreadId: null,
        selectedFolder: 'INBOX',
        messages: [
          {
            id: 'm1',
            subject: 'Internal flag only',
            from: { name: 'Sender', address: 'sender@example.test' },
            dateMs: Date.UTC(2026, 11, 20, 12, 0),
            snippet: 'body',
            unread: false,
            starred: false,
            labels: ['$msa$delivery', '$Forwarded', '\\Seen', 'NonJunk'],
          },
          {
            id: 'm2',
            subject: 'Mixed labels',
            from: { name: 'Sender', address: 'sender@example.test' },
            dateMs: Date.UTC(2026, 11, 20, 12, 5),
            snippet: 'body',
            unread: false,
            starred: false,
            labels: ['$msa$delivery', 'Finance', 'Draft'],
          },
        ],
      });

      const allTags = listEl.querySelectorAll('.label-tag').map((el) => el.textContent);
      assert.deepEqual(allTags, ['Finance', 'Draft']);
      const labelRows = listEl.querySelectorAll('.msg-labels');
      assert.equal(labelRows.length, 1, 'message with only internal flags must not render an empty .msg-labels row');
    } finally {
      globalThis.document = prevDocument;
    }
  });
});
