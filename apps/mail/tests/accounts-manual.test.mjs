// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { test } from 'node:test';
import { MailActions } from '../runtime/actions.mjs';
import { MailDatabase } from '../runtime/db.mjs';

const SERVERS = {
  imap: { host: '127.0.0.1', port: 993, tls: true, starttls: false, username: 'alice@example.test' },
  smtp: { host: '127.0.0.1', port: 465, tls: true, starttls: false, username: 'alice@example.test' },
};

test('row 3134 point 1: saving twice unchanged, display-name change, and retry after refused calendar preserve cached mail, pending ops, and binding', async (t) => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'mail-resave-'));
  t.after(() => fs.rmSync(dir, { recursive: true, force: true }));
  const db = new MailDatabase(dir);
  const storedBindings = new Map();
  let drawCounter = 0;
  const tcp = {
    async connectAccount(input) {
      const prev = storedBindings.get(input.account);
      if (input.expectedBindingId === '' && prev) {
        throw Object.assign(new Error('Label already in use.'), { code: 'LABEL_IN_USE' });
      }
      if (input.expectedBindingId && prev && prev.bindingId !== input.expectedBindingId) {
        throw Object.assign(new Error('Label already in use.'), { code: 'LABEL_IN_USE' });
      }
      const key = JSON.stringify({ cred: input.credential || prev?.cred || input.account, ep: input.endpoints });
      if (prev && prev.key === key) {
        return { bindingId: prev.bindingId };
      }
      drawCounter += 1;
      const bindingId = `vb-kept-${drawCounter}`;
      storedBindings.set(input.account, { bindingId, key, cred: input.credential || input.account });
      return { bindingId };
    },
    async connectCalendar() {
      throw Object.assign(new Error('Allow caldav.other.example in Vault.'), { code: 'ACCOUNT_UNAVAILABLE' });
    },
  };
  const actions = new MailActions({ tcp, db, sync: null, outbox: {}, uiActions: [] });

  // First save creates binding vb-kept-1 and seeds cached mail, folder, and pending op.
  const first = await actions.mailAccountRegister({
    id: 'work',
    email: 'alice@example.test',
    displayName: 'Alice',
    authKind: 'app_password',
    vaultAccountLabel: 'work',
    vaultBindingId: '',
    ...SERVERS,
  });
  assert.equal(first.account.vaultBindingId, 'vb-kept-1');
  const archive = db.upsertFolder({ accountId: 'work', path: 'Archive', specialUse: 'archive' });
  db.upsertMessage({
    id: 'msg-1',
    occurrenceId: 'occ-1',
    accountId: 'work',
    folderId: archive.id,
    uid: 1,
    threadId: 'thr-1',
    subject: 'Keep me cached',
    from: { name: 'Maren', address: 'maren@example.test' },
    to: [{ name: 'Alice', address: 'alice@example.test' }],
    cc: [],
    bcc: [],
    dateMs: Date.now(),
    arrivalMs: Date.now(),
    snippet: 'Cached body',
    flags: [],
    labels: [],
    hasAttachments: false,
    sizeBytes: 120,
    bodyFetched: false,
  });
  db.recordPendingOp({ id: 'op-1', accountId: 'work', opType: 'mark_read', payload: { uid: 1 } });

  const assertPreserved = (label) => {
    assert.equal(db.getAccount('work')?.vaultBindingId, 'vb-kept-1', `${label}: bindingId must stay unchanged`);
    assert.equal(
      db.db.prepare('SELECT subject FROM messages WHERE id = ?').get('msg-1')?.subject,
      'Keep me cached',
      `${label}: cached mail must stay`,
    );
    assert.ok(db.listFolders('work').some((f) => f.path === 'Archive'), `${label}: cached folder must stay`);
    assert.equal(db.listPendingOps('work').length, 1, `${label}: waiting pending ops must stay`);
  };

  // (a) Save twice unchanged
  await actions.mailAccountRegister({
    id: 'work',
    email: 'alice@example.test',
    displayName: 'Alice',
    authKind: 'app_password',
    vaultAccountLabel: 'work',
    vaultBindingId: '',
    ...SERVERS,
  });
  assertPreserved('second save unchanged');

  // (b) Save with only displayName changed
  await actions.mailAccountRegister({
    id: 'work',
    email: 'alice@example.test',
    displayName: 'Alice Renamed',
    authKind: 'app_password',
    vaultAccountLabel: 'work',
    vaultBindingId: '',
    ...SERVERS,
  });
  assertPreserved('displayName changed');
  assert.equal(db.getAccount('work')?.displayName, 'Alice Renamed');

  // (c) Second Save after a refused calendar
  await assert.rejects(
    actions.mailConnectCalDav({ account: 'work', host: 'caldav.other.example' }),
    { code: 'ACCOUNT_UNAVAILABLE' },
  );
  await actions.mailAccountRegister({
    id: 'work',
    email: 'alice@example.test',
    displayName: 'Alice Renamed',
    authKind: 'app_password',
    vaultAccountLabel: 'work',
    vaultBindingId: '',
    ...SERVERS,
  });
  assertPreserved('second save after refused calendar');
  assert.equal(
    actions.mailAccounts().accounts.find((a) => a.id === 'work')?.vaultBindingId,
    'vb-kept-1',
    'mailAccounts exposes current vaultBindingId so UI passes expectedBindingId on re-save',
  );

  // (d) Calendar connected, then save with another display name: binding id, calendar endpoint,
  //     cached mail, folder, and pending ops must all stay intact.
  const calTcp = {
    async connectAccount(input) {
      const prev = storedBindings.get(input.account);
      if (input.expectedBindingId && prev && prev.bindingId !== input.expectedBindingId) {
        throw Object.assign(new Error('Label already in use.'), { code: 'LABEL_IN_USE' });
      }
      const mailEndpoints = (input.endpoints || []).filter((e) => e.port !== 443);
      const prevMailEndpoints = (prev?.endpoints || []).filter((e) => e.port !== 443);
      const sameEntry = prev && prev.cred === (input.credential || prev.cred);
      if (sameEntry && JSON.stringify(prevMailEndpoints) === JSON.stringify(mailEndpoints)) {
        return { bindingId: prev.bindingId };
      }
      drawCounter += 1;
      const bindingId = `vb-kept-${drawCounter}`;
      storedBindings.set(input.account, {
        bindingId,
        cred: input.credential || input.account,
        endpoints: input.endpoints,
        calendarHost: prev?.calendarHost || null,
      });
      return { bindingId };
    },
    async connectCalendar({ account, host }) {
      drawCounter += 1;
      const bindingId = `vb-cal-${drawCounter}`;
      const prev = storedBindings.get(account);
      storedBindings.set(account, {
        ...prev,
        bindingId,
        calendarHost: host,
        endpoints: [...(prev?.endpoints || []), { host, port: 443, starttls: false }],
      });
      return { bindingId };
    },
  };
  storedBindings.set('work', {
    bindingId: 'vb-kept-1',
    cred: 'work',
    endpoints: [
      { host: SERVERS.imap.host, port: SERVERS.imap.port, starttls: false },
      { host: SERVERS.smtp.host, port: SERVERS.smtp.port, starttls: false },
    ],
    calendarHost: null,
  });
  const calActions = new MailActions({
    tcp: calTcp,
    db,
    sync: { stopIdle() {}, startIdle() {} },
    outbox: {},
    uiActions: [],
  });
  const calGrant = await calActions.mailConnectCalDav({ account: 'work', host: 'caldav.example.test' });
  assert.equal(db.getAccount('work')?.vaultBindingId, calGrant.bindingId);
  await calActions.mailAccountRegister({
    id: 'work',
    email: 'alice@example.test',
    displayName: 'Alice With Calendar',
    authKind: 'app_password',
    vaultAccountLabel: 'work',
    vaultBindingId: '',
    ...SERVERS,
  });
  assert.equal(
    db.getAccount('work')?.vaultBindingId,
    calGrant.bindingId,
    'display-name save with Calendar connected must keep Calendar bindingId',
  );
  assert.equal(storedBindings.get('work')?.calendarHost, 'caldav.example.test');
  assert.equal(
    db.db.prepare('SELECT subject FROM messages WHERE id = ?').get('msg-1')?.subject,
    'Keep me cached',
    'display-name save with Calendar connected must keep cached mail',
  );
  assert.equal(db.listPendingOps('work').length, 1, 'display-name save with Calendar connected must keep pending ops');

  // (e) Remove account revokes binding and adding the same label again succeeds (even if an orphaned
  //     row existed in kernel, Mail omits expectedBindingId when no live Mail DB row holds the label).
  calActions.mailAccountRemove({ accountId: 'work' });
  assert.equal(db.getAccount('work'), null);
  const readded = await calActions.mailAccountRegister({
    id: 'work',
    email: 'alice@example.test',
    displayName: 'Alice Again',
    authKind: 'app_password',
    vaultAccountLabel: 'work',
    vaultBindingId: '',
    ...SERVERS,
  });
  assert.equal(readded.account.displayName, 'Alice Again');
  db.close();
});

test('row 3134 point 2: second mailbox cannot take over an older acc-* account Vault label', async (t) => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'mail-legacy-label-'));
  t.after(() => fs.rmSync(dir, { recursive: true, force: true }));
  const db = new MailDatabase(dir);
  let connectCalled = 0;
  const tcp = {
    async connectAccount() {
      connectCalled += 1;
      return { bindingId: 'vb-hijacked' };
    },
  };
  const actions = new MailActions({ tcp, db, sync: null, outbox: {}, uiActions: [] });

  // Older account whose id is acc-... while its vaultAccountLabel is 'work'.
  db.upsertAccount({
    id: 'acc-legacy-01',
    email: 'old@example.test',
    displayName: 'Old Owner',
    color: '#2563eb',
    authKind: 'app_password',
    vaultAccountLabel: 'work',
    vaultBindingId: 'vb-old-owner',
    providerId: 'generic',
    imap: SERVERS.imap,
    smtp: SERVERS.smtp,
  });

  await assert.rejects(
    actions.mailAccountRegister({
      id: 'work',
      email: 'second@example.test',
      displayName: 'Second',
      authKind: 'app_password',
      vaultAccountLabel: 'work',
      vaultBindingId: '',
      imap: { ...SERVERS.imap, username: 'second@example.test' },
      smtp: { ...SERVERS.smtp, username: 'second@example.test' },
    }),
    {
      code: 'LABEL_IN_USE',
      message: '"work" is already the Vault label of old@example.test. Choose another label for second@example.test.',
    },
  );
  assert.equal(connectCalled, 0, 'tcp.connectAccount must never run when Vault label belongs to an acc-* account');
  assert.equal(db.getAccount('acc-legacy-01')?.vaultBindingId, 'vb-old-owner', 'older account binding must stay untouched');
  assert.equal(db.getAccount('work'), null, 'second mailbox must not be saved');
  db.close();
});

test('row 3134 point 3: mailAccountRegisterPreview names the Vault label and chosen Vault entry', (t) => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'mail-preview-'));
  t.after(() => fs.rmSync(dir, { recursive: true, force: true }));
  const db = new MailDatabase(dir);
  const actions = new MailActions({ db, sync: null, outbox: {}, uiActions: [] });
  const preview = actions.mailAccountRegisterPreview({
    id: 'work',
    email: 'alice@example.test',
    vaultAccountLabel: 'work-mail',
    vaultCredentialId: 'owner-abcdef0123456789abcdef0123456789',
    imap: SERVERS.imap,
    smtp: SERVERS.smtp,
  });
  const byLabel = Object.fromEntries(preview.rows.map((r) => [r.label, r.value]));
  assert.equal(byLabel['Name in Vault'], 'work-mail');
  assert.equal(byLabel['Vault entry'], 'owner-abcdef0123456789abcdef0123456789');
  db.close();
});

test('row 3134: another account id cannot take over a living account label even with the same email', async (t) => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'mail-same-email-label-'));
  t.after(() => fs.rmSync(dir, { recursive: true, force: true }));
  const db = new MailDatabase(dir);
  let connectCalled = 0;
  const tcp = {
    async connectAccount() {
      connectCalled += 1;
      return { bindingId: 'vb-duplicate-takeover' };
    },
  };
  const actions = new MailActions({ tcp, db, sync: { stopIdle() {}, startIdle() {} }, outbox: {}, uiActions: [] });
  db.upsertAccount({
    id: 'acc-legacy-same-email',
    email: 'alice@example.test',
    displayName: 'Alice Legacy',
    color: '#2563eb',
    authKind: 'app_password',
    vaultAccountLabel: 'work',
    vaultBindingId: 'vb-legacy-owner',
    providerId: 'generic',
    imap: SERVERS.imap,
    smtp: SERVERS.smtp,
  });

  await assert.rejects(
    actions.mailAccountRegister({
      id: 'work',
      email: 'alice@example.test',
      displayName: 'Alice Duplicate Id',
      authKind: 'app_password',
      vaultAccountLabel: 'work',
      vaultBindingId: '',
      imap: SERVERS.imap,
      smtp: SERVERS.smtp,
    }),
    { code: 'LABEL_IN_USE' },
  );
  assert.equal(connectCalled, 0, 'tcp.connectAccount must never run when another living account id owns the label');
  assert.equal(db.getAccount('acc-legacy-same-email')?.vaultBindingId, 'vb-legacy-owner');
  assert.equal(db.getAccount('work'), null);
  db.close();
});
