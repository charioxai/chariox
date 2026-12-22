import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { after, before, test } from 'node:test';
import { MailActions } from '../runtime/actions.mjs';
import { MailDatabase } from '../runtime/db.mjs';
import { MailOutboxService } from '../runtime/outbox.mjs';
import { inChrome, startPackedMail } from './app-host.mjs';

test('a sent mail is kept in Sent, unless the server that sent it keeps it by itself', async (t) => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'mail-sent-'));
  t.after(() => fs.rmSync(dir, { recursive: true, force: true }));
  const db = new MailDatabase(dir);
  let copies = 0;
  const fetched = [];
  const outbox = new MailOutboxService({
    db,
    onSent: (accountId) => fetched.push([accountId, copies]),
    tcp: null,
    createSmtpTransport: () => ({
      authState: { user: 'alice', pass: 'placeholder' },
      transporter: { sendMail: async (mail) => ({ messageId: mail.messageId, accepted: ['bob@example.net'], rejected: [] }), close() {} },
    }),
    createImapClient: () => ({ connect: async () => {}, append: async () => { copies += 1; }, logout: async () => {}, close() {} }),
  });
  const actions = new MailActions({ db, sync: null, outbox, uiActions: [] });
  const sendFrom = async (id, providerId, smtpHost) => {
    await actions.mailAccountRegister({ id, email: 'alice@example.com', vaultAccountLabel: id, providerId, imap: { host: 'imap.example.com', port: 993 }, smtp: { host: smtpHost, port: 465 } });
    db.upsertFolder({ accountId: id, path: 'Sent', specialUse: 'sent' });
    copies = 0;
    const draft = actions.mailDraft({ accountId: id, to: ['bob@example.net'], subject: 'Hi', textBody: 'Hello' });
    assert.equal((await actions.mailSend(draft.sendSnapshot)).status, 'sent');
    return copies;
  };
  assert.equal(await sendFrom('own', 'google', 'mail.example.com'), 1, 'set up by hand from the Google form, as Mail 0.1.4 kept it');
  assert.equal(await sendFrom('google', 'google', 'smtp.gmail.com'), 0);
  assert.equal(await sendFrom('microsoft', 'microsoft', 'smtp.office365.com'), 0);
  assert.deepEqual(fetched, [['own', 1], ['google', 0], ['microsoft', 0]], 'Sent is fetched after its copy is there');
});

let packed;
before(async () => { packed = await startPackedMail(); });
after(() => packed?.stop());

test('an account with a server typed in by hand is not called Google', inChrome, async (t) => {
  const { page, mail, calls } = await packed.open(t);
  await mail.getByRole('button', { name: 'Add account' }).first().click();
  const form = mail.locator('#settings-panel-setup');
  const field = (label) => form.locator('label.field', { hasText: label }).locator('input, select').first();
  await form.locator('input[type=email]').fill('alice@example.org');
  await form.locator('summary.setup-manual-summary').click();
  await field('Incoming server').fill('mail.example.org');
  await field('Outgoing server').fill('mail.example.org');
  await form.getByRole('button', { name: 'Save account' }).click();
  await page.waitForFunction(() => window.calls.some(([method]) => method === 'mail_account_register'), null, { timeout: 2000 });
  const [account] = await calls('mail_account_register');
  assert.deepEqual([account.providerId, account.imap.host, account.authKind], ['generic', 'mail.example.org', 'app_password']);
});
