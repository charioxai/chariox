import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import test from 'node:test';
import { fileURLToPath } from 'node:url';
import { MailActions } from '../runtime/actions.mjs';
import { MailDatabase } from '../runtime/db.mjs';
import { createComposerController } from '../ui/components/composer.mjs';
import { createMessageListView } from '../ui/components/message-list.mjs';
import { createTriageDrawerView } from '../ui/components/triage-drawer.mjs';

const MAIL_ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');

function makeTempDb(t) {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'chariox-mail-1382-1383-'));
  t.after(() => fs.rmSync(dir, { recursive: true, force: true }));
  return new MailDatabase(dir);
}

function fakeEl(tag = 'div') {
  const listeners = new Map();
  const classes = new Set();
  const attrs = new Map();
  const children = [];
  const el = {
    tagName: tag.toUpperCase(),
    value: '',
    textContent: '',
    innerText: '',
    innerHTML: '',
    checked: false,
    disabled: false,
    dataset: {},
    style: {},
    children,
    classList: {
      add: (...c) => c.forEach((x) => classes.add(x)),
      remove: (...c) => c.forEach((x) => classes.delete(x)),
      toggle: (c, force) => {
        if (force === undefined) {
          if (classes.has(c)) classes.delete(c);
          else classes.add(c);
        } else if (force) classes.add(c);
        else classes.delete(c);
      },
      contains: (c) => classes.has(c),
    },
    addEventListener: (type, fn) => {
      if (!listeners.has(type)) listeners.set(type, []);
      listeners.get(type).push(fn);
    },
    removeEventListener: (type, fn) => {
      const list = listeners.get(type) ?? [];
      listeners.set(type, list.filter((f) => f !== fn));
    },
    dispatchEvent: (ev) => {
      for (const fn of listeners.get(ev.type) ?? []) fn(ev);
    },
    setAttribute: (k, v) => attrs.set(k, String(v)),
    getAttribute: (k) => attrs.get(k) ?? null,
    append: (...nodes) => children.push(...nodes),
    replaceChildren: (...nodes) => {
      children.length = 0;
      children.push(...nodes);
    },
    insertBefore: (node) => children.push(node),
    querySelectorAll: () => [],
    focus: () => {},
    blur: () => {},
    remove: () => {},
  };
  return el;
}

test('Row 1382: mail_draft_get manifest/schema/action hydrates assistant drafts and rejects missing draft', async (t) => {
  const appJson = JSON.parse(fs.readFileSync(path.join(MAIL_ROOT, 'app.json'), 'utf8'));
  const toolsJson = JSON.parse(fs.readFileSync(path.join(MAIL_ROOT, 'schemas/tools.json'), 'utf8'));
  const uiActionsJson = JSON.parse(fs.readFileSync(path.join(MAIL_ROOT, 'schemas/ui-actions.json'), 'utf8'));

  assert.ok(appJson.idempotentTools.includes('mail_draft_get'), 'app.json idempotentTools must include mail_draft_get');
  assert.ok(toolsJson.tools.some((tool) => tool.name === 'mail_draft_get'), 'schemas/tools.json must define mail_draft_get');
  assert.ok(uiActionsJson.uiActions.some((act) => act.name === 'mail_draft_get' && act.effect === 'read'), 'schemas/ui-actions.json must define mail_draft_get');

  const db = makeTempDb(t);
  const actions = new MailActions({ db, sync: {}, outbox: {}, uiActions: [] });
  await actions.mailAccountRegister({
    id: 'acc-1',
    email: 'miguel@example.com',
    displayName: 'Miguel Silva',
    vaultAccountLabel: 'miguel-mail',
    imap: { host: 'imap.example.com', port: 993, tls: true },
    smtp: { host: 'smtp.example.com', port: 465, tls: true },
  });

  const created = actions.mailDraft({
    accountId: 'acc-1',
    to: ['alex@example.com'],
    cc: ['sam@example.com'],
    subject: 'Demo follow-up',
    textBody: 'Here is the draft prepared by your assistant.',
    inReplyTo: '<orig-1@example.com>',
    references: ['<orig-1@example.com>'],
  });

  assert.equal(typeof actions.mailDraftGet, 'function', 'MailActions.mailDraftGet must exist');
  const loaded = actions.mailDraftGet({ draftId: created.draftId });
  assert.equal(loaded.draftId, created.draftId);
  assert.equal(loaded.draftVersion, created.draftVersion);
  assert.equal(loaded.accountId, 'acc-1');
  assert.deepEqual(loaded.to, ['alex@example.com']);
  assert.deepEqual(loaded.cc, ['sam@example.com']);
  assert.equal(loaded.subject, 'Demo follow-up');
  assert.equal(loaded.textBody, 'Here is the draft prepared by your assistant.');
  assert.equal(loaded.inReplyTo, '<orig-1@example.com>');
  assert.deepEqual(loaded.references, ['<orig-1@example.com>']);

  assert.throws(
    () => actions.mailDraftGet({ draftId: 'draft-does-not-exist' }),
    (err) => err?.code === 'DRAFT_NOT_FOUND',
  );
});

test('Row 1382: opening an assistant draft via triage hydrates Compose and bare draftId never clobbers stored draft', async (t) => {
  const prevDocument = globalThis.document;
  globalThis.document = {
    createElement: (tag) => fakeEl(tag),
    addEventListener: () => {},
    removeEventListener: () => {},
  };
  t.after(() => {
    globalThis.document = prevDocument;
  });

  const db = makeTempDb(t);
  const actions = new MailActions({ db, sync: {}, outbox: {}, uiActions: [] });
  await actions.mailAccountRegister({
    id: 'acc-1',
    email: 'miguel@example.com',
    displayName: 'Miguel Silva',
    vaultAccountLabel: 'miguel-mail',
    imap: { host: 'imap.example.com', port: 993, tls: true },
    smtp: { host: 'smtp.example.com', port: 465, tls: true },
  });

  const created = actions.mailDraft({
    accountId: 'acc-1',
    to: ['recipient@example.com'],
    subject: 'Assistant drafted reply',
    textBody: 'Ready for Miguel to review and send.',
  });

  const modalEl = fakeEl('div');
  modalEl.classList.add('hidden');
  const titleEl = fakeEl('h2');
  const identitySelectEl = fakeEl('select');
  const toWrapEl = fakeEl('div');
  const toInputEl = fakeEl('input');
  const ccWrapEl = fakeEl('div');
  const ccInputEl = fakeEl('input');
  const bccWrapEl = fakeEl('div');
  const bccInputEl = fakeEl('input');
  const subjectInputEl = fakeEl('input');
  const plainTextareaEl = fakeEl('textarea');
  const htmlEditorEl = fakeEl('div');
  const autosaveStatusEl = fakeEl('span');

  const backendCalls = [];
  const callBackend = async (tool, input) => {
    backendCalls.push({ tool, input });
    if (tool === 'mail_draft_get') return actions.mailDraftGet(input);
    if (tool === 'mail_draft') return actions.mailDraft(input);
    throw new Error(`unexpected tool ${tool}`);
  };

  const composer = createComposerController({
    modalEl,
    titleEl,
    identityBtnEl: fakeEl('button'),
    identityLabelEl: fakeEl('span'),
    identityMenuEl: fakeEl('div'),
    toWrapEl,
    toInputEl,
    ccWrapEl,
    ccInputEl,
    bccWrapEl,
    bccInputEl,
    subjectInputEl,
    modeToggleBtnEl: fakeEl('button'),
    formatBarEl: fakeEl('div'),
    plainTextareaEl,
    htmlEditorEl,
    dropzoneEl: fakeEl('div'),
    fileInputEl: fakeEl('input'),
    attachmentsEl: fakeEl('div'),
    readReceiptEl: fakeEl('input'),
    scheduleInputEl: fakeEl('input'),
    autosaveStatusEl,
    correspondentDatalistEl: fakeEl('datalist'),
    saveDraftBtnEl: fakeEl('button'),
    discardBtnEl: fakeEl('button'),
    sendBtnEl: fakeEl('button'),
    closeBtnEl: fakeEl('button'),
    outboxModalEl: fakeEl('div'),
    outboxListEl: fakeEl('div'),
    outboxFlushBtnEl: fakeEl('button'),
    outboxCloseBtnEl: fakeEl('button'),
    callBackend,
    callbacks: { getPreferences: () => ({}) },
  });

  const state = {
    accounts: actions.mailAccounts().accounts,
    identitiesByAccount: db.listAllIdentitiesByAccount(),
    messages: [],
  };

  // Defensive guard: a bare { draftId } without content fields must not bind activeDraftId and clobber SQLite.
  composer.open(state, { restoreDraft: { draftId: created.draftId } });
  const snapBefore = await composer.flushBeforeUpdate();
  assert.equal(snapBefore.entityId, 'compose-unsaved', 'bare draftId without fields must not bind activeDraftId');
  composer.close();

  // Real Triage -> Compose hydration flow.
  const drawer = createTriageDrawerView({
    callBackend,
    onOpenDraft: async (draftId) => {
      const hydrated = await callBackend('mail_draft_get', { draftId });
      composer.open(state, { restoreDraft: hydrated });
    },
  });
  await drawer.handleActionEvent({ action: 'open_draft', draftId: created.draftId });

  assert.equal(modalEl.classList.contains('hidden'), false, 'composer must open');
  assert.equal(subjectInputEl.value, 'Assistant drafted reply');
  assert.equal(plainTextareaEl.value, 'Ready for Miguel to review and send.');
  const flushed = await composer.flushBeforeUpdate();
  assert.equal(flushed.entityId, created.draftId);
  const parsed = JSON.parse(flushed.draft);
  assert.deepEqual(parsed.to, ['recipient@example.com']);
  assert.equal(parsed.subject, 'Assistant drafted reply');
  assert.equal(parsed.textBody, 'Ready for Miguel to review and send.');
});

test('Row 1382 (o#2523 Sol P2): draft_get -> Compose -> save/send preserves inline attachment contentId', async (t) => {
  const prevDocument = globalThis.document;
  globalThis.document = {
    createElement: (tag) => fakeEl(tag),
    addEventListener: () => {},
    removeEventListener: () => {},
  };
  t.after(() => {
    globalThis.document = prevDocument;
  });

  const db = makeTempDb(t);
  const actions = new MailActions({ db, sync: {}, outbox: {}, uiActions: [] });
  await actions.mailAccountRegister({
    id: 'acc-1',
    email: 'miguel@example.com',
    displayName: 'Miguel Silva',
    vaultAccountLabel: 'miguel-mail',
    imap: { host: 'imap.example.com', port: 993, tls: true },
    smtp: { host: 'smtp.example.com', port: 465, tls: true },
  });

  const staged = actions.mailAttachmentStage({
    stagedPartId: 'inline-logo-1',
    filename: 'logo.png',
    contentType: 'image/png',
    disposition: 'inline',
    contentId: 'logo',
    offset: 0,
    dataBase64: Buffer.from('fakepng').toString('base64'),
    final: true,
  });

  const created = actions.mailDraft({
    accountId: 'acc-1',
    to: ['recipient@example.com'],
    subject: 'Inline image draft',
    textBody: 'See inline image',
    htmlBody: '<p>See <img src="cid:logo"></p>',
    parts: [
      {
        stagedPartId: staged.part.id,
        filename: 'logo.png',
        contentType: 'image/png',
        disposition: 'inline',
        contentId: 'logo',
      },
    ],
  });

  const modalEl = fakeEl('div');
  modalEl.classList.add('hidden');
  const sendBtnEl = fakeEl('button');
  const sendClickHandlers = [];
  sendBtnEl.addEventListener = (type, fn) => {
    if (type === 'click') sendClickHandlers.push(fn);
  };

  let sentPayload = null;
  const callBackend = async (tool, input) => {
    if (tool === 'mail_draft_get') return actions.mailDraftGet(input);
    if (tool === 'mail_draft') return actions.mailDraft(input);
    if (tool === 'mail_send') {
      sentPayload = input;
      return { sent: true, status: 'sent' };
    }
    throw new Error(`unexpected tool ${tool}`);
  };

  const composer = createComposerController({
    modalEl,
    titleEl: fakeEl('h2'),
    identityBtnEl: fakeEl('button'),
    identityLabelEl: fakeEl('span'),
    identityMenuEl: fakeEl('div'),
    toWrapEl: fakeEl('div'),
    toInputEl: fakeEl('input'),
    ccWrapEl: fakeEl('div'),
    ccInputEl: fakeEl('input'),
    bccWrapEl: fakeEl('div'),
    bccInputEl: fakeEl('input'),
    subjectInputEl: fakeEl('input'),
    modeToggleBtnEl: fakeEl('button'),
    formatBarEl: fakeEl('div'),
    plainTextareaEl: fakeEl('textarea'),
    htmlEditorEl: fakeEl('div'),
    dropzoneEl: fakeEl('div'),
    fileInputEl: fakeEl('input'),
    attachmentsEl: fakeEl('div'),
    readReceiptEl: fakeEl('input'),
    scheduleInputEl: fakeEl('input'),
    autosaveStatusEl: fakeEl('span'),
    correspondentDatalistEl: fakeEl('datalist'),
    saveDraftBtnEl: fakeEl('button'),
    discardBtnEl: fakeEl('button'),
    sendBtnEl,
    closeBtnEl: fakeEl('button'),
    outboxModalEl: fakeEl('div'),
    outboxListEl: fakeEl('div'),
    outboxFlushBtnEl: fakeEl('button'),
    outboxCloseBtnEl: fakeEl('button'),
    callBackend,
    callbacks: { getPreferences: () => ({}) },
  });

  const state = {
    accounts: actions.mailAccounts().accounts,
    identitiesByAccount: db.listAllIdentitiesByAccount(),
    messages: [],
  };

  const hydrated = await callBackend('mail_draft_get', { draftId: created.draftId });
  assert.equal(hydrated.stagedParts[0].contentId, 'logo');
  composer.open(state, { restoreDraft: hydrated });

  // Trigger Send (which saves via mail_draft then sends via mail_send)
  assert.equal(sendClickHandlers.length, 1);
  sendClickHandlers[0]();
  await new Promise((r) => setTimeout(r, 20));

  assert.ok(sentPayload, 'mail_send must have been called');
  assert.equal(sentPayload.parts?.[0]?.contentId, 'logo', 'sendSnapshot must preserve inline attachment contentId');
  const persisted = actions.mailDraftGet({ draftId: created.draftId });
  assert.equal(persisted.stagedParts?.[0]?.contentId, 'logo', 'saved draft must preserve inline attachment contentId');
});

test('Row 1383: pre-existing provider labels and bare email echoes are stripped from From headers and identities', async (t) => {
  const db = makeTempDb(t);
  const actions = new MailActions({ db, sync: {}, outbox: {}, uiActions: [] });

  await actions.mailAccountRegister({
    id: 'acc-legacy',
    email: 'miguel@gmail.com',
    displayName: 'Gmail / Google Workspace',
    vaultAccountLabel: 'gmail-main',
    imap: { host: 'imap.gmail.com', port: 993, tls: true },
    smtp: { host: 'smtp.gmail.com', port: 465, tls: true },
  });

  // Simulate a pre-o#2448 phone database where identities.name still holds a stale provider label.
  for (const staleLabel of [
    'Gmail / Google Workspace',
    'Gmail',
    'Google',
    'Google Workspace',
    'iCloud Mail',
    'IMAP/SMTP',
    'miguel@gmail.com',
    'gmail.com',
  ]) {
    db.db
      .prepare('UPDATE identities SET name = ? WHERE account_id = ?')
      .run(staleLabel, 'acc-legacy');
    const draft = actions.mailDraft({
      accountId: 'acc-legacy',
      to: ['friend@example.com'],
      subject: `Test ${staleLabel}`,
      textBody: 'Hello',
    });
    assert.equal(
      draft.sendSnapshot.from,
      'miguel@gmail.com',
      `stale label "${staleLabel}" must never leak into outgoing From header`,
    );
  }

  // Real personal display name must still be preserved cleanly.
  db.replaceAccountIdentities('acc-legacy', [
    { id: 'id-acc-legacy-default', name: 'Miguel Silva', email: 'miguel@gmail.com', isDefault: true },
  ]);
  const namedDraft = actions.mailDraft({
    accountId: 'acc-legacy',
    to: ['friend@example.com'],
    subject: 'Named sender',
    textBody: 'Hello',
  });
  assert.equal(namedDraft.sendSnapshot.from, 'Miguel Silva <miguel@gmail.com>');

  // replaceAccountIdentities with provider label or empty list must not store provider label or bare email echo.
  db.replaceAccountIdentities('acc-legacy', [
    { id: 'id-acc-legacy-default', name: 'Google Workspace', email: 'miguel@gmail.com', isDefault: true },
  ]);
  assert.equal(db.getDefaultIdentity('acc-legacy')?.name, '');

  db.replaceAccountIdentities('acc-legacy', []);
  assert.equal(db.getDefaultIdentity('acc-legacy')?.name, '');

  // Re-registering an existing account whose identity still holds a provider label clears the stale label.
  db.db
    .prepare('UPDATE identities SET name = ? WHERE account_id = ?')
    .run('Gmail / Google Workspace', 'acc-legacy');
  await actions.mailAccountRegister({
    id: 'acc-legacy',
    email: 'miguel@gmail.com',
    displayName: 'Gmail / Google Workspace',
    vaultAccountLabel: 'gmail-main',
    imap: { host: 'imap.gmail.com', port: 993, tls: true },
    smtp: { host: 'smtp.gmail.com', port: 465, tls: true },
  });
  assert.equal(db.getDefaultIdentity('acc-legacy')?.name, '');
});

test('Row 1383 (Mail 0.1.2): reopening pre-existing mail.db with stale provider labels cleans accounts & identities on boot and read', async (t) => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'chariox-mail-012-boot-'));
  t.after(() => fs.rmSync(dir, { recursive: true, force: true }));

  const db1 = new MailDatabase(dir);
  const actions1 = new MailActions({ db: db1, sync: {}, outbox: {}, uiActions: [] });
  await actions1.mailAccountRegister({
    id: 'acc-gmail',
    email: 'miguel@gmail.com',
    displayName: 'Miguel',
    vaultAccountLabel: 'gmail-main',
    imap: { host: 'imap.gmail.com', port: 993, tls: true },
    smtp: { host: 'smtp.gmail.com', port: 465, tls: true },
  });
  await actions1.mailAccountRegister({
    id: 'acc-work',
    email: 'miguel@chariox.com',
    displayName: 'Miguel Silva',
    vaultAccountLabel: 'work-mail',
    imap: { host: 'imap.example.com', port: 993, tls: true },
    smtp: { host: 'smtp.example.com', port: 465, tls: true },
  });
  // Simulate pre-o#2448 phone SQLite rows containing stale "Gmail / Google Workspace"
  db1.db
    .prepare("UPDATE accounts SET display_name = 'Gmail / Google Workspace' WHERE id = 'acc-gmail'")
    .run();
  db1.db
    .prepare("UPDATE identities SET name = 'Gmail / Google Workspace' WHERE account_id = 'acc-gmail'")
    .run();
  db1.close();

  // Reopen MailDatabase as happens on Mail 0.1.2 startup after OTA upgrade
  const db2 = new MailDatabase(dir);
  t.after(() => db2.close());
  const actions2 = new MailActions({ db: db2, sync: {}, outbox: {}, uiActions: [] });

  const view = actions2.viewState();
  const gmailAcc = view.accounts.find((a) => a.id === 'acc-gmail');
  const workAcc = view.accounts.find((a) => a.id === 'acc-work');
  assert.equal(gmailAcc.displayName, 'miguel@gmail.com', 'stale provider label must be cleaned in viewState.accounts');
  assert.equal(workAcc.displayName, 'Miguel Silva', 'real human display name must be preserved');
  assert.equal(view.identitiesByAccount['acc-gmail'][0].name, '', 'stale provider label must be cleaned in viewState.identitiesByAccount');
  assert.equal(view.identitiesByAccount['acc-work'][0].name, 'Miguel Silva');
  assert.equal(db2.getDefaultIdentity('acc-gmail')?.name, '');

  // Verify cleanup persisted to SQLite on disk
  const rawAcc = db2.db.prepare("SELECT display_name FROM accounts WHERE id = 'acc-gmail'").get();
  const rawIdent = db2.db.prepare("SELECT name FROM identities WHERE account_id = 'acc-gmail'").get();
  assert.equal(rawAcc.display_name, '');
  assert.equal(rawIdent.name, '');
});

test('Row 1382 (Mail 0.1.2): local assistant drafts appear in Drafts folder search ([Gmail]/Drafts & drafts) and open pre-filled in Compose', async (t) => {
  const prevDocument = globalThis.document;
  globalThis.document = {
    createElement: (tag) => fakeEl(tag),
  };
  t.after(() => {
    globalThis.document = prevDocument;
  });

  const db = makeTempDb(t);
  const actions = new MailActions({ db, sync: {}, outbox: {}, uiActions: [] });
  await actions.mailAccountRegister({
    id: 'acc-1',
    email: 'miguel@gmail.com',
    displayName: 'Gmail / Google Workspace',
    vaultAccountLabel: 'gmail-main',
    imap: { host: 'imap.gmail.com', port: 993, tls: true },
    smtp: { host: 'smtp.gmail.com', port: 465, tls: true },
  });
  db.upsertFolder({ accountId: 'acc-1', path: '[Gmail]/Drafts', specialUse: 'drafts' });

  const staged = actions.mailAttachmentStage({
    stagedPartId: 'inline-cid-012',
    filename: 'chart.png',
    contentType: 'image/png',
    disposition: 'inline',
    contentId: 'chart1',
    offset: 0,
    dataBase64: Buffer.from('pngbytes').toString('base64'),
    final: true,
  });

  const created = actions.mailDraft({
    accountId: 'acc-1',
    to: ['test@example.com'],
    subject: 'Demo check',
    textBody: 'Drafted by assistant for Drafts folder.',
    htmlBody: '<p>Drafted <img src="cid:chart1"></p>',
    parts: [
      {
        stagedPartId: staged.part.id,
        filename: 'chart.png',
        contentType: 'image/png',
        disposition: 'inline',
        contentId: 'chart1',
      },
    ],
  });

  const folders = actions.mailFolders({ accountId: 'acc-1' }).folders;
  const draftsFolder = folders.find((f) => f.specialUse === 'drafts');
  assert.ok(draftsFolder, '[Gmail]/Drafts folder must exist');
  assert.equal(draftsFolder.totalCount, 1, 'Drafts folder totalCount must include local drafts');

  const byPath = actions.mailSearch({ accountId: 'acc-1', folder: '[Gmail]/Drafts' });
  const bySpecialUse = actions.mailSearch({ accountId: 'acc-1', folder: 'drafts' });
  const inInbox = actions.mailSearch({ accountId: 'acc-1', folder: 'INBOX' });

  assert.equal(byPath.messages.length, 1, 'local draft must appear in [Gmail]/Drafts');
  assert.equal(bySpecialUse.messages.length, 1, 'local draft must appear in specialUse=drafts');
  assert.equal(inInbox.messages.length, 0, 'local draft must not appear in INBOX');

  const item = byPath.messages[0];
  assert.equal(item.isLocalDraft, true);
  assert.equal(item.draftId, created.draftId);
  assert.equal(item.subject, 'Demo check');
  assert.equal(item.hasAttachments, true);
  assert.equal(item.from.name, '', 'local draft summary must never leak provider label');
  assert.equal(item.from.address, 'miguel@gmail.com');

  // Clicking the local draft item hydrates Compose via mail_draft_get with inline contentId intact.
  const hydrated = actions.mailDraftGet({ draftId: item.draftId });
  assert.deepEqual(hydrated.to, ['test@example.com']);
  assert.equal(hydrated.subject, 'Demo check');
  assert.equal(hydrated.stagedParts[0].contentId, 'chart1');
});

test('Row 1382 (Sol P2 #1): local-draft selection disables unsupported bulk actions and Delete discards draft & refreshes Drafts list', async (t) => {
  const prevDocument = globalThis.document;
  globalThis.document = {
    createElement: (tag) => fakeEl(tag),
  };
  t.after(() => {
    globalThis.document = prevDocument;
  });

  const db = makeTempDb(t);
  const actions = new MailActions({ db, sync: {}, outbox: {}, uiActions: [] });
  await actions.mailAccountRegister({
    id: 'acc-1',
    email: 'miguel@gmail.com',
    displayName: 'Miguel',
    vaultAccountLabel: 'gmail-main',
    imap: { host: 'imap.gmail.com', port: 993, tls: true },
    smtp: { host: 'smtp.gmail.com', port: 465, tls: true },
  });
  db.upsertFolder({ accountId: 'acc-1', path: '[Gmail]/Drafts', specialUse: 'drafts' });

  const created = actions.mailDraft({
    accountId: 'acc-1',
    to: ['test@example.com'],
    subject: 'Draft to delete',
    textBody: 'Discard me cleanly.',
  });

  const bulkButtons = ['read', 'unread', 'star', 'archive', 'move', 'label', 'delete', 'delete_permanent'].map(
    (action) => {
      const btn = fakeEl('button');
      btn.dataset.bulkAction = action;
      btn.closest = (sel) => (sel === 'button[data-bulk-action]' ? btn : null);
      return btn;
    },
  );
  const bulkToolbarEl = fakeEl('div');
  bulkToolbarEl.querySelectorAll = (sel) => (sel === 'button[data-bulk-action]' ? bulkButtons : []);
  const bulkClickHandlers = [];
  bulkToolbarEl.addEventListener = (type, fn) => {
    if (type === 'click') bulkClickHandlers.push(fn);
  };
  const listEl = fakeEl('ul');
  const bulkCountEl = fakeEl('span');

  const state = {
    accounts: actions.mailAccounts().accounts,
    selectedFolder: '[Gmail]/Drafts',
    messages: actions.mailSearch({ accountId: 'acc-1', folder: '[Gmail]/Drafts' }).messages,
    selectedIds: new Set([created.draftId]),
    selectedMessage: null,
    selectedThreadId: null,
    sortBy: 'date',
    sortDir: 'desc',
    quickFilter: 'all',
    searchFilters: { rawQuery: '', includeServer: false },
    preferences: { messageListDensity: 'comfortable' },
    uiPrefs: { threadedView: true, dateFormat: 'contextual' },
  };
  assert.equal(state.messages.length, 1);

  const triggeredBulk = [];
  const messageList = createMessageListView({
    bulkToolbarEl,
    bulkCountEl,
    bulkSelectAllEl: fakeEl('input'),
    listEl,
    statusEl: fakeEl('span'),
    callbacks: {
      onToggleSelect: () => {},
      onToggleStar: () => {},
      onOpenMessage: () => {},
      onBulkAction: (action) => {
        triggeredBulk.push(action);
      },
    },
  });

  messageList.render(state);

  const btnByAction = new Map(bulkButtons.map((b) => [b.dataset.bulkAction, b]));
  for (const unsupported of ['read', 'unread', 'star', 'archive', 'move', 'label', 'delete_permanent']) {
    assert.equal(
      btnByAction.get(unsupported).disabled,
      true,
      `bulk action "${unsupported}" must be disabled when only local drafts are selected`,
    );
  }
  assert.equal(btnByAction.get('delete').disabled, false, 'bulk Delete must stay enabled for local drafts');

  // Clicking a disabled bulk action must not invoke onBulkAction; clicking Delete must invoke it.
  bulkClickHandlers[0]({ target: btnByAction.get('archive') });
  assert.deepEqual(triggeredBulk, [], 'disabled bulk actions must not fire');
  bulkClickHandlers[0]({ target: btnByAction.get('delete') });
  assert.deepEqual(triggeredBulk, ['delete']);

  // Deleting the selected local draft (via mailDelete or draft discard) removes it from SQLite and refreshed Drafts list.
  const delRes = actions.mailDelete({ messageIds: [created.draftId] });
  assert.equal(delRes.discardedDrafts, 1, 'mailDelete must discard selected local draft');
  assert.equal(db.getDraft(created.draftId), null, 'discarded draft must be removed from SQLite');

  const refreshed = actions.mailSearch({ accountId: 'acc-1', folder: '[Gmail]/Drafts' });
  assert.equal(refreshed.messages.length, 0, 'refreshed Drafts list must be empty after deleting draft');
  const draftsFolder = actions.mailFolders({ accountId: 'acc-1' }).folders.find((f) => f.specialUse === 'drafts');
  assert.equal(draftsFolder.totalCount, 0, 'Drafts folder count must drop to 0');
});

test('Row 1382 (Sol P2 #2): draft search applies query and attachment filters before enforcing limit', async (t) => {
  const db = makeTempDb(t);
  const actions = new MailActions({ db, sync: {}, outbox: {}, uiActions: [] });
  await actions.mailAccountRegister({
    id: 'acc-1',
    email: 'miguel@gmail.com',
    displayName: 'Miguel',
    vaultAccountLabel: 'gmail-main',
    imap: { host: 'imap.gmail.com', port: 993, tls: true },
    smtp: { host: 'smtp.gmail.com', port: 465, tls: true },
  });
  db.upsertFolder({ accountId: 'acc-1', path: '[Gmail]/Drafts', specialUse: 'drafts' });

  const staged = actions.mailAttachmentStage({
    stagedPartId: 'att-older-1',
    filename: 'report.pdf',
    contentType: 'application/pdf',
    disposition: 'attachment',
    offset: 0,
    dataBase64: Buffer.from('pdf').toString('base64'),
    final: true,
  });

  const olderMatch = actions.mailDraft({
    accountId: 'acc-1',
    to: ['alex@example.com'],
    subject: 'matching-subject older draft',
    textBody: 'Contains attachment and matching subject.',
    parts: [
      {
        stagedPartId: staged.part.id,
        filename: 'report.pdf',
        contentType: 'application/pdf',
        disposition: 'attachment',
      },
    ],
  });
  const newerNonMatch = actions.mailDraft({
    accountId: 'acc-1',
    to: ['other@example.com'],
    subject: 'unrelated newest draft',
    textBody: 'No attachment and no match.',
  });

  // Ensure deterministic ordering: newerNonMatch strictly newer than olderMatch.
  db.db.prepare('UPDATE drafts SET updated_at_ms = ? WHERE id = ?').run(1_700_000_000_000, olderMatch.draftId);
  db.db.prepare('UPDATE drafts SET updated_at_ms = ? WHERE id = ?').run(1_700_000_010_000, newerNonMatch.draftId);

  const byQuery = actions.mailSearch({ folder: 'drafts', query: 'matching-subject', limit: 1 });
  assert.equal(byQuery.messages.length, 1, 'older matching draft must be found despite newer nonmatch with limit=1');
  assert.equal(byQuery.messages[0].draftId, olderMatch.draftId);

  const byAttachment = actions.mailSearch({ folder: 'drafts', hasAttachment: true, limit: 1 });
  assert.equal(byAttachment.messages.length, 1, 'older draft with attachment must be found despite newer nonmatch with limit=1');
  assert.equal(byAttachment.messages[0].draftId, olderMatch.draftId);
});

test('Row 1384: agent mail_draft / mail_open_compose / mail_send_preview open Compose visibly and close it on send or discard', async (t) => {
  const db = makeTempDb(t);
  const actions = new MailActions({
    db,
    sync: {},
    outbox: {
      async enqueueAndSend(row) {
        return { outboxId: row.id || 'out-1', sent: true, status: 'sent' };
      },
      async dispatchOutboxRow(outboxId) {
        return { outboxId, sent: true, status: 'sent' };
      },
    },
    dns: null,
    fetchFn: null,
    log: null,
  });
  await actions.mailAccountRegister({
    id: 'acc-1',
    email: 'alice@example.com',
    displayName: 'Alice',
    vaultAccountLabel: 'alice-mail',
    imap: { host: 'imap.example.com', port: 993, tls: true },
    smtp: { host: 'smtp.example.com', port: 465, tls: true },
  });

  // 1. Agent calls mail_draft (openCompose defaults to true) -> emits open_compose + sets viewState().activeComposeDraft.
  const drafted = actions.mailDraft({
    accountId: 'acc-1',
    to: ['bob@example.com'],
    subject: 'Lunch tomorrow',
    textBody: 'Want to grab lunch at 1pm?',
  });
  assert.deepEqual(actions.viewState().activeComposeDraft, {
    draftId: drafted.draftId,
    draftVersion: drafted.draftVersion,
  });
  const changesAfterDraft = actions.viewChanges({ since: 0 });
  assert.ok(
    changesAfterDraft.changes.some(
      (c) =>
        c.delta.kind === 'open_compose' &&
        c.delta.detail.draftId === drafted.draftId &&
        c.delta.detail.draftVersion === drafted.draftVersion,
    ),
    'mail_draft must emit open_compose for the Mail UI to visibly open Compose',
  );

  // 2. UI autosave with openCompose: false must NOT emit open_compose or replace activeComposeDraft.
  const revBeforeSilent = changesAfterDraft.latest;
  const silentDraft = actions.mailDraft({
    accountId: 'acc-1',
    to: ['carol@example.com'],
    subject: 'User typing in composer',
    textBody: 'Manual draft',
    openCompose: false,
  });
  const silentChanges = actions.viewChanges({ since: revBeforeSilent });
  assert.equal(
    silentChanges.changes.some((c) => c.delta.kind === 'open_compose'),
    false,
    'UI autosave (openCompose: false) must not emit open_compose',
  );
  assert.equal(actions.viewState().activeComposeDraft.draftId, drafted.draftId);

  // 3. mail_send_preview on a silent draft ensures it is visibly opened in Compose + returns plain rows with zero raw JSON fields.
  const revBeforePreview = silentChanges.latest;
  const preview = actions.mailSendPreview(silentDraft.sendSnapshot);
  assert.deepEqual(
    preview.rows.map((r) => r.label),
    ['To', 'Subject', 'Text'],
  );
  const previewJson = JSON.stringify(preview);
  for (const rawKey of ['identityId', 'messageDigest', 'hideUserAgent', 'hideTimezone']) {
    assert.equal(previewJson.includes(rawKey), false, `preview must not leak raw field ${rawKey}`);
  }
  assert.deepEqual(actions.viewState().activeComposeDraft, {
    draftId: silentDraft.draftId,
    draftVersion: silentDraft.draftVersion,
  });
  assert.ok(
    actions.viewChanges({ since: revBeforePreview }).changes.some(
      (c) => c.delta.kind === 'open_compose' && c.delta.detail.draftId === silentDraft.draftId,
    ),
  );

  // 4. mail_open_compose opens a saved draft explicitly and refuses an unknown draftId.
  const opened = actions.mailOpenCompose({ draftId: drafted.draftId });
  assert.deepEqual(opened, { ok: true, draftId: drafted.draftId, draftVersion: drafted.draftVersion });
  assert.equal(actions.viewState().activeComposeDraft.draftId, drafted.draftId);
  assert.throws(() => actions.mailOpenCompose({ draftId: 'draft-does-not-exist' }), /Draft not found/);

  // 5. Completing mail_send clears activeComposeDraft and emits close_compose so Compose closes cleanly.
  const revBeforeSend = actions.viewChanges({ since: 0 }).latest;
  const sent = await actions.mailSend(drafted.sendSnapshot);
  assert.equal(sent.sent, true);
  assert.equal(actions.viewState().activeComposeDraft, null);
  assert.ok(
    actions.viewChanges({ since: revBeforeSend }).changes.some(
      (c) => c.delta.kind === 'close_compose' && c.delta.detail.draftId === drafted.draftId,
    ),
    'mail_send must emit close_compose for the sent draft',
  );

  // 6. Discarding an active compose draft via mail_undo clears activeComposeDraft and emits close_compose.
  actions.mailOpenCompose({ draftId: silentDraft.draftId });
  const revBeforeUndo = actions.viewChanges({ since: 0 }).latest;
  const undone = actions.mailUndo({ undoToken: `draft:${silentDraft.draftId}` });
  assert.equal(undone.undone, true);
  assert.equal(actions.viewState().activeComposeDraft, null);
  assert.ok(
    actions.viewChanges({ since: revBeforeUndo }).changes.some(
      (c) => c.delta.kind === 'close_compose' && c.delta.detail.draftId === silentDraft.draftId,
    ),
    'discarding an active compose draft must emit close_compose',
  );
});

test('Row 1384 (Sol r2 P2): same-draft incoming agent update saves local dirty edits as a separate copy without clobbering agent draftVersion', async (t) => {
  const prevDocument = globalThis.document;
  globalThis.document = {
    createElement: (tag) => fakeEl(tag),
    addEventListener: () => {},
    removeEventListener: () => {},
  };
  t.after(() => {
    globalThis.document = prevDocument;
  });

  const db = makeTempDb(t);
  const actions = new MailActions({
    db,
    sync: {},
    outbox: {
      async enqueueAndSend(row) {
        return { outboxId: row.id || 'out-same-draft', sent: true, status: 'sent' };
      },
      async dispatchOutboxRow(outboxId) {
        return { outboxId, sent: true, status: 'sent' };
      },
    },
    dns: null,
    fetchFn: null,
    log: null,
  });
  await actions.mailAccountRegister({
    id: 'acc-1',
    email: 'alice@example.com',
    displayName: 'Alice',
    vaultAccountLabel: 'alice-mail',
    imap: { host: 'imap.example.com', port: 993, tls: true },
    smtp: { host: 'smtp.example.com', port: 465, tls: true },
  });

  // Agent creates draft D (v1) and Mail Compose opens it.
  const v1 = actions.mailDraft({
    accountId: 'acc-1',
    to: ['bob@example.com'],
    subject: 'Lunch v1',
    textBody: 'Initial draft body',
  });

  const modalEl = fakeEl('div');
  modalEl.classList.add('hidden');
  const subjectInputEl = fakeEl('input');
  const plainTextareaEl = fakeEl('textarea');
  const composer = createComposerController({
    modalEl,
    titleEl: fakeEl('h2'),
    identityBtnEl: fakeEl('button'),
    identityMenuEl: fakeEl('div'),
    toWrapEl: fakeEl('div'),
    toInputEl: fakeEl('input'),
    ccWrapEl: fakeEl('div'),
    ccInputEl: fakeEl('input'),
    bccWrapEl: fakeEl('div'),
    bccInputEl: fakeEl('input'),
    subjectInputEl,
    modeToggleBtnEl: fakeEl('button'),
    formatBarEl: fakeEl('div'),
    plainTextareaEl,
    htmlEditorEl: fakeEl('div'),
    dropzoneEl: fakeEl('div'),
    fileInputEl: fakeEl('input'),
    attachmentsEl: fakeEl('div'),
    readReceiptEl: fakeEl('input'),
    scheduleInputEl: fakeEl('input'),
    autosaveStatusEl: fakeEl('span'),
    correspondentDatalistEl: fakeEl('datalist'),
    saveDraftBtnEl: fakeEl('button'),
    discardBtnEl: fakeEl('button'),
    sendBtnEl: fakeEl('button'),
    closeBtnEl: fakeEl('button'),
    outboxModalEl: fakeEl('div'),
    outboxListEl: fakeEl('div'),
    outboxFlushBtnEl: fakeEl('button'),
    outboxCloseBtnEl: fakeEl('button'),
    callBackend: async (tool, input) => {
      if (tool === 'mail_draft_get') return actions.mailDraftGet(input);
      if (tool === 'mail_draft') return actions.mailDraft(input);
      throw new Error(`unexpected tool ${tool}`);
    },
    callbacks: { getPreferences: () => ({}) },
  });

  const uiState = {
    accounts: [{ id: 'acc-1', email: 'alice@example.com', displayName: 'Alice' }],
    identities: [{ id: 'ident-1', accountId: 'acc-1', email: 'alice@example.com', displayName: 'Alice', isDefault: true }],
    correspondents: [],
  };
  composer.open(uiState, { restoreDraft: actions.mailDraftGet({ draftId: v1.draftId }), title: 'Compose' });

  // Person makes dirty local edits to draft D inside Compose without saving.
  subjectInputEl.value = 'User local edit to D';
  subjectInputEl.dispatchEvent({ type: 'input' });
  plainTextareaEl.value = 'Keep my local text safe';
  plainTextareaEl.dispatchEvent({ type: 'input' });

  // Meanwhile, the agent updates the SAME draft D to v2.
  const v2 = actions.mailDraft({
    draftId: v1.draftId,
    accountId: 'acc-1',
    to: ['bob@example.com'],
    subject: 'Lunch v2 (agent update)',
    textBody: 'Updated by agent at 1pm',
  });
  assert.equal(v2.draftId, v1.draftId);
  assert.equal(v2.draftVersion, 2);

  // Incoming openDraftById(D) path: fetch D v2, preserve local dirty edits as a separate copy
  // because activeDraftId === D, then open D v2.
  const hydratedV2 = actions.mailDraftGet({ draftId: v2.draftId });
  const saveAsCopy = composer.getActiveDraftId() === v2.draftId;
  assert.equal(saveAsCopy, true);
  const preserved = await composer.requestClose({ saveAsCopy });
  assert.equal(preserved, true);
  composer.open(uiState, { restoreDraft: hydratedV2, title: 'Compose' });

  // 1. Draft D in SQLite is still at v2 with the agent's exact content (never overwritten!).
  const storedD = actions.mailDraftGet({ draftId: v2.draftId });
  assert.equal(storedD.draftVersion, 2);
  assert.equal(storedD.subject, 'Lunch v2 (agent update)');
  assert.equal(storedD.textBody, 'Updated by agent at 1pm');

  // 2. Compose displays D v2 cleanly.
  assert.equal(composer.getActiveDraftId(), v2.draftId);
  assert.equal(subjectInputEl.value, 'Lunch v2 (agent update)');
  assert.equal(plainTextareaEl.value, 'Updated by agent at 1pm');

  // 3. The person's dirty local edits were preserved in a separate draft row (never lost!).
  const allDrafts = db.listDrafts('acc-1');
  assert.equal(allDrafts.length, 2, 'must preserve local dirty edits as a second draft');
  const localCopy = allDrafts.find((d) => d.id !== v2.draftId);
  assert.ok(localCopy, 'expected separate local copy draft');
  const hydratedCopy = actions.mailDraftGet({ draftId: localCopy.id });
  assert.equal(hydratedCopy.subject, 'User local edit to D');
  assert.equal(hydratedCopy.textBody, 'Keep my local text safe');

  // 4. Agent sending v2's sendSnapshot succeeds with ZERO DRAFT_VERSION_MISMATCH!
  const sent = await actions.mailSend(v2.sendSnapshot);
  assert.equal(sent.sent, true);
});
