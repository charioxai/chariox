// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { describe, it } from 'node:test';
import { MailActions } from '../runtime/actions.mjs';
import { MailDatabase } from '../runtime/db.mjs';
import { MailOutboxService } from '../runtime/outbox.mjs';
import { MailSyncEngine } from '../runtime/sync-engine.mjs';
import { accountTrouble } from '../ui/components/utils.mjs';
import { inChrome, startPackedMail } from './app-host.mjs';

function makeTempDir(prefix = 'chariox-mail-r2489-') {
  return fs.mkdtempSync(path.join(os.tmpdir(), prefix));
}

function registerGoogleAccount(db, { id = 'miguel', email = 'alice@gmail.com' } = {}) {
  return db.upsertAccount({
    id,
    email,
    displayName: 'Alice',
    authKind: 'oauth2',
    vaultAccountLabel: id,
    vaultBindingId: 'vb-1',
    providerId: 'google',
    imap: { host: 'imap.gmail.com', port: 993, tls: true, starttls: false, username: email },
    smtp: { host: 'smtp.gmail.com', port: 465, tls: true, starttls: false, username: email },
  });
}

function makeFakeImap({ failWith = null } = {}) {
  return {
    usable: true,
    capabilities: new Set(),
    async connect() {
      if (failWith) throw failWith;
    },
    async list() {
      return [];
    },
    async logout() {},
    close() {},
  };
}

describe('Row 2489: ended sign-in notice and agent warning', () => {
  it('raises one notice naming the account when a sign-in ends, never spams across polls or restart, and clears on reconnect or removal', async () => {
    const dir = makeTempDir();
    try {
      const db = new MailDatabase(dir);
      const acc = registerGoogleAccount(db, { id: 'work', email: 'alice@gmail.com' });
      const raised = [];
      const cleared = [];
      const notifications = {
        async raise(payload) {
          raised.push(payload);
          return { cardId: `card-${raised.length}` };
        },
        async clear(ids) {
          cleared.push(ids);
          return { cleared: ids.length };
        },
      };

      let imapError = Object.assign(new Error('invalid_grant: Token has been expired or revoked'), {
        code: 'reauth_required',
      });
      const makeSync = (database) =>
        new MailSyncEngine({
          db: database,
          notifications,
          createImapClient: () => makeFakeImap({ failWith: imapError }),
        });

      const sync = makeSync(db);
      // 1. First failed sync raises exactly one notice naming the account and targeting sign-in.
      await assert.rejects(() => sync.syncAccount(acc.id), (err) => err.code === 'reauth_required');
      assert.equal(raised.length, 1, 'must raise one notice when sign-in ends');
      assert.equal(raised[0].itemId, 'sign-in:work');
      assert.ok(!/[\r\n]/.test(raised[0].title), 'notice title must be single-line');
      assert.match(raised[0].title, /alice@gmail\.com/);
      assert.match(raised[0].body, /alice@gmail\.com/);
      assert.deepEqual(raised[0].itemData, {
        action: 'sign_in',
        accountId: 'work',
        email: 'alice@gmail.com',
      });

      // 2. Subsequent poll failures do NOT re-raise the notice.
      await assert.rejects(() => sync.syncAccount(acc.id), (err) => err.code === 'reauth_required');
      assert.equal(raised.length, 1, 'repeated sync failures must not spam notices');

      // 3. Restarting the Mail worker on the same DB does NOT re-raise the notice.
      db.close();
      const db2 = new MailDatabase(dir);
      const sync2 = makeSync(db2);
      await assert.rejects(() => sync2.syncAccount(acc.id), (err) => err.code === 'reauth_required');
      assert.equal(raised.length, 1, 'restarted worker must not re-raise notice for already-ended sign-in');

      // 4. Reconnecting clears the notice; if it expires again later, one fresh notice is raised.
      imapError = null;
      const okRes = await sync2.syncAccount(acc.id);
      assert.equal(okRes.ok, true);
      assert.ok(
        cleared.some((ids) => ids.includes('sign-in:work')),
        'reconnecting must clear the sign-in notice',
      );

      sync2.closeAllSyncClients();
      imapError = Object.assign(new Error('invalid_grant'), { code: 'reauth_required' });
      await assert.rejects(() => sync2.syncAccount(acc.id), (err) => err.code === 'reauth_required');
      assert.equal(raised.length, 2, 'a fresh expiry after reconnect must raise one new notice');

      // 5. Removing the account clears any active sign-in notice.
      const actions = new MailActions({ db: db2, sync: sync2, notifications });
      cleared.length = 0;
      actions.mailAccountRemove({ accountId: acc.id });
      assert.ok(
        cleared.some((ids) => ids.includes('sign-in:work')),
        'removing an account must clear its sign-in notice',
      );

      db2.close();
    } finally {
      fs.rmSync(dir, { recursive: true, force: true });
    }
  });

  it('also raises one notice and marks the account when SMTP send first discovers reauth_required', async () => {
    const dir = makeTempDir();
    try {
      const db = new MailDatabase(dir);
      const acc = registerGoogleAccount(db, { id: 'smtp-acct', email: 'bob@gmail.com' });
      const raised = [];
      const notifications = {
        async raise(payload) {
          raised.push(payload);
          return { cardId: `card-${raised.length}` };
        },
        async clear() {
          return { cleared: 0 };
        },
      };
      const outbox = new MailOutboxService({
        db,
        notifications,
        createSmtpTransport: () => ({
          authState: {},
          transporter: {
            async sendMail() {
              throw Object.assign(new Error('Sign-in session expired or was revoked'), {
                code: 'reauth_required',
              });
            },
            close() {},
          },
        }),
      });
      const actions = new MailActions({ db, outbox, notifications });
      const draft = actions.mailDraft({
        accountId: acc.id,
        to: ['carol@example.com'],
        subject: 'Hello',
        textBody: 'Hi',
        openCompose: false,
      });
      const res = await actions.mailSend(draft.sendSnapshot);
      assert.equal(res.sent, false);
      assert.equal(db.getAccount(acc.id).status, 'error');
      assert.equal(db.getAccount(acc.id).lastErrorCode, 'reauth_required');
      assert.equal(raised.length, 1);
      assert.equal(raised[0].itemId, 'sign-in:smtp-acct');
      assert.match(raised[0].title, /bob@gmail\.com/);

      // Second send retry does not spam.
      await outbox.reconcileOutbox({ retryQueued: true, ignoreBackoff: true });
      assert.equal(raised.length, 1);

      db.close();
    } finally {
      fs.rmSync(dir, { recursive: true, force: true });
    }
  });

  it('tells an agent before it writes the mail (mail_accounts, mail_draft, mail_send_preview)', () => {
    const dir = makeTempDir();
    try {
      const db = new MailDatabase(dir);
      const acc = registerGoogleAccount(db, { id: 'work', email: 'alice@gmail.com' });
      db.setAccountStatus(acc.id, 'error', 'reauth_required');
      const actions = new MailActions({ db });

      // 1. Before writing: mail_accounts reports signInEnded, sendPermitted=false, and plain next step.
      const [listed] = actions.mailAccounts().accounts;
      assert.equal(listed.status, 'error');
      assert.equal(listed.lastErrorCode, 'reauth_required');
      assert.equal(listed.signInEnded, true);
      assert.equal(listed.sendPermitted, false);
      assert.match(listed.next, /alice@gmail\.com/);
      assert.match(listed.next, /mail_sign_in/);

      // 2. If an agent calls mail_draft anyway, it still hears signInEnded + next before sending.
      const draft = actions.mailDraft({
        accountId: acc.id,
        to: ['bob@example.com'],
        subject: 'Update',
        textBody: 'Body text',
      });
      assert.equal(draft.signInEnded, true);
      assert.equal(draft.errorCode, 'reauth_required');
      assert.match(draft.next, /alice@gmail\.com/);

      // 3. Confirmation preview also flags the ended sign-in.
      const preview = actions.mailSendPreview({
        ...draft.sendSnapshot,
        accountId: acc.id,
      });
      assert.ok(
        preview.rows.some((row) => /alice@gmail\.com/.test(row.value) && /sign-in ended/i.test(row.value)),
        `expected sign-in ended warning row, got: ${JSON.stringify(preview.rows)}`,
      );

      // 4. Once reconnected, mail_accounts reports signed in again with no warning.
      db.setAccountStatus(acc.id, 'connected', null);
      const [healthy] = actions.mailAccounts().accounts;
      assert.equal(healthy.signInEnded, false);
      assert.equal(healthy.sendPermitted, true);
      assert.equal(healthy.next, undefined);
      const cleanDraft = actions.mailDraft({
        accountId: acc.id,
        to: ['bob@example.com'],
        subject: 'Update 2',
        textBody: 'Body text',
      });
      assert.equal(cleanDraft.signInEnded, undefined);

      db.close();
    } finally {
      fs.rmSync(dir, { recursive: true, force: true });
    }
  });

  it('tapping the notice opens Mail directly to sign-in for that account', inChrome, async (t) => {
    const expiredAccount = {
      id: 'work',
      email: 'alice@gmail.com',
      displayName: 'Alice',
      color: '#2563eb',
      provider: 'google',
      authKind: 'oauth2',
      vaultAccountLabel: 'work',
      status: 'error',
      lastErrorCode: 'reauth_required',
      imap: { host: 'imap.gmail.com', port: 993 },
      smtp: { host: 'smtp.gmail.com', port: 465 },
    };
    const host = await startPackedMail({}, { accounts: [expiredAccount] });
    t.after(() => host.stop());

    const { page, mail, calls } = await host.open(t);
    // Simulate the exact navigation ui-shell dispatches when the person taps the notice.
    await page.evaluate(() => {
      window.answers['chariox.oauth.start'] = () => ({ flow_id: 'flow-r2489', status: 'pending' });
      window.answers['chariox.oauth.status'] = () => ({ flow_id: 'flow-r2489', status: 'pending' });
      window.answers['chariox.oauth.cancel'] = () => ({ flow_id: 'flow-r2489', status: 'cancelled' });
      return window.shown.navigate({
        route: '/item',
        params: {
          itemId: 'sign-in:work',
          action: 'sign_in',
          accountId: 'work',
          email: 'alice@gmail.com',
        },
      });
    });

    await mail.locator('#settings-modal:not(.hidden)').waitFor({ timeout: 3000 });
    const emailVal = await mail.locator('#settings-panel-setup input[type="email"]').inputValue();
    assert.equal(emailVal, 'alice@gmail.com');
    const signInBtn = mail.locator('#settings-panel-setup [data-setup-action="oauth"]');
    await signInBtn.waitFor({ state: 'visible', timeout: 3000 });
    assert.equal((await signInBtn.innerText()).trim(), 'Sign in with Google');

    await signInBtn.click();
    await page.waitForFunction(() => window.calls.some(([method]) => method === 'chariox.oauth.start'), null, {
      timeout: 3000,
    });
    const [started] = await calls('chariox.oauth.start');
    assert.equal(started.sign_in, 'google');
    assert.equal(started.email, 'alice@gmail.com');
    assert.equal(started.account, 'work');
  });

  it('puts "Sign in again" behind the red line and at the top of Accounts tab, and renews an acc-* account in place without duplicating it', inChrome, async (t) => {
    const legacyAccount = {
      id: 'acc-alice-gmail-com',
      email: 'alice@gmail.com',
      displayName: 'Alice',
      color: '#2563eb',
      provider: 'google',
      authKind: 'oauth2',
      vaultAccountLabel: 'alice',
      status: 'error',
      lastErrorCode: 'reauth_required',
      imap: { host: 'imap.gmail.com', port: 993 },
      smtp: { host: 'smtp.gmail.com', port: 465 },
    };

    // 1. Red line opens Setup directly with "Sign in again" (not Accounts tab).
    const trouble = accountTrouble(legacyAccount);
    assert.equal(trouble.action, 'Sign in again');
    assert.equal(trouble.opens, 'setup');

    const host = await startPackedMail({}, { accounts: [legacyAccount] });
    t.after(() => host.stop());
    const { page, mail, calls } = await host.open(t);

    // 2. Red line button in real packed Mail reads "Sign in again" and opens Setup prefilled.
    const bannerBtn = mail.locator('#btn-banner-action');
    await bannerBtn.waitFor({ state: 'visible', timeout: 3000 });
    assert.equal((await bannerBtn.innerText()).trim(), 'Sign in again');
    await bannerBtn.click();
    await mail.locator('#settings-modal:not(.hidden)').waitFor({ timeout: 3000 });
    assert.equal(await mail.locator('#settings-panel-setup input[type="email"]').inputValue(), 'alice@gmail.com');

    // 3. Accounts tab shows "Sign in again" right at the top (above name/signature fields) and opens Setup prefilled.
    await mail.locator('#settings-tabs button[data-settings-tab="accounts"]').click();
    const topPositions = await mail.evaluate(() => {
      const panel = document.getElementById('settings-panel-accounts');
      const again = [...panel.querySelectorAll('button')].find((b) => b.textContent.trim() === 'Sign in again');
      const nameInput = panel.querySelector('input[type="text"]');
      return {
        found: Boolean(again),
        aboveNameField: Boolean(again && nameInput && again.getBoundingClientRect().top < nameInput.getBoundingClientRect().top),
      };
    });
    assert.equal(topPositions.found, true, 'Accounts tab must show Sign in again button');
    assert.equal(topPositions.aboveNameField, true, 'Sign in again button must appear above identity fields so it is visible without scrolling on a phone');

    await mail.locator('#settings-panel-accounts button', { hasText: 'Sign in again' }).click();
    assert.equal(await mail.locator('#settings-panel-setup input[type="email"]').inputValue(), 'alice@gmail.com');

    // 4. Completing sign-in preserves existing legacy id ('acc-alice-gmail-com') instead of creating a second account.
    await page.evaluate(() => {
      window.answers['chariox.oauth.start'] = () => ({ flow_id: 'flow-renew', status: 'pending' });
      window.answers['chariox.oauth.status'] = () => ({
        flow_id: 'flow-renew',
        status: 'completed',
        binding_status: 'bound',
        bound_account: { account: 'alice', vault_binding_id: 'vb-renewed' },
      });
    });
    await mail.locator('#settings-panel-setup [data-setup-action="oauth"]').click();
    await page.waitForFunction(() => window.calls.some(([method]) => method === 'mail_account_register'), null, {
      timeout: 5000,
    });
    const [registered] = await calls('mail_account_register');
    assert.equal(registered.id, 'acc-alice-gmail-com', 'must update existing account id in place, never create a duplicate');
    assert.equal(registered.vaultAccountLabel, 'alice');
    assert.equal(registered.vaultBindingId, 'vb-renewed');
  });

  it('lets an agent start sign-in again for an existing custom-domain account by email alone with no confirmation step', async () => {
    const dir = makeTempDir();
    try {
      const db = new MailDatabase(dir);
      db.upsertAccount({
        id: 'acc-alice-company-example',
        email: 'alice@company.example',
        displayName: 'Alice',
        authKind: 'oauth2',
        vaultAccountLabel: 'alice-work',
        vaultBindingId: 'vb-old',
        providerId: 'google',
        imap: { host: 'imap.gmail.com', port: 993, tls: true, starttls: false, username: 'alice@company.example' },
        smtp: { host: 'smtp.gmail.com', port: 465, tls: true, starttls: false, username: 'alice@company.example' },
      });
      db.setAccountStatus('acc-alice-company-example', 'error', 'reauth_required');
      const started = [];
      const tcp = {
        async startSignIn(input) {
          started.push(input);
          return { flowId: 'flow-custom-1' };
        },
        async signInResult() {
          return { status: 'connected', bindingId: 'vb-new-custom' };
        },
      };
      const actions = new MailActions({ db, tcp });
      const res = await actions.mailSignIn({ email: 'alice@company.example' });
      assert.equal(res.status, 'waiting_for_person');
      assert.deepEqual(started, [{ signIn: 'google', account: 'alice-work', email: 'alice@company.example' }]);
      await new Promise((r) => setTimeout(r, 30));
      assert.equal(db.listAccounts().length, 1);
      assert.equal(db.listAccounts()[0].id, 'acc-alice-company-example');
      assert.equal(db.listAccounts()[0].vaultBindingId, 'vb-new-custom');
      db.close();
    } finally {
      fs.rmSync(dir, { recursive: true, force: true });
    }
  });

  it('auto-sends waiting OAuth2 mail once after IMAP accepts the renewed sign-in for the same address, and never twice', async () => {
    const dir = makeTempDir();
    try {
      const db = new MailDatabase(dir);
      const acc = registerGoogleAccount(db, { id: 'work', email: 'alice@gmail.com' });
      let currentBinding = 'vb-1';
      let tokenValid = false;
      const smtpSent = [];

      let outbox;
      const sync = new MailSyncEngine({
        db,
        onReconnect: () => {
          outbox.reconcileOutbox({ retryQueued: true, ignoreBackoff: true }).catch(() => {});
        },
        createImapClient: (account, opts) => ({
          usable: true,
          capabilities: new Set(),
          mailbox: { path: 'INBOX', uidValidity: 1, uidNext: 1, exists: 0, highestModseq: '1' },
          async connect() {
            if (opts?.expectedBindingId && opts.expectedBindingId !== currentBinding) {
              throw Object.assign(new Error('BINDING_MISMATCH'), { code: 'BINDING_MISMATCH' });
            }
            if (!tokenValid) throw Object.assign(new Error('invalid_grant'), { code: 'reauth_required' });
          },
          async list() {
            return [{ path: 'INBOX', delimiter: '/', specialUse: '\\Inbox', flags: new Set() }];
          },
          async getMailboxLock() {
            return { release() {} };
          },
          async search() {
            return [];
          },
          async *fetch() {},
          async logout() {},
          close() {},
        }),
      });
      sync.startIdle = () => {};
      sync.startPeriodicPoll = () => {};
      outbox = new MailOutboxService({
        db,
        createSmtpTransport: (account, opts) => ({
          authState: {},
          transporter: {
            async sendMail(mailOptions) {
              if (opts?.expectedBindingId && opts.expectedBindingId !== currentBinding) {
                throw Object.assign(new Error('BINDING_MISMATCH'), { code: 'BINDING_MISMATCH' });
              }
              if (!tokenValid) throw Object.assign(new Error('invalid_grant'), { code: 'reauth_required' });
              smtpSent.push({ to: mailOptions.to, subject: mailOptions.subject, binding: opts?.expectedBindingId });
              return { messageId: mailOptions.messageId, accepted: mailOptions.to, rejected: [] };
            },
            close() {},
          },
        }),
      });
      const actions = new MailActions({ db, sync, outbox });

      // Queue mail while expired under vb-1
      const draft = actions.mailDraft({
        accountId: acc.id,
        to: ['bob@example.com'],
        subject: 'Waiting on Google sign-in',
        textBody: 'Send once renewed',
        openCompose: false,
      });
      const firstSend = await actions.mailSend(draft.sendSnapshot);
      assert.equal(firstSend.sent, false);
      assert.equal(firstSend.status, 'queued');
      assert.equal(smtpSent.length, 0);

      // Renew Google sign-in for the SAME address with new binding vb-2, accepted by IMAP.
      currentBinding = 'vb-2';
      tokenValid = true;
      await actions.mailAccountRegister({
        id: acc.id,
        email: 'alice@gmail.com',
        displayName: 'Alice',
        authKind: 'oauth2',
        vaultAccountLabel: acc.id,
        vaultBindingId: 'vb-2',
        providerId: 'google',
        imap: acc.imap,
        smtp: acc.smtp,
      });
      await new Promise((r) => setTimeout(r, 80));

      // Concurrent / follow-up reconcile must never send a second time.
      await Promise.all([
        outbox.reconcileOutbox({ retryQueued: true, ignoreBackoff: true }),
        outbox.reconcileOutbox({ retryQueued: true, ignoreBackoff: true }),
      ]);
      assert.equal(smtpSent.length, 1, 'same-address verified OAuth2 renewal must send waiting mail exactly once');
      assert.equal(smtpSent[0].binding, 'vb-2');
      assert.equal(db.getOutboxRow(firstSend.outboxId).status, 'sent');
      db.close();
    } finally {
      fs.rmSync(dir, { recursive: true, force: true });
    }
  });

  it('holds waiting mail (0 sent) when another mailbox is behind the OAuth2 sign-in, when the server refuses, or when address/authKind differs', async () => {
    for (const scenario of ['other_mailbox', 'server_refused', 'different_address', 'app_password']) {
      const dir = makeTempDir(`chariox-mail-rebind-${scenario}-`);
      try {
        const db = new MailDatabase(dir);
        const isPassword = scenario === 'app_password';
        db.upsertAccount({
          id: 'work',
          email: 'alice@gmail.com',
          displayName: 'Alice',
          authKind: isPassword ? 'app_password' : 'oauth2',
          vaultAccountLabel: 'work',
          vaultBindingId: 'vb-1',
          providerId: isPassword ? 'generic' : 'google',
          imap: { host: 'imap.gmail.com', port: 993, tls: true, starttls: false, username: 'alice@gmail.com' },
          smtp: { host: 'smtp.gmail.com', port: 465, tls: true, starttls: false, username: 'alice@gmail.com' },
        });
        let smtpCalls = 0;
        const outbox = new MailOutboxService({
          db,
          createSmtpTransport: () => ({
            authState: {},
            transporter: {
              async sendMail(opts) {
                smtpCalls += 1;
                return { messageId: opts.messageId, accepted: opts.to, rejected: [] };
              },
              close() {},
            },
          }),
        });
        const sync = new MailSyncEngine({
          db,
          createImapClient: () => ({
            usable: true,
            capabilities: new Set(),
            async connect() {
              if (scenario === 'other_mailbox') {
                throw Object.assign(new Error('AUTHENTICATIONFAILED Invalid credentials'), { code: 'EAUTH' });
              }
              if (scenario === 'server_refused') {
                throw Object.assign(new Error('ECONNREFUSED'), { code: 'ECONNREFUSED' });
              }
            },
            async list() {
              return [];
            },
            async logout() {},
            close() {},
          }),
        });
        sync.startIdle = () => {};
        sync.startPeriodicPoll = () => {};
        const actions = new MailActions({ db, sync, outbox });

        const draft = actions.mailDraft({
          accountId: 'work',
          to: ['bob@example.com'],
          subject: `Queued ${scenario}`,
          textBody: 'Must stay held',
          openCompose: false,
        });
        db.enqueueOutbox({
          id: 'o-hold',
          accountId: 'work',
          identityId: 'id-work-default',
          vaultBindingId: 'vb-1',
          snapshot: draft.sendSnapshot,
          messageDigest: draft.sendSnapshot.messageDigest,
          rfc822MessageId: `<hold-${scenario}@gmail.com>`,
          status: 'queued',
        });

        // Rebind to vb-2 (with different email for different_address scenario)
        const nextEmail = scenario === 'different_address' ? 'other@gmail.com' : 'alice@gmail.com';
        db.upsertAccount({
          id: 'work',
          email: nextEmail,
          displayName: 'Alice',
          authKind: isPassword ? 'app_password' : 'oauth2',
          vaultAccountLabel: 'work',
          vaultBindingId: 'vb-2',
          providerId: isPassword ? 'generic' : 'google',
          imap: { host: 'imap.gmail.com', port: 993, tls: true, starttls: false, username: nextEmail },
          smtp: { host: 'smtp.gmail.com', port: 465, tls: true, starttls: false, username: nextEmail },
        });
        await sync.syncAccount('work').catch(() => {});

        const res = await outbox.dispatchOutboxRow('o-hold');
        assert.equal(res.status, 'paused_rebind', `${scenario} must stay paused_rebind`);
        assert.equal(res.errorCode, 'ACCOUNT_REBOUND', `${scenario} must report ACCOUNT_REBOUND`);
        assert.equal(smtpCalls, 0, `${scenario} must send 0 emails`);
        db.close();
      } finally {
        fs.rmSync(dir, { recursive: true, force: true });
      }
    }
  });

  it('keeps an OAuth2 outbox item queued when SMTP rejects XOAUTH2 with 535/EAUTH, then auto-sends once after verified re-sign-in', async () => {
    const dir = makeTempDir();
    try {
      const db = new MailDatabase(dir);
      registerGoogleAccount(db, { id: 'work', email: 'alice@gmail.com' });
      let smtpMode = 'reject_535';
      const sentMessages = [];
      const outbox = new MailOutboxService({
        db,
        tcp: {},
        createSmtpTransport: () => ({
          transporter: {
            async sendMail(opts) {
              if (smtpMode === 'reject_535') {
                throw Object.assign(new Error('Invalid login: 535 5.7.8 Username and Password not accepted'), {
                  code: 'EAUTH',
                  responseCode: 535,
                });
              }
              sentMessages.push(opts);
              return { messageId: opts.messageId, accepted: ['bob@example.com'], rejected: [] };
            },
            close() {},
          },
          authState: {},
        }),
      });
      let syncRef;
      const sync = new MailSyncEngine({
        db,
        onReconnect: () => {
          syncRef = outbox.reconcileOutbox({ retryQueued: true, ignoreBackoff: true });
        },
        createImapClient: () => makeFakeImap(),
      });
      const actions = new MailActions({ db, sync, outbox });
      const draft = actions.mailDraft({
        accountId: 'work',
        to: ['bob@example.com'],
        subject: 'Queued across 535 XOAUTH2',
        textBody: 'Wait for Google sign-in',
        openCompose: false,
      });

      const first = await actions.mailSend(draft.sendSnapshot);
      assert.equal(first.status, 'queued', 'OAuth2 535/EAUTH must stay queued, not permanent failed');
      assert.equal(db.getOutboxRow(first.outboxId).lastErrorCode, 'sign_in_refused');
      assert.equal(sentMessages.length, 0);

      // Renew OAuth2 binding on same address and verify via IMAP.
      smtpMode = 'accept';
      db.upsertAccount({
        id: 'work',
        email: 'alice@gmail.com',
        displayName: 'Alice',
        authKind: 'oauth2',
        vaultAccountLabel: 'work',
        vaultBindingId: 'vb-2',
        providerId: 'google',
        imap: { host: 'imap.gmail.com', port: 993, tls: true, starttls: false, username: 'alice@gmail.com' },
        smtp: { host: 'smtp.gmail.com', port: 465, tls: true, starttls: false, username: 'alice@gmail.com' },
      });
      await sync.syncAccount('work');
      await syncRef;

      assert.equal(sentMessages.length, 1, 'must auto-send once after verified same-address re-sign-in');
      assert.equal(db.getOutboxRow(first.outboxId).status, 'sent');
      db.close();
    } finally {
      fs.rmSync(dir, { recursive: true, force: true });
    }
  });

  it('auto-sends verified OAuth2 outbox even while follow-up sync is running, and never overwrites uncertain/drafted/sent rows', async () => {
    const dir = makeTempDir();
    try {
      const db = new MailDatabase(dir);
      registerGoogleAccount(db, { id: 'work', email: 'alice@gmail.com' });
      let smtpCalls = 0;
      const outbox = new MailOutboxService({
        db,
        tcp: {},
        createSmtpTransport: () => ({
          transporter: {
            async sendMail(opts) {
              smtpCalls += 1;
              return { messageId: opts.messageId, accepted: ['bob@example.com'], rejected: [] };
            },
            close() {},
          },
          authState: {},
        }),
      });
      const sync = new MailSyncEngine({ db, createImapClient: () => makeFakeImap() });
      const actions = new MailActions({ db, sync, outbox });
      const draft = actions.mailDraft({
        accountId: 'work',
        to: ['bob@example.com'],
        subject: 'Status guard check',
        textBody: 'Body',
        openCompose: false,
      });

      const enqueue = (id, status) =>
        db.enqueueOutbox({
          id,
          accountId: 'work',
          identityId: 'id-work-default',
          vaultBindingId: 'vb-1',
          snapshot: draft.sendSnapshot,
          messageDigest: draft.sendSnapshot.messageDigest,
          rfc822MessageId: `<${id}@gmail.com>`,
          status,
        });
      enqueue('o-syncing', 'queued');
      enqueue('o-uncertain', 'uncertain');
      enqueue('o-drafted', 'drafted');
      enqueue('o-sent', 'sent');

      // Rebind to vb-2, mark vb-2 verified, then simulate follow-up sync setting status='syncing'.
      db.upsertAccount({
        id: 'work',
        email: 'alice@gmail.com',
        displayName: 'Alice',
        authKind: 'oauth2',
        vaultAccountLabel: 'work',
        vaultBindingId: 'vb-2',
        providerId: 'google',
        imap: { host: 'imap.gmail.com', port: 993, tls: true, starttls: false, username: 'alice@gmail.com' },
        smtp: { host: 'smtp.gmail.com', port: 465, tls: true, starttls: false, username: 'alice@gmail.com' },
      });
      db.markBindingVerified('work', 'vb-2');
      db.setAccountStatus('work', 'syncing', null);

      // 1. Queued item must auto-send even while account.status === 'syncing' (never paused_rebind).
      const queuedRes = await outbox.dispatchOutboxRow('o-syncing');
      assert.equal(queuedRes.status, 'sent');
      assert.equal(smtpCalls, 1);

      // 2. Uncertain (allowUncertain=false), drafted, and sent rows must keep their status and send 0.
      const uncRes = await outbox.dispatchOutboxRow('o-uncertain', { retryRejectedOnly: true, allowUncertain: false });
      assert.equal(uncRes.skippedConcurrent, true);
      assert.equal(db.getOutboxRow('o-uncertain').status, 'uncertain');

      const draftRes = await outbox.dispatchOutboxRow('o-drafted');
      assert.equal(draftRes.skippedConcurrent, true);
      assert.equal(db.getOutboxRow('o-drafted').status, 'drafted');

      const sentRes = await outbox.dispatchOutboxRow('o-sent');
      assert.equal(sentRes.skippedConcurrent, true);
      assert.equal(db.getOutboxRow('o-sent').status, 'sent');
      assert.equal(smtpCalls, 1, 'must never re-send uncertain, drafted, or sent rows');

      db.close();
    } finally {
      fs.rmSync(dir, { recursive: true, force: true });
    }
  });

  it('preserves sign-in-ended error code across transient network errors so the notice is not re-raised', async () => {
    const dir = makeTempDir();
    try {
      const db = new MailDatabase(dir);
      registerGoogleAccount(db, { id: 'work', email: 'alice@gmail.com' });
      const raised = [];
      let nextErr = Object.assign(new Error('invalid_grant'), { code: 'reauth_required' });
      const sync = new MailSyncEngine({
        db,
        notifications: {
          async raise(payload) {
            raised.push(payload);
            return { cardId: `card-${raised.length}` };
          },
          async clear() {},
        },
        createImapClient: () => makeFakeImap({ failWith: nextErr }),
      });

      await assert.rejects(() => sync.syncAccount('work'));
      assert.equal(raised.length, 1);

      // Transient network error while already in reauth_required keeps reauth_required.
      nextErr = Object.assign(new Error('ETIMEDOUT'), { code: 'ETIMEDOUT' });
      await assert.rejects(() => sync.syncAccount('work'));
      assert.equal(db.getAccount('work').lastErrorCode, 'reauth_required');

      // Next reauth_required once back online must NOT re-raise the notice.
      nextErr = Object.assign(new Error('invalid_grant'), { code: 'reauth_required' });
      await assert.rejects(() => sync.syncAccount('work'));
      assert.equal(raised.length, 1);
      db.close();
    } finally {
      fs.rmSync(dir, { recursive: true, force: true });
    }
  });
});
