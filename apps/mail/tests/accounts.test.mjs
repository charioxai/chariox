// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { after, before, test } from 'node:test';
import { MailActions } from '../runtime/actions.mjs';
import { MailDatabase } from '../runtime/db.mjs';
import { inChrome, startPackedMail } from './app-host.mjs';

test('a second mailbox never takes the place of the first', async (t) => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'mail-accounts-'));
  t.after(() => fs.rmSync(dir, { recursive: true, force: true }));
  const actions = new MailActions({ db: new MailDatabase(dir), sync: null, outbox: {}, uiActions: [] });
  const add = (email, displayName) => actions.mailAccountRegister({ id: 'alice', email, displayName, vaultAccountLabel: 'alice', imap: { host: 'imap.example.com', port: 993 }, smtp: { host: 'smtp.example.com', port: 465 } });
  await add('alice@example.com', 'Alice');
  await assert.rejects(add('alice@other.example', 'Alice'), { code: 'LABEL_IN_USE', message: '"alice" is already the Vault label of alice@example.com. Choose another label for alice@other.example.' });
  await add('Alice@Example.com', 'Alice B');
  assert.deepEqual(actions.mailAccounts().accounts.map(({ email, displayName }) => [email.toLowerCase(), displayName]), [['alice@example.com', 'Alice B']], 'the same mailbox is set up again');
});

test('row 3134: manual app_password registration binds its Vault entry before saving and fails closed if binding fails', async (t) => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'mail-manual-bind-'));
  t.after(() => fs.rmSync(dir, { recursive: true, force: true }));
  const connectCalls = [];
  const tcp = {
    async connectAccount(input) {
      connectCalls.push(input);
      if (input.account === 'missing-secret') {
        throw Object.assign(new Error('No Vault password named "missing-secret".'), { code: 'ACCOUNT_UNAVAILABLE' });
      }
      return { bindingId: 'vb-manual-0001' };
    },
  };
  const db = new MailDatabase(dir);
  const actions = new MailActions({ tcp, db, sync: null, outbox: {}, uiActions: [] });

  await assert.rejects(
    actions.mailAccountRegister({
      id: 'missing-secret',
      email: 'missing@example.test',
      displayName: 'Missing',
      authKind: 'app_password',
      vaultAccountLabel: 'missing-secret',
      vaultBindingId: '',
      imap: { host: '127.0.0.1', port: 993, tls: true, starttls: false, username: 'missing@example.test' },
      smtp: { host: '127.0.0.1', port: 465, tls: true, starttls: false, username: 'missing@example.test' },
    }),
    { code: 'ACCOUNT_UNAVAILABLE' },
  );
  assert.equal(db.getAccount('missing-secret'), null, 'failed Vault binding must not leave an unbound account saved');

  const res = await actions.mailAccountRegister({
    id: 'standin-mail',
    email: 'demo@example.test',
    displayName: 'Demo',
    authKind: 'app_password',
    vaultAccountLabel: 'standin-mail',
    vaultBindingId: '',
    imap: { host: '127.0.0.1', port: 993, tls: true, starttls: false, username: 'demo@example.test' },
    smtp: { host: '127.0.0.1', port: 465, tls: true, starttls: false, username: 'demo@example.test' },
  });
  assert.equal(connectCalls.length, 2);
  assert.deepEqual(connectCalls[1], {
    account: 'standin-mail',
    endpoints: [
      { host: '127.0.0.1', port: 993, starttls: false },
      { host: '127.0.0.1', port: 465, starttls: false },
    ],
  });
  assert.equal(res.account.vaultBindingId, 'vb-manual-0001');
  assert.equal(db.getAccount('standin-mail')?.vaultBindingId, 'vb-manual-0001');

  // Condition 3: an agent passing a 38-char canonical Vault ID forwards it to tcp.connectAccount.
  const ownerId = 'owner-0123456789abcdef0123456789abcdef';
  await actions.mailAccountRegister({
    id: 'agent-mail',
    email: 'agent@example.test',
    displayName: 'Agent',
    authKind: 'app_password',
    vaultAccountLabel: 'agent-mail',
    vaultCredentialId: ownerId,
    vaultBindingId: '',
    imap: { host: 'imap.example.test', port: 993, tls: true, starttls: false, username: 'agent@example.test' },
    smtp: { host: 'smtp.example.test', port: 465, tls: true, starttls: false, username: 'agent@example.test' },
  });
  assert.deepEqual(connectCalls[2], {
    account: 'agent-mail',
    credential: ownerId,
    endpoints: [
      { host: 'imap.example.test', port: 993, starttls: false },
      { host: 'smtp.example.test', port: 465, starttls: false },
    ],
  });
  db.close();
});

let packed;
before(async () => { packed = await startPackedMail({}, { accounts: [{ id: 'alice', email: 'alice@example.com', vaultAccountLabel: 'alice', displayName: 'Alice', color: '#2563eb', status: 'connected', authKind: 'password' }] }); });
after(() => packed?.stop());

test('a Vault label in use is refused in the form, before any sign-in starts', inChrome, async (t) => {
  const { page, mail, calls } = await packed.open(t);
  await mail.getByRole('button', { name: 'Add account' }).first().click();
  const form = mail.locator('#settings-panel-setup');
  const field = (label) => form.locator('label.field', { hasText: label }).locator('input, select').first();
  await form.locator('input[type=email]').fill('alice@other.example');
  await form.locator('summary.setup-manual-summary').click();
  await field('Name in Vault').fill('Alice');
  await form.getByRole('button', { name: /Sign in with Google/ }).click();
  await form.getByText('"alice" is already the Vault label of alice@example.com.').waitFor({ timeout: 2000 });
  await form.getByRole('button', { name: 'Save account' }).click();
  assert.deepEqual([await calls('chariox.oauth.start'), await calls('mail_account_register')], [[], []]);
  await field('Name in Vault').fill('alice-other');
  await form.getByRole('button', { name: 'Save account' }).click();
  await page.waitForFunction(() => window.calls.some(([method]) => method === 'mail_account_register'), null, { timeout: 2000 });
});

test('a new account is called connected only when its mail server let it in', inChrome, async (t) => {
  const { page, mail } = await packed.open(t);
  await page.evaluate(() => {
    const known = window.answers.view_state;
    const added = { id: 'ben', email: 'ben@example.net', displayName: 'ben@example.net', status: 'syncing', lastErrorCode: null };
    let revision = 1;
    const changes = [];
    window.answers.mail_account_register = () => { window.registered = true; return { account: added }; };
    window.answers.view_state = () => ({ ...known(), revision, accounts: [...known().accounts, ...(window.registered ? [added] : [])] });
    window.answers.view_changes = ({ since }) => ({ latest: revision, dropped: false, changes: changes.filter(({ seq }) => seq > since) });
    window.server = (kind, patch = {}) => { Object.assign(added, patch); revision += 1; changes.push({ seq: revision, delta: { kind, detail: { accountId: added.id } } }); };
  });
  await page.setViewportSize({ width: 1280, height: 480 }); // the form is longer than the window
  await mail.getByRole('button', { name: 'Add account' }).first().click();
  const form = mail.locator('#settings-panel-setup');
  await form.locator('input[type=email]').fill('ben@example.net');
  await form.locator('summary.setup-manual-summary').click();
  const save = form.getByRole('button', { name: 'Save account' });
  await save.click();
  await form.getByText('Connecting ben@example.net…').waitFor({ timeout: 2000 });
  await page.evaluate(() => window.server('sync_failed', { status: 'error', lastErrorCode: 'app_password_required' }));
  await form.getByText('The mail server did not accept the password.').waitFor({ timeout: 8000 });
  assert.doesNotMatch(await form.innerText(), /Connect(ed|ing) ben/);
  assert.equal(await form.locator('.setup-error').evaluate((said) => {
    const { left, top, width, height } = said.getBoundingClientRect();
    return said.contains(document.elementFromPoint(left + width / 2, top + height / 2));
  }), true, 'the reason is in view beside the pressed button, not above it');
  assert.equal(await form.locator('input[type=email]').inputValue(), 'ben@example.net', 'what was typed is still there');

  await page.evaluate(() => window.server('account_connected', { status: 'syncing', lastErrorCode: null, hasSynced: false }));
  await mail.locator('#settings-modal').waitFor({ state: 'hidden', timeout: 8000 });
  assert.equal(await mail.getByText('Connected ben@example.net').count(), 0, 'not called connected before the first sync finishes');

  await page.evaluate(() => window.server('account_synced', { status: 'connected', lastErrorCode: null, hasSynced: true }));
  await mail.getByText('Connected ben@example.net').waitFor({ timeout: 8000 });
});

test('row 3134: manual save registers mail before connecting CalDAV so the Vault binding exists first', inChrome, async (t) => {
  const { page, mail } = await packed.open(t);
  await page.evaluate(() => {
    window.answers.mail_account_register = () => ({ account: { id: 'carol', email: 'carol@example.test', status: 'syncing', vaultBindingId: 'vb-manual-1' } });
    window.answers.mail_connect_caldav = () => ({ bindingId: 'vb-cal-2' });
  });
  await mail.getByRole('button', { name: 'Add account' }).first().click();
  const form = mail.locator('#settings-panel-setup');
  const field = (label) => form.locator('label.field', { hasText: label }).locator('input, select').first();
  await form.locator('input[type=email]').fill('carol@example.test');
  await form.locator('summary.setup-manual-summary').click();
  await field('Name in Vault').fill('carol');
  await field('Sign-in method').selectOption('app_password');
  await field('Calendar server (optional)').fill('127.0.0.1');
  await field('Incoming server (IMAP)').fill('127.0.0.1');
  await field('Outgoing server (SMTP)').fill('127.0.0.1');
  await form.getByRole('button', { name: 'Save account' }).click();
  await page.waitForFunction(() => window.calls.some(([method]) => method === 'mail_connect_caldav'), null, { timeout: 3000 });
  const order = await page.evaluate(() =>
    window.calls
      .map(([method]) => method)
      .filter((method) => method === 'mail_account_register' || method === 'mail_connect_caldav'),
  );
  assert.deepEqual(order, ['mail_account_register', 'mail_connect_caldav']);
});

test('row 3134: person types address, servers, and app password in Mail form and presses Save (no Vault box; locked Vault opens normal unlock)', inChrome, async (t) => {
  const { page, mail } = await packed.open(t);
  await page.evaluate(() => {
    window.vaultLocked = true;
    window.answers['chariox.account.vault_entries'] = () => ({ entries: [] });
    window.answers['host.open_vault'] = () => ({ ok: true });
    window.answers['chariox.account.save_password'] = () => {
      if (window.vaultLocked) {
        const err = new Error('Vault is locked.');
        err.code = 'vault_locked';
        throw err;
      }
      return { bindingId: 'vb-direct-1', vaultCredentialId: 'owner-11111111111111111111111111111111' };
    };
    window.answers.mail_account_register = () => ({ account: { id: 'demo', email: 'demo@example.test', status: 'syncing', vaultBindingId: 'vb-direct-1' } });
  });
  await mail.getByRole('button', { name: 'Add account' }).first().click();
  const form = mail.locator('#settings-panel-setup');
  const field = (label) => form.locator('label.field', { hasText: label }).locator('input, select').first();
  await form.locator('input[type=email]').fill('demo@example.test');
  await form.locator('summary.setup-manual-summary').click();
  await field('Sign-in method').selectOption('app_password');
  const pwInput = form.locator('input[type="password"]').first();
  await pwInput.fill('standin-app-pass-123');
  await field('Incoming server (IMAP)').fill('127.0.0.1');
  await field('Outgoing server (SMTP)').fill('127.0.0.1');

  // Locked Vault opens only normal unlock and keeps typed values intact.
  await form.getByRole('button', { name: 'Save account' }).click();
  await form.getByText(/Vault is locked/i).waitFor({ timeout: 3000 });
  const unlockCalls = await page.evaluate(() => window.calls.filter(([m]) => m === 'host.open_vault').length);
  assert.equal(unlockCalls, 1);
  assert.equal(await pwInput.inputValue(), 'standin-app-pass-123');

  // After unlocking Vault, pressing Save saves straight into Vault + binds + registers (never passing password to mail_account_register).
  await page.evaluate(() => { window.vaultLocked = false; });
  await form.getByRole('button', { name: 'Save account' }).click();
  await page.waitForFunction(() => window.calls.some(([m]) => m === 'mail_account_register'), null, { timeout: 3000 });
  const regCall = await page.evaluate(() => window.calls.find(([m]) => m === 'mail_account_register'));
  assert.equal(regCall[1].vaultBindingId, 'vb-direct-1');
  assert.equal('password' in regCall[1], false, 'raw password must never be sent to mail_account_register');
  assert.equal(await pwInput.inputValue(), '', 'password input clears after save');
});

test('row 3134: person can pick an existing Vault entry (including another site) in Mail form to bind it', inChrome, async (t) => {
  const { page, mail } = await packed.open(t);
  await page.evaluate(() => {
    window.answers['chariox.account.vault_entries'] = () => ({
      entries: [{ id: 'owner-foreign-entry-id-00000000000000', name: 'Other Site Secret', hosts: ['https://other-site.example.org'] }],
    });
    window.answers['chariox.account.save_password'] = () => ({ bindingId: 'vb-picked-1', vaultCredentialId: 'owner-foreign-entry-id-00000000000000' });
    window.answers.mail_account_register = () => ({ account: { id: 'dave', email: 'dave@example.test', status: 'syncing', vaultBindingId: 'vb-picked-1' } });
  });
  await mail.getByRole('button', { name: 'Add account' }).first().click();
  const form = mail.locator('#settings-panel-setup');
  const field = (label) => form.locator('label.field', { hasText: label }).locator('input, select').first();
  await form.locator('input[type=email]').fill('dave@example.test');
  await form.locator('summary.setup-manual-summary').click();
  await field('Sign-in method').selectOption('app_password');
  await page.waitForFunction(() => {
    const sel = document.querySelector('#settings-panel-setup select[data-empty]') || [...document.querySelectorAll('#settings-panel-setup select')].find((s) => s.options.length > 1 && [...s.options].some((o) => o.value.startsWith('owner-')));
    return Boolean(sel);
  }, null, { timeout: 3000 }).catch(() => {});
  await field('Or use a saved password in Vault').selectOption('owner-foreign-entry-id-00000000000000');
  await field('Incoming server (IMAP)').fill('imap.example.test');
  await field('Outgoing server (SMTP)').fill('smtp.example.test');
  await form.getByRole('button', { name: 'Save account' }).click();
  await page.waitForFunction(() => window.calls.some(([m]) => m === 'mail_account_register'), null, { timeout: 3000 });
  const saveCall = await page.evaluate(() => window.calls.find(([m]) => m === 'chariox.account.save_password'));
  assert.equal(saveCall[1].vaultCredentialId, 'owner-foreign-entry-id-00000000000000');
  assert.equal('password' in saveCall[1], false);
});

test('row 3134: App password field matches neighbour inputs across 1440/390 and light/dark themes (44px+ on phone)', inChrome, async (t) => {
  const { page, mail } = await packed.open(t);
  await page.evaluate(() => {
    window.answers['chariox.account.vault_entries'] = () => ({ entries: [] });
  });
  await mail.getByRole('button', { name: 'Add account' }).first().click();
  const form = mail.locator('#settings-panel-setup');
  const field = (label) => form.locator('label.field', { hasText: label }).locator('input, select').first();
  await form.locator('summary.setup-manual-summary').click();
  await field('Sign-in method').selectOption('app_password');

  for (const vp of [{ width: 1440, height: 900 }, { width: 390, height: 844 }]) {
    await page.setViewportSize(vp);
    for (const theme of ['light', 'dark']) {
      await mail.locator('html').evaluate((el, mode) => {
        el.setAttribute('data-theme', mode);
        el.setAttribute('data-chariox-theme', mode);
      }, theme);
      const [pwStyle, textStyle] = await Promise.all([
        form.locator('input[type="password"]').first().evaluate((el) => {
          const cs = getComputedStyle(el);
          const rect = el.getBoundingClientRect();
          return {
            height: Math.round(rect.height),
            bg: cs.backgroundColor,
            borderColor: cs.borderColor,
            radius: cs.borderRadius,
          };
        }),
        field('Name in Vault').evaluate((el) => {
          const cs = getComputedStyle(el);
          const rect = el.getBoundingClientRect();
          return {
            height: Math.round(rect.height),
            bg: cs.backgroundColor,
            borderColor: cs.borderColor,
            radius: cs.borderRadius,
          };
        }),
      ]);
      assert.equal(pwStyle.bg, textStyle.bg, `${vp.width} ${theme}: background must match neighbour`);
      assert.equal(pwStyle.borderColor, textStyle.borderColor, `${vp.width} ${theme}: border color must match neighbour`);
      assert.equal(pwStyle.radius, textStyle.radius, `${vp.width} ${theme}: border radius must match neighbour`);
      assert.equal(pwStyle.height, textStyle.height, `${vp.width} ${theme}: height must match neighbour`);
      if (vp.width <= 390) {
        assert.ok(pwStyle.height >= 44, `${vp.width} ${theme}: phone password input must be >= 44px, got ${pwStyle.height}`);
      }
    }
  }
});

test('row 3134 points 2 & 4: form blocks legacy acc-* vaultAccountLabel takeover, passes calendarHost, and explains partial calendar failure so Save again works', inChrome, async (t) => {
  const { page, mail } = await packed.open(t);
  await page.evaluate(() => {
    const known = window.answers.view_state;
    const legacyAcc = {
      id: 'acc-legacy-42',
      email: 'legacy@example.test',
      vaultAccountLabel: 'shared-label',
      vaultBindingId: 'vb-legacy-42',
      displayName: 'Legacy',
      color: '#2563eb',
      status: 'connected',
      authKind: 'app_password',
    };
    window.calFailOnce = true;
    window.answers.view_state = () => ({ ...known(), accounts: [...known().accounts, legacyAcc] });
    window.answers['chariox.account.vault_entries'] = () => ({ entries: [] });
    window.answers['chariox.account.save_password'] = () => ({
      bindingId: 'vb-icloud-1',
      vaultCredentialId: 'owner-22222222222222222222222222222222',
    });
    window.answers.mail_account_register = () => ({
      account: { id: 'icloud-user', email: 'me@icloud.com', status: 'syncing', vaultBindingId: 'vb-icloud-1' },
    });
    window.answers.mail_connect_caldav = () => {
      if (window.calFailOnce) {
        window.calFailOnce = false;
        const err = new Error('Allow caldav.icloud.com in Vault.');
        err.code = 'ACCOUNT_UNAVAILABLE';
        throw err;
      }
      return { bindingId: 'vb-icloud-cal-2' };
    };
  });
  // Refresh Mail's loaded view_state so the form sees legacyAcc before opening Add account.
  const viewStateCount = await page.evaluate(() => window.calls.filter(([m]) => m === 'view_state').length);
  await mail.locator('#btn-sync').click();
  await page.waitForFunction(
    (prev) => window.calls.filter(([m]) => m === 'view_state').length > prev,
    viewStateCount,
    { timeout: 3000 },
  );
  await mail.getByRole('button', { name: 'Add account' }).first().click();
  const form = mail.locator('#settings-panel-setup');
  const field = (label) => form.locator('label.field', { hasText: label }).locator('input, select').first();
  await form.locator('input[type=email]').fill('other@example.test');
  await form.locator('summary.setup-manual-summary').click();
  await field('Sign-in method').selectOption('app_password');
  await field('Name in Vault').fill('shared-label');
  await form.locator('input[type="password"]').first().fill('pw-should-not-save');
  await field('Incoming server (IMAP)').fill('imap.example.test');
  await field('Outgoing server (SMTP)').fill('smtp.example.test');
  await form.getByRole('button', { name: 'Save account' }).click();
  await form.getByText('"shared-label" is already the Vault label of legacy@example.test.').waitFor({ timeout: 2000 });
  assert.equal(
    await page.evaluate(() => window.calls.some(([m]) => m === 'chariox.account.save_password' || m === 'mail_account_register')),
    false,
    'legacy acc-* vaultAccountLabel collision must block before save_password and mail_account_register',
  );

  // Now save a new account with app password + caldav.icloud.com (other host): calendarHost + expectedBindingId are sent,
  // and if CalDAV fails once after register, the person sees clearly what was saved vs not, and Save again succeeds.
  await form.locator('input[type=email]').fill('me@icloud.com');
  await field('Name in Vault').fill('icloud-user');
  await field('Calendar server (optional)').fill('caldav.icloud.com');
  await field('Incoming server (IMAP)').fill('imap.mail.me.com');
  await field('Outgoing server (SMTP)').fill('smtp.mail.me.com');
  await form.getByRole('button', { name: 'Save account' }).click();
  await form.getByText(/Mail account me@icloud\.com was saved, but Calendar \(caldav\.icloud\.com\) was not connected/).waitFor({ timeout: 3000 });
  const saveCall = await page.evaluate(() => window.calls.find(([m]) => m === 'chariox.account.save_password'));
  assert.equal(saveCall[1].calendarHost, 'caldav.icloud.com');
  assert.equal('expectedBindingId' in saveCall[1], false);

  // Pressing Save account again succeeds on the retry.
  await form.getByRole('button', { name: 'Save account' }).click();
  await page.waitForFunction(() => window.calls.filter(([m]) => m === 'mail_connect_caldav').length === 2, null, { timeout: 3000 });
});

test('row 3134: calendar disconnected notice stays visible in global banner after the setup form closes', inChrome, async (t) => {
  const { page, mail } = await packed.open(t);
  await page.evaluate(() => {
    const known = window.answers.view_state;
    const savedAcc = {
      id: 'icloud-switch',
      email: 'switch@icloud.com',
      vaultAccountLabel: 'icloud-switch',
      vaultBindingId: 'vb-switched-2',
      displayName: 'Switch',
      color: '#2563eb',
      status: 'connected',
      serverReached: true,
      authKind: 'app_password',
    };
    window.switchedSaved = false;
    window.answers.view_state = () => ({
      ...known(),
      accounts: window.switchedSaved ? [...known().accounts, savedAcc] : known().accounts,
    });
    window.answers['chariox.account.vault_entries'] = () => ({
      entries: [
        {
          id: 'owner-99999999999999999999999999999999',
          name: 'Other Mail Entry',
          hosts: ['https://imap.mail.me.com', 'https://smtp.mail.me.com'],
        },
      ],
    });
    window.answers['chariox.account.save_password'] = () => ({
      bindingId: 'vb-switched-2',
      vaultCredentialId: 'owner-99999999999999999999999999999999',
      calendarDisconnected: true,
      disconnectedCalendarHost: 'caldav.icloud.com',
    });
    window.answers.mail_account_register = () => {
      window.switchedSaved = true;
      return { account: savedAcc, calendarDisconnected: true, disconnectedCalendarHost: 'caldav.icloud.com' };
    };
  });

  await mail.getByRole('button', { name: 'Add account' }).first().click();
  const form = mail.locator('#settings-panel-setup');
  const field = (label) => form.locator('label.field', { hasText: label }).locator('input, select').first();
  await form.locator('input[type=email]').fill('switch@icloud.com');
  await form.locator('summary.setup-manual-summary').click();
  await field('Sign-in method').selectOption('app_password');
  await field('Name in Vault').fill('icloud-switch');
  await mail
    .locator('#settings-panel-setup option[value="owner-99999999999999999999999999999999"]')
    .waitFor({ state: 'attached', timeout: 3000 });
  await field('Or use a saved password in Vault').selectOption('owner-99999999999999999999999999999999');
  await field('Incoming server (IMAP)').fill('imap.mail.me.com');
  await field('Outgoing server (SMTP)').fill('smtp.mail.me.com');
  await form.getByRole('button', { name: 'Save account' }).click();

  // Wait for followNewAccount to close the setup modal once connected, and verify the global
  // banner stays visible with the Calendar-disconnected notice.
  await mail.locator('#settings-modal').waitFor({ state: 'hidden', timeout: 8000 });
  const banner = mail.locator('#global-banner');
  await banner
    .getByText('Mail account switch@icloud.com was saved. Calendar (caldav.icloud.com) was disconnected because the new Vault entry does not authorize it.')
    .waitFor({ timeout: 3000 });
});
