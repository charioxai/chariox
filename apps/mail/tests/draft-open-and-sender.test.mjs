import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import test from 'node:test';
import { fileURLToPath } from 'node:url';
import { MailActions } from '../runtime/actions.mjs';
import { MailDatabase } from '../runtime/db.mjs';
import { createComposerController } from '../ui/components/composer.mjs';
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
