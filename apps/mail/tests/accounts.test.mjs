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
