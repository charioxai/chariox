import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { describe, it } from 'node:test';
import { MailActions } from '../runtime/actions.mjs';
import { discoverMailConfig } from '../runtime/autoconfig.mjs';
import { MailDatabase } from '../runtime/db.mjs';
import { createSettingsController } from '../ui/components/settings.mjs';

function makeTempDir(prefix) {
  return fs.mkdtempSync(path.join(os.tmpdir(), prefix));
}

function makeEl(tag = 'div') {
  const classes = new Set();
  const listeners = new Map();
  const attrs = new Map();
  const el = {
    tagName: tag.toUpperCase(),
    type: '',
    value: '',
    placeholder: '',
    disabled: false,
    open: false,
    textContent: '',
    innerHTML: '',
    className: '',
    dataset: {},
    style: {},
    children: [],
    classList: {
      add: (c) => classes.add(c),
      remove: (c) => classes.delete(c),
      toggle: (c, force) => (force === undefined ? (classes.has(c) ? classes.delete(c) : classes.add(c)) : force ? classes.add(c) : classes.delete(c)),
      contains: (c) => classes.has(c),
    },
    setAttribute: (k, v) => attrs.set(k, String(v)),
    getAttribute: (k) => attrs.get(k) ?? null,
    focus() {},
    append(...nodes) {
      for (const n of nodes) if (n) el.children.push(n);
    },
    replaceChildren(...nodes) {
      el.children = nodes.filter(Boolean);
    },
    querySelectorAll() {
      return [];
    },
    addEventListener(type, fn) {
      if (!listeners.has(type)) listeners.set(type, []);
      listeners.get(type).push(fn);
    },
    async click() {
      for (const fn of listeners.get('click') ?? []) await fn({ target: el });
    },
  };
  return el;
}

function walk(node, pred, out = []) {
  if (pred(node)) out.push(node);
  for (const c of node.children ?? []) walk(c, pred, out);
  return out;
}

describe('Row 1382: mail_send_preview shows only clean To / Subject / Text rows without Account/Digest jargon', () => {
  it('returns plain-words To, Subject, Text rows and omits Account, From, Digest', () => {
    const dir = makeTempDir('chariox-mail-r1382-preview-');
    try {
      const db = new MailDatabase(dir);
      const actions = new MailActions({ db, sync: null, outbox: null, dns: null, fetchFn: null, uiActions: [] });
      const preview = actions.mailSendPreview({
        accountId: 'acc-miguel-gmail-com',
        from: 'miguel@gmail.com',
        to: ['alex@example.com'],
        subject: 'Dinner tonight',
        textBody: 'See you at 8pm!',
        messageDigest: 'pending-preview-0000',
      });
      assert.deepEqual(preview.rows, [
        { label: 'To', value: 'alex@example.com' },
        { label: 'Subject', value: 'Dinner tonight' },
        { label: 'Text', value: 'See you at 8pm!' },
      ]);
      assert.equal(preview.rows.some((r) => r.label === 'Account' || r.label === 'Digest' || r.label === 'From'), false);
      db.close();
    } finally {
      fs.rmSync(dir, { recursive: true, force: true });
    }
  });
});

describe('Row 1383: Mail sender name never defaults to provider label "Gmail / Google Workspace"', () => {
  it('registering a Google account rejects provider labels and keeps outgoing From free of "Gmail / Google Workspace"', async () => {
    const dir = makeTempDir('chariox-mail-r1383-sender-');
    try {
      const db = new MailDatabase(dir);
      const actions = new MailActions({ db, sync: null, outbox: null, dns: null, fetchFn: null, uiActions: [] });

      // Even if a caller passes the ISPDB provider label as displayName, Mail strips it and sends as bare email.
      await actions.mailAccountRegister({
        id: 'acc-miguel-gmail-com',
        email: 'miguel@gmail.com',
        displayName: 'Gmail / Google Workspace',
        vaultAccountLabel: 'miguel',
        providerId: 'google',
        authKind: 'oauth2',
        imap: { host: 'imap.gmail.com', port: 993, tls: true, starttls: false },
        smtp: { host: 'smtp.gmail.com', port: 465, tls: true, starttls: false },
      });

      const defaultIdent = db.getDefaultIdentity('acc-miguel-gmail-com');
      assert.equal(defaultIdent.name, '', 'provider label is never stored as identity sender name');

      const draft = actions.mailDraft({
        accountId: 'acc-miguel-gmail-com',
        to: ['friend@example.com'],
        subject: 'Hi',
        textBody: 'Hello',
      });
      assert.equal(draft.sendSnapshot.from, 'miguel@gmail.com', 'outgoing From uses bare email when no person name is set');
      assert.doesNotMatch(draft.sendSnapshot.from, /Gmail \/ Google Workspace/);

      // A real person name is preserved cleanly.
      await actions.mailAccountRegister({
        id: 'acc-miguel-named',
        email: 'miguel@gmail.com',
        displayName: 'Miguel',
        vaultAccountLabel: 'miguel',
        providerId: 'google',
        authKind: 'oauth2',
        imap: { host: 'imap.gmail.com', port: 993, tls: true, starttls: false },
        smtp: { host: 'smtp.gmail.com', port: 465, tls: true, starttls: false },
      });
      const namedDraft = actions.mailDraft({
        accountId: 'acc-miguel-named',
        to: ['friend@example.com'],
        subject: 'Hi',
        textBody: 'Hello',
      });
      assert.equal(namedDraft.sendSnapshot.from, 'Miguel <miguel@gmail.com>');

      db.close();
    } finally {
      fs.rmSync(dir, { recursive: true, force: true });
    }
  });

  it('Settings discovery for Gmail never prefills sender displayName with "Gmail / Google Workspace"', async () => {
    const origDocument = globalThis.document;
    const origSetInterval = globalThis.setInterval;
    const origClearInterval = globalThis.clearInterval;
    const intervals = new Map();
    let nextId = 1;
    globalThis.document = { createElement: (tag) => makeEl(tag) };
    globalThis.setInterval = (fn) => {
      const id = nextId++;
      intervals.set(id, fn);
      return id;
    };
    globalThis.clearInterval = (id) => intervals.delete(id);
    try {
      const discovery = await discoverMailConfig('miguel@gmail.com', {
        fetchFn: async () => { throw new Error('offline'); },
        dns: { resolveMx: async () => [], resolveSrv: async () => [] },
      });
      assert.equal(discovery.displayName, 'Gmail / Google Workspace', 'ISPDB discovery returns the provider label');

      const calls = [];
      const setupPanel = makeEl('div');
      const controller = createSettingsController({
        modalEl: makeEl('div'),
        tabsEl: makeEl('div'),
        panelsByTab: { setup: setupPanel },
        closeBtnEl: makeEl('button'),
        callBackend: async (method, input) => {
          calls.push({ method, input });
          if (method === 'mail_setup_discover') return discovery;
          if (method === 'chariox.oauth.start') return { flow_id: 'oauth-1383', status: 'awaiting_callback' };
          if (method === 'chariox.oauth.status') {
            return {
              flow_id: 'oauth-1383',
              status: 'completed',
              binding_status: 'bound',
              bound_account: { account: 'miguel-google', vault_binding_id: 'vb-1383' },
            };
          }
          return {};
        },
        callbacks: {},
      });

      controller.open({ accounts: [], preferences: {}, availableActions: [] }, 'setup', { email: 'miguel@gmail.com' });
      await new Promise((resolve) => setImmediate(resolve));
      await walk(setupPanel, (n) => n.tagName === 'BUTTON' && n.textContent === 'Sign in with Google')[0].click();
      await [...intervals.values()][0]();

      const reg = calls.find((c) => c.method === 'mail_account_register');
      assert.ok(reg, 'mail_account_register called');
      assert.notEqual(reg.input.displayName, 'Gmail / Google Workspace');
      assert.equal(reg.input.displayName, '', 'no fabricated provider label sent as sender display name');
      controller.close();
    } finally {
      globalThis.document = origDocument;
      globalThis.setInterval = origSetInterval;
      globalThis.clearInterval = origClearInterval;
    }
  });
});
