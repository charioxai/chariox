import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { describe, it } from 'node:test';
import { MailActions } from '../runtime/actions.mjs';
import { MailDatabase } from '../runtime/db.mjs';
import { MailSyncEngine, syncWhole } from '../runtime/sync-engine.mjs';
import { createMessageListView } from '../ui/components/message-list.mjs';
import { createSettingsController, describeOAuthErrorCode } from '../ui/components/settings.mjs';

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

describe('Row 1381: Mail auto first sync, visible progress, and reliable background sync', () => {
  it('mailAccountRegister automatically starts an initial sync and emits sync_started before completion', async () => {
    const dir = makeTempDir('chariox-mail-r1381-reg-');
    try {
      const db = new MailDatabase(dir);
      const changes = [];
      let syncCalls = 0;
      let startIdleCalls = 0;
      let startPollCalls = 0;
      let releaseConnect;
      const sync = new MailSyncEngine({
        db,
        tcp: null,
        log: { write: () => {} },
        onChange: (kind, detail) => changes.push({ kind, detail }),
        createImapClient: () => ({
          usable: true,
          on: () => {},
          connect: async () => {
            syncCalls += 1;
            await new Promise((resolve) => {
              releaseConnect = resolve;
            });
          },
          list: async () => [{ path: 'INBOX', specialUse: '\\Inbox', flags: new Set() }],
          getMailboxLock: async () => ({ release: () => {} }),
          mailbox: { uidValidity: 42, uidNext: 2, exists: 1, highestModseq: '1' },
          status: async () => ({ uidValidity: 42, uidNext: 2, messages: 1, unseen: 1 }),
          search: async () => [1],
          fetch: async function* () {
            yield {
              uid: 1,
              flags: new Set(),
              internalDate: new Date('2026-12-17T20:00:00Z'),
              envelope: {
                subject: 'Welcome to Mail',
                from: [{ name: 'Team', address: 'team@example.com' }],
                to: [{ name: 'Miguel', address: 'miguel@gmail.com' }],
                messageId: '<welcome-1@example.com>',
              },
              source: Buffer.from(
                'From: Team <team@example.com>\r\nTo: Miguel <miguel@gmail.com>\r\nSubject: Welcome to Mail\r\nMessage-ID: <welcome-1@example.com>\r\n\r\nHello!',
              ),
            };
          },
          logout: async () => {},
          close: () => {},
        }),
      });
      sync.startIdle = () => {
        startIdleCalls += 1;
      };
      sync.startPeriodicPoll = () => {
        startPollCalls += 1;
      };

      const actions = new MailActions({ db, sync, outbox: null, dns: null, fetchFn: null, uiActions: [] });
      await actions.mailAccountRegister({
        id: 'acc-miguel-gmail-com',
        email: 'miguel@gmail.com',
        vaultAccountLabel: 'miguel',
        vaultBindingId: 'vb-1381',
        providerId: 'google',
        authKind: 'oauth2',
        imap: { host: 'imap.gmail.com', port: 993, tls: true, starttls: false },
        smtp: { host: 'smtp.gmail.com', port: 465, tls: true, starttls: false },
      });

      // Allow microtask to start initial sync.
      await new Promise((resolve) => setTimeout(resolve, 20));
      assert.equal(startIdleCalls, 1, 'starts IDLE watcher');
      assert.equal(startPollCalls, 1, 'ensures periodic poll is running');
      assert.equal(syncCalls, 1, 'initial sync starts automatically on register without pressing Sync');
      assert.equal(db.getAccount('acc-miguel-gmail-com').status, 'syncing', 'account reports syncing while initial fetch runs');
      assert.ok(changes.some((c) => c.kind === 'sync_started' && c.detail?.accountId === 'acc-miguel-gmail-com'), 'emits sync_started change for UI');

      releaseConnect();
      for (let i = 0; i < 40 && db.getAccount('acc-miguel-gmail-com').status === 'syncing'; i += 1) {
        await new Promise((resolve) => setTimeout(resolve, 10));
      }
      assert.equal(db.getAccount('acc-miguel-gmail-com').status, 'connected');
      assert.equal(actions.mailSearch({}).messages.length, 1, 'message synced automatically after registration');
      const connected = changes.findIndex((c) => c.kind === 'account_connected');
      assert.ok(connected >= 0 && connected < changes.findIndex((c) => c.kind === 'sync_completed'), 'the form hears of the connection before the mail is there');
      await sync.syncAccount('acc-miguel-gmail-com');
      assert.equal(changes.filter((c) => c.kind === 'account_connected').length, 1, 'only the first connection is told');

      sync.stopAllIdle();
      db.close();
    } finally {
      fs.rmSync(dir, { recursive: true, force: true });
    }
  });

  it('fetches the folders one round had no time for, without another press', async () => {
    const left = [3, 2, 2, undefined];
    let rounds = 0;
    const sync = { syncAccount: async () => ({ ok: true, deferredFolders: left[rounds++] }) };
    assert.equal((await syncWhole(sync, 'alice')).deferredFolders, 3, 'only the first round is waited for');
    await new Promise((resolve) => setTimeout(resolve, 10));
    assert.equal(rounds, 4);

    const actions = new MailActions({ db: null, sync, outbox: null, uiActions: [] });
    rounds = 0;
    await actions.mailSync({ accountId: 'alice' });
    await new Promise((resolve) => setTimeout(resolve, 10));
    assert.equal(rounds, 4);
  });

  it('OAuth registration forwards vaultBindingId from bound_account and notifies onAccountsChanged({ added: true })', async () => {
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
      const calls = [];
      const changed = [];
      const setupPanel = makeEl('div');
      const controller = createSettingsController({
        modalEl: makeEl('div'),
        tabsEl: makeEl('div'),
        panelsByTab: { setup: setupPanel },
        closeBtnEl: makeEl('button'),
        callBackend: async (method, input) => {
          calls.push({ method, input });
          if (method === 'chariox.oauth.start') return { flow_id: 'oauth-1381', status: 'awaiting_callback' };
          if (method === 'chariox.oauth.status') {
            return {
              flow_id: 'oauth-1381',
              status: 'completed',
              binding_status: 'bound',
              bound_account: { account: 'miguel-google', vault_binding_id: 'vb-oauth-42' },
            };
          }
          return {};
        },
        callbacks: {
          onAccountsChanged: (detail) => changed.push(detail),
        },
      });
      controller.open({ accounts: [], preferences: {}, availableActions: [] }, 'setup');
      walk(setupPanel, (n) => n.tagName === 'INPUT' && n.type === 'email')[0].value = 'miguel@gmail.com';
      await walk(setupPanel, (n) => n.tagName === 'BUTTON' && n.textContent === 'Sign in with Google')[0].click();
      await [...intervals.values()][0]();

      const reg = calls.find((c) => c.method === 'mail_account_register');
      assert.ok(reg, 'mail_account_register called after OAuth bound');
      assert.equal(reg.input.vaultAccountLabel, 'miguel-google');
      assert.equal(reg.input.vaultBindingId, 'vb-oauth-42', 'forwards vault_binding_id from bound_account');
      assert.deepEqual(changed, [{ added: true, accountId: reg.input.id }]);
      controller.close();
    } finally {
      globalThis.document = origDocument;
      globalThis.setInterval = origSetInterval;
      globalThis.clearInterval = origClearInterval;
    }
  });

  it('message list shows visible syncing progress while an account is syncing instead of pretending there are 0 messages', () => {
    const origDocument = globalThis.document;
    globalThis.document = { createElement: (tag) => makeEl(tag) };
    try {
      const listEl = makeEl('ul');
      const statusEl = makeEl('span');
      const view = createMessageListView({
        listEl,
        statusEl,
        callbacks: {},
      });

      const baseState = {
        accounts: [{ id: 'acc-1', email: 'miguel@gmail.com', status: 'syncing' }],
        messages: [],
        selectedIds: new Set(),
        selectedFolder: 'inbox',
        unifiedInbox: true,
        selectedAccountId: null,
        searchFilters: { rawQuery: '' },
        quickFilter: 'all',
        preferences: {},
        uiPrefs: { threadedView: true },
        sortBy: 'date',
        sortDir: 'desc',
        syncing: false,
      };
      view.render(baseState);
      assert.equal(listEl.children.length, 1);
      assert.ok(listEl.children[0].classList.contains('list-empty-syncing'), 'marks empty list as syncing');
      const syncingText = walk(listEl.children[0], (n) => Boolean(n.textContent)).map((n) => n.textContent).join(' ');
      assert.match(syncingText, /Syncing your mail/i);
      assert.doesNotMatch(syncingText, /No messages in this folder/i);
      assert.equal(statusEl.textContent, 'Inbox');

      // Once connected with 0 messages, normal empty folder copy appears.
      view.render({ ...baseState, accounts: [{ id: 'acc-1', email: 'miguel@gmail.com', status: 'connected' }] });
      assert.equal(listEl.children[0].textContent, 'No messages in this folder.');
    } finally {
      globalThis.document = origDocument;
    }
  });

  it('IDLE reconnect triggers a catch-up background sync automatically', async () => {
    const dir = makeTempDir('chariox-mail-r1381-idle-');
    try {
      const db = new MailDatabase(dir);
      db.upsertAccount({
        id: 'acc-idle',
        email: 'miguel@gmail.com',
        vaultAccountLabel: 'miguel',
        providerId: 'google',
        authKind: 'oauth2',
        imap: { host: 'imap.gmail.com', port: 993, tls: true, starttls: false },
        smtp: { host: 'smtp.gmail.com', port: 465, tls: true, starttls: false },
      });

      let connectAttempt = 0;
      const syncTriggered = [];
      let releaseSecondIdle;
      const sync = new MailSyncEngine({
        db,
        tcp: null,
        log: { write: () => {} },
        createImapClient: () => {
          connectAttempt += 1;
          const attempt = connectAttempt;
          return {
            usable: true,
            on: () => {},
            connect: async () => {},
            getMailboxLock: async () => ({ release: () => {} }),
            idle: async () => {
              if (attempt === 1) {
                throw new Error('ECONNRESET');
              }
              await new Promise((resolve) => {
                releaseSecondIdle = resolve;
              });
            },
            close: () => {},
          };
        },
      });
      sync.syncAccount = async (accountId) => {
        syncTriggered.push(accountId);
        return { accountId, ok: true };
      };

      sync.startIdle('acc-idle');
      // Shrink reconnect backoff on the live watcher so test finishes in milliseconds.
      const watcher = sync.idleWatchers.get('acc-idle');
      for (let i = 0; i < 40 && !watcher.timer; i += 1) {
        await new Promise((resolve) => setTimeout(resolve, 5));
      }
      if (watcher.timer) {
        clearTimeout(watcher.timer);
        watcher.timer = null;
      }
      // Restart loop with minimal backoff to verify reconnect triggers catch-up sync.
      sync.stopIdle('acc-idle');
      let attempt2 = 0;
      sync.createImapClient = () => {
        attempt2 += 1;
        const cur = attempt2;
        return {
          usable: true,
          on: () => {},
          connect: async () => {
            if (cur === 1) throw new Error('temporary drop');
          },
          getMailboxLock: async () => ({ release: () => {} }),
          idle: async () => {
            await new Promise((resolve) => {
              releaseSecondIdle = resolve;
            });
          },
          close: () => {},
        };
      };
      sync.idleInitialBackoffMs = 10;
      sync.startIdle('acc-idle');
      for (let i = 0; i < 60 && syncTriggered.length === 0; i += 1) {
        await new Promise((resolve) => setTimeout(resolve, 10));
      }
      assert.deepEqual(syncTriggered, ['acc-idle'], 'IDLE reconnect runs catch-up syncAccount automatically');

      releaseSecondIdle?.();
      sync.stopAllIdle();
      db.close();
    } finally {
      fs.rmSync(dir, { recursive: true, force: true });
    }
  });

  it('failed background sync emits sync_failed so UI leaves Syncing state and surfaces the error', async () => {
    const dir = makeTempDir('chariox-mail-r1381-fail-');
    try {
      const db = new MailDatabase(dir);
      const changes = [];
      const sync = new MailSyncEngine({
        db,
        tcp: null,
        log: { write: () => {} },
        onChange: (kind, detail) => changes.push({ kind, detail }),
        createImapClient: () => ({
          usable: false,
          on: () => {},
          connect: async () => {
            throw Object.assign(new Error('Vault is locked'), { code: 'vault_locked' });
          },
          close: () => {},
        }),
      });
      sync.startIdle = () => {};
      sync.startPeriodicPoll = () => {};
      const actions = new MailActions({ db, sync, outbox: null, dns: null, fetchFn: null, uiActions: [] });
      await actions.mailAccountRegister({
        id: 'acc-fail',
        email: 'miguel@gmail.com',
        vaultAccountLabel: 'miguel',
        providerId: 'google',
        authKind: 'oauth2',
        imap: { host: 'imap.gmail.com', port: 993, tls: true, starttls: false },
        smtp: { host: 'smtp.gmail.com', port: 465, tls: true, starttls: false },
      });
      for (let i = 0; i < 40 && db.getAccount('acc-fail').status === 'syncing'; i += 1) {
        await new Promise((resolve) => setTimeout(resolve, 10));
      }
      assert.equal(db.getAccount('acc-fail').status, 'error');
      assert.equal(db.getAccount('acc-fail').lastErrorCode, 'vault_locked');
      assert.ok(
        changes.some((c) => c.kind === 'sync_failed' && c.detail?.accountId === 'acc-fail' && c.detail?.code === 'vault_locked'),
        'emits sync_failed change when background sync errors',
      );
      db.close();
    } finally {
      fs.rmSync(dir, { recursive: true, force: true });
    }
  });

  it('reopening Add Account after saving a non-Google account resets latestDiscovery and restores Sign in with Google', async () => {
    const origDocument = globalThis.document;
    globalThis.document = { createElement: (tag) => makeEl(tag) };
    try {
      const setupPanel = makeEl('div');
      const controller = createSettingsController({
        modalEl: makeEl('div'),
        tabsEl: makeEl('div'),
        panelsByTab: { setup: setupPanel },
        closeBtnEl: makeEl('button'),
        callBackend: async (method) => {
          if (method === 'mail_setup_discover') {
            return {
              found: true,
              source: 'autoconfig',
              providerId: 'generic',
              recommendedAuth: 'app_password',
              imap: { host: 'imap.example.com', port: 993 },
              smtp: { host: 'smtp.example.com', port: 465 },
            };
          }
          return {};
        },
        callbacks: {},
      });

      controller.open({ accounts: [], preferences: {}, availableActions: [] }, 'setup');
      walk(setupPanel, (n) => n.tagName === 'INPUT' && n.type === 'email')[0].value = 'alice@example.com';
      await walk(setupPanel, (n) => n.tagName === 'BUTTON' && n.dataset.setupAction === 'discover')[0].click();
      await walk(setupPanel, (n) => n.tagName === 'BUTTON' && n.textContent === 'Save account')[0].click();

      // Reopen Add Account for a second account: must start fresh and Google-first.
      controller.open({ accounts: [{ id: 'acc-alice-example-com', email: 'alice@example.com' }], preferences: {}, availableActions: [] }, 'setup');
      assert.equal(walk(setupPanel, (n) => n.tagName === 'INPUT' && n.type === 'email')[0].value, '');
      const oauthRow = walk(setupPanel, (n) => n.className === 'setup-oauth-row')[0];
      assert.equal(oauthRow.classList.contains('hidden'), false, 'Sign in with Google is visible again');
      assert.equal(walk(setupPanel, (n) => n.tagName === 'DETAILS')[0].open, false, 'Manual setup starts collapsed again');
      controller.close();
    } finally {
      globalThis.document = origDocument;
    }
  });

  it('per-account syncing state does not mask an empty connected account when another account is syncing', () => {
    const origDocument = globalThis.document;
    globalThis.document = { createElement: (tag) => makeEl(tag) };
    try {
      const listEl = makeEl('ul');
      const statusEl = makeEl('span');
      const view = createMessageListView({ listEl, statusEl, callbacks: {} });
      const accounts = [
        { id: 'acc-syncing', email: 'a@gmail.com', status: 'syncing' },
        { id: 'acc-done', email: 'b@gmail.com', status: 'connected' },
      ];
      const base = {
        accounts,
        messages: [],
        selectedIds: new Set(),
        selectedFolder: 'inbox',
        unifiedInbox: false,
        searchFilters: { rawQuery: '' },
        quickFilter: 'all',
        preferences: {},
        uiPrefs: { threadedView: true },
        sortBy: 'date',
        sortDir: 'desc',
        syncing: false,
        syncingAccountId: 'acc-syncing',
      };

      view.render({ ...base, selectedAccountId: 'acc-done' });
      assert.equal(listEl.children[0].textContent, 'No messages in this folder.');

      view.render({ ...base, selectedAccountId: 'acc-syncing' });
      assert.ok(listEl.children[0].classList.contains('list-empty-syncing'));
    } finally {
      globalThis.document = origDocument;
    }
  });

  it('startIdle connecting during an active initial sync does not overwrite syncing status with connected', async () => {
    const dir = makeTempDir('chariox-mail-r1381-idle-syncing-');
    try {
      const db = new MailDatabase(dir);
      let releaseFetch;
      let idleConnected = false;
      let releaseIdle;
      let actions;
      const sync = new MailSyncEngine({
        db,
        tcp: null,
        log: { write: () => {} },
        onChange: (kind, detail) => actions.recordChange(kind, detail),
        createImapClient: (_account, opts) => {
          // syncAccount passes disableAutoIdle: true; startIdle does not.
          if (!opts?.disableAutoIdle) {
            return {
              usable: true,
              on: () => {},
              connect: async () => {
                // Connect slightly after syncAccount enters fetch(), matching real network timing.
                await new Promise((resolve) => setTimeout(resolve, 25));
                idleConnected = true;
              },
              getMailboxLock: async () => ({ release: () => {} }),
              idle: async () => {
                await new Promise((resolve) => {
                  releaseIdle = resolve;
                });
              },
              logout: async () => {},
              close: () => {},
            };
          }
          return {
            usable: true,
            on: () => {},
            connect: async () => {},
            list: async () => [{ path: 'INBOX', specialUse: '\\Inbox', flags: new Set() }],
            getMailboxLock: async () => ({ release: () => {} }),
            mailbox: { uidValidity: 11, uidNext: 2, exists: 1, highestModseq: '1' },
            status: async () => ({ uidValidity: 11, uidNext: 2, messages: 1, unseen: 1 }),
            search: async () => [1],
            fetch: async function* () {
              await new Promise((resolve) => {
                releaseFetch = resolve;
              });
              yield {
                uid: 1,
                flags: new Set(),
                internalDate: new Date('2026-12-30T10:00:00Z'),
                envelope: {
                  subject: 'First synced mail',
                  from: [{ name: 'Carol', address: 'carol@example.test' }],
                  to: [{ name: 'Bob', address: 'bob@example.test' }],
                  messageId: '<first-sync-1@example.test>',
                },
                source: Buffer.from(
                  'From: Carol <carol@example.test>\r\nTo: Bob <bob@example.test>\r\nSubject: First synced mail\r\nMessage-ID: <first-sync-1@example.test>\r\n\r\nBody',
                ),
              };
            },
            logout: async () => {},
            close: () => {},
          };
        },
      });
      sync.startPeriodicPoll = () => {};
      actions = new MailActions({ db, sync, outbox: null, uiActions: [] });

      await actions.mailAccountRegister({
        id: 'acc-bob',
        email: 'bob@example.test',
        displayName: 'Bob',
        authKind: 'app_password',
        vaultAccountLabel: 'bob',
        imap: { host: '127.0.0.1', port: 993, tls: true, starttls: false },
        smtp: { host: '127.0.0.1', port: 465, tls: true, starttls: false },
      });

      for (let i = 0; i < 60 && (!idleConnected || !releaseFetch); i += 1) {
        await new Promise((resolve) => setTimeout(resolve, 10));
      }
      assert.equal(idleConnected, true, 'IDLE client connected while initial sync is still fetching');
      assert.ok(releaseFetch, 'initial sync is parked in fetch');

      // Critical: IDLE connecting must NOT overwrite 'syncing' with 'connected' while initial sync is in flight.
      const midView = actions.viewState();
      assert.equal(midView.accounts[0].status, 'syncing', 'account remains syncing while initial fetch runs');
      assert.equal(midView.accounts[0].serverReached, true, 'viewState exposes serverReached after IMAP login');

      // Once initial sync finishes, status becomes 'connected' and message is stored.
      releaseFetch();
      for (let i = 0; i < 60 && actions.viewState().accounts[0].status !== 'connected'; i += 1) {
        await new Promise((resolve) => setTimeout(resolve, 10));
      }
      assert.equal(actions.viewState().accounts[0].status, 'connected');
      assert.equal(db.searchMessages({ accountId: 'acc-bob' }).length, 1);

      sync.stopIdle('acc-bob');
      releaseIdle?.();
    } finally {
      fs.rmSync(dir, { recursive: true, force: true });
    }
  });

  it('followNewAccount closes Settings as soon as serverReached is true even when status stays syncing and letIn missed account_connected', async () => {
    const origDocument = globalThis.document;
    globalThis.document = { createElement: (tag) => makeEl(tag) };
    try {
      const modalEl = makeEl('div');
      const setupPanel = makeEl('div');
      const accountsPanel = makeEl('div');
      const displayPanel = makeEl('div');
      const privacyPanel = makeEl('div');
      const ctrl = createSettingsController({
        modalEl,
        panelsByTab: { setup: setupPanel, accounts: accountsPanel, display: displayPanel, privacy: privacyPanel },
        tabButtons: [],
        callBackend: async (method) => {
          if (method === 'mail_account_register') return { account: { id: 'bob', email: 'bob@example.test' } };
          return undefined;
        },
        callbacks: {},
      });
      ctrl.open({
        accounts: [],
        preferences: {},
        uiPrefs: { fontScale: 'normal', density: 'comfortable', theme: 'auto', threadedView: true },
        remoteImagePolicy: { listAllowedSenders: () => [], listAllowedEntries: () => [] },
        identitiesByAccount: {},
      }, 'setup');
      const emailInp = walk(setupPanel, (n) => n.tagName === 'INPUT' && n.type === 'email')[0];
      const imapHostInp = walk(setupPanel, (n) => n.tagName === 'INPUT' && n.placeholder === 'imap.example.com')[0];
      const smtpHostInp = walk(setupPanel, (n) => n.tagName === 'INPUT' && n.placeholder === 'smtp.example.com')[0];
      const saveBtn = walk(setupPanel, (n) => n.tagName === 'BUTTON' && n.textContent === 'Save account')[0];
      emailInp.value = 'bob@example.test';
      imapHostInp.value = '127.0.0.1';
      smtpHostInp.value = '127.0.0.1';
      await saveBtn.click();

      assert.equal(ctrl.isOpen(), true, 'Settings stays open until IMAP login succeeds');
      assert.equal(
        ctrl.followNewAccount([{ id: 'bob', email: 'bob@example.test', status: 'syncing', serverReached: false }], new Set()),
        null,
      );
      assert.equal(ctrl.isOpen(), true, 'Settings stays open while serverReached is false');

      const connectedEmail = ctrl.followNewAccount(
        [{ id: 'bob', email: 'bob@example.test', status: 'syncing', serverReached: true }],
        new Set(), // simulates missed/raced account_connected change-feed event
      );
      assert.equal(connectedEmail, 'bob@example.test', 'followNewAccount resolves once serverReached is true');
      assert.equal(ctrl.isOpen(), false, 'Settings closes while account continues syncing in the inbox');
    } finally {
      globalThis.document = origDocument;
    }
  });

  it('failed sync after IMAP login clears serverReached and leaves account in error', async () => {
    const dir = makeTempDir('chariox-mail-r1381-list-fail-');
    try {
      const db = new MailDatabase(dir);
      let actions;
      const sync = new MailSyncEngine({
        db,
        tcp: null,
        log: { write: () => {} },
        onChange: (kind, detail) => actions?.recordChange(kind, detail),
        createImapClient: () => ({
          on: () => {},
          connect: async () => {},
          list: async () => {
            throw Object.assign(new Error('LIST failed'), { code: 'IMAP_LIST_FAILED' });
          },
          logout: async () => {},
          close: () => {},
        }),
      });
      actions = new MailActions({ db, sync, outbox: null, uiActions: [] });

      db.upsertAccount({
        id: 'acc-fail',
        email: 'fail@example.test',
        vaultAccountLabel: 'fail',
        providerId: 'custom',
        authKind: 'password',
        imap: { host: '127.0.0.1', port: 993, tls: true, starttls: false },
        smtp: { host: '127.0.0.1', port: 465, tls: true, starttls: false },
      });

      await assert.rejects(() => sync.syncAccount('acc-fail'), /LIST failed/);
      const view = actions.viewState();
      assert.equal(view.accounts[0].status, 'error');
      assert.equal(view.accounts[0].serverReached, false, 'failed sync clears serverReached');

      // Re-entering syncing before a new login must stay serverReached=false.
      db.setAccountStatus('acc-fail', 'syncing', null);
      assert.equal(actions.viewState().accounts[0].serverReached, false, 'serverReached stays cleared on retry');
    } finally {
      fs.rmSync(dir, { recursive: true, force: true });
    }
  });

  it('followNewAccount does not close Settings when account is in error even if letIn or serverReached is set', async () => {
    const origDocument = globalThis.document;
    globalThis.document = { createElement: (tag) => makeEl(tag) };
    try {
      const modalEl = makeEl('div');
      const setupPanel = makeEl('div');
      const accountsPanel = makeEl('div');
      const displayPanel = makeEl('div');
      const privacyPanel = makeEl('div');
      const ctrl = createSettingsController({
        modalEl,
        panelsByTab: { setup: setupPanel, accounts: accountsPanel, display: displayPanel, privacy: privacyPanel },
        tabButtons: [],
        callBackend: async (method) => {
          if (method === 'mail_account_register') return { account: { id: 'bob', email: 'bob@example.test' } };
          return undefined;
        },
        callbacks: {},
      });
      ctrl.open({
        accounts: [],
        preferences: {},
        uiPrefs: { fontScale: 'normal', density: 'comfortable', theme: 'auto', threadedView: true },
        remoteImagePolicy: { listAllowedSenders: () => [], listAllowedEntries: () => [] },
        identitiesByAccount: {},
      }, 'setup');
      const emailInp = walk(setupPanel, (n) => n.tagName === 'INPUT' && n.type === 'email')[0];
      const imapHostInp = walk(setupPanel, (n) => n.tagName === 'INPUT' && n.placeholder === 'imap.example.com')[0];
      const smtpHostInp = walk(setupPanel, (n) => n.tagName === 'INPUT' && n.placeholder === 'smtp.example.com')[0];
      const saveBtn = walk(setupPanel, (n) => n.tagName === 'BUTTON' && n.textContent === 'Save account')[0];
      emailInp.value = 'bob@example.test';
      imapHostInp.value = '127.0.0.1';
      smtpHostInp.value = '127.0.0.1';
      await saveBtn.click();

      // Login succeeded (letIn has 'bob'), then reading folders failed (status === 'error').
      const res = ctrl.followNewAccount(
        [{ id: 'bob', email: 'bob@example.test', status: 'error', lastErrorCode: 'SYNC_FAILED', serverReached: true }],
        new Set(['bob']),
      );
      assert.equal(res, null, 'followNewAccount must not claim Connected when account is in error');
      assert.equal(ctrl.isOpen(), true, 'Settings stays open to show the error');
      const errs = walk(setupPanel, (n) => n.className === 'setup-error' && n.textContent.trim().length > 0);
      assert.ok(errs.length > 0, 'error box shows account trouble');
      const statuses = walk(setupPanel, (n) => n.className === 'setup-status' && n.textContent.trim().length > 0);
      assert.equal(statuses.length, 0, 'connecting status text is cleared on error');
    } finally {
      globalThis.document = origDocument;
    }
  });

  it('empty list shows fetch-failed sentence with Try again button (not 0 conversations) when first fetch breaks off, and keeps good mailbox mail with two accounts', () => {
    const origDocument = globalThis.document;
    globalThis.document = { createElement: (tag) => makeEl(tag) };
    try {
      const listEl = makeEl('ul');
      const statusEl = makeEl('span');
      let retries = 0;
      const view = createMessageListView({
        listEl,
        statusEl,
        callbacks: { onRetrySync: () => { retries += 1; } },
      });

      const baseState = {
        accounts: [{ id: 'acc-1', email: 'midfail@example.test', status: 'error', hasSynced: false }],
        messages: [],
        selectedIds: new Set(),
        selectedFolder: 'inbox',
        unifiedInbox: true,
        selectedAccountId: null,
        searchFilters: { rawQuery: '' },
        quickFilter: 'all',
        preferences: {},
        uiPrefs: { threadedView: true },
        sortBy: 'date',
        sortDir: 'desc',
        syncing: false,
      };
      view.render(baseState);
      assert.equal(statusEl.textContent, 'Inbox', 'does not claim 0 conversations when first fetch failed');
      assert.doesNotMatch(statusEl.textContent, /0 conversations/i);
      const texts = walk(listEl.children[0], (n) => Boolean(n.textContent)).map((n) => n.textContent).join(' ');
      assert.match(texts, /could not be fetched yet/i);
      assert.doesNotMatch(texts, /No messages in this folder/i);
      const retryBtn = walk(listEl.children[0], (n) => n.tagName === 'BUTTON' && n.textContent === 'Try again')[0];
      assert.ok(retryBtn, 'renders Try again button');
      retryBtn.click();
      assert.equal(retries, 1, 'Try again triggers sync');

      // While syncing an empty inbox, header does not duplicate Syncing... (empty list already shows Syncing your mail...).
      view.render({ ...baseState, accounts: [{ id: 'acc-1', email: 'midfail@example.test', status: 'syncing', hasSynced: false }] });
      assert.equal(statusEl.textContent, 'Inbox', 'header omits duplicate Syncing... while empty list shows syncing sentence');

      // With two mailboxes (one good with messages, one never-synced error): list shows the good mailbox mail.
      view.render({
        ...baseState,
        accounts: [
          { id: 'acc-good', email: 'good@example.test', status: 'connected', hasSynced: true },
          { id: 'acc-bad', email: 'midfail@example.test', status: 'error', hasSynced: false },
        ],
        messages: [{
          id: 'm1', accountId: 'acc-good', threadId: 't1', from: { name: 'Ada', address: 'ada@example.test' },
          subject: 'Hello', snippet: 'Hi', dateMs: Date.now(), flags: [],
        }],
      });
      assert.equal(listEl.children.length, 1);
      assert.equal(listEl.children[0].classList.contains('list-empty'), false, 'shows good mailbox message');
    } finally {
      globalThis.document = origDocument;
    }
  });

  it('OAuth fallback error copy points to Manual setup before App password', () => {
    for (const code of ['redirect_rejected', 'client_not_configured', 'unexpected_error']) {
      const text = describeOAuthErrorCode(code, 'google');
      assert.match(text, /Manual setup/i, `${code} names Manual setup`);
      assert.match(text, /App password/i, `${code} names App password`);
      assert.doesNotMatch(text, /choose "App password" below/i, `${code} does not send the person to a hidden control`);
    }
  });
});
