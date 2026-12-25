import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { after, before, test } from 'node:test';
import { MailActions } from '../runtime/actions.mjs';
import { MailDatabase } from '../runtime/db.mjs';
import { MailOutboxService } from '../runtime/outbox.mjs';
import { inChrome, startPackedMail } from './app-host.mjs';

const REFUSAL = '550 5.1.1 <nobody@example.net>: Recipient address rejected: User unknown';

function machine(t) {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'mail-outbox-'));
  t.after(() => fs.rmSync(dir, { recursive: true, force: true }));
  const db = new MailDatabase(dir);
  const server = { refuses: true, sent: [] };
  const outbox = new MailOutboxService({
    db,
    tcp: null,
    createSmtpTransport: () => ({
      authState: {},
      transporter: {
        sendMail: async (mail) => {
          if (server.refuses) {
            const refusal = Object.assign(new Error(`Can't send mail - all recipients were rejected: ${REFUSAL}`), { code: 'EENVELOPE', responseCode: 550, recipient: 'nobody@example.net' });
            throw Object.assign(new Error(refusal.message), { code: 'EENVELOPE', responseCode: 550, rejectedErrors: [refusal] });
          }
          server.sent.push(mail);
          return { messageId: mail.messageId, accepted: ['nobody@example.net'], rejected: [] };
        },
        close() {},
      },
    }),
    createImapClient: () => ({ connect: async () => {}, append: async () => {}, logout: async () => {}, close() {} }),
  });
  t.after(() => outbox.stopScheduledTimer());
  const actions = new MailActions({ db, sync: null, outbox, uiActions: [] });
  return { db, actions, server };
}

const account = { id: 'alice', email: 'alice@example.com', vaultAccountLabel: 'alice', providerId: 'generic', imap: { host: 'imap.example.com', port: 993 }, smtp: { host: 'smtp.example.com', port: 465 } };
const letter = { accountId: 'alice', to: ['nobody@example.net'], subject: 'Hi', textBody: 'A long letter' };

test('a refused message leaves the Outbox as a draft, or is sent on another try', async (t) => {
  const { db, actions, server } = machine(t);
  await actions.mailAccountRegister(account);
  const send = async () => actions.mailSend(actions.mailDraft(letter).sendSnapshot);
  const refused = await send();
  assert.equal(refused.status, 'failed');
  const [entry] = actions.viewState().outboxPending;
  assert.match(entry.from, /alice@example\.com/);
  assert.equal(entry.recipientOutcomes['nobody@example.net'].smtpCode, 550);

  const taken = await actions.mailOutboxReconcile({ resolveOutboxId: refused.outboxId, resolution: 'to_draft' });
  assert.equal(actions.viewState().outboxPending.length, 0, 'it is no longer in the Outbox');
  assert.equal(db.getDraft(taken.draftId).textBody, 'A long letter');

  const again = await send();
  server.refuses = false;
  assert.equal((await actions.mailOutboxReconcile({ resolveOutboxId: again.outboxId, resolution: 'send_again' })).status, 'sent');
  assert.equal(server.sent.length, 1);
});

test('sending the corrected draft settles the refused message', async (t) => {
  const { actions, server } = machine(t);
  await actions.mailAccountRegister(account);
  const draft = actions.mailDraft(letter);
  await actions.mailSend(draft.sendSnapshot);
  server.refuses = false;
  assert.equal((await actions.mailSend(draft.sendSnapshot)).status, 'sent');
  assert.deepEqual(actions.viewState().outboxPending, []);
});

test('a scheduled message taken back keeps its text, its recipients and its files', async (t) => {
  const { db, actions, server } = machine(t);
  server.refuses = false;
  await actions.mailAccountRegister(account);
  const { part: { stagedPartId } } = actions.mailAttachmentStage({ filename: 'plan.txt', contentType: 'text/plain', disposition: 'attachment', offset: 0, dataBase64: Buffer.from('the plan').toString('base64'), final: true });
  const part = { stagedPartId, filename: 'plan.txt', contentType: 'text/plain', disposition: 'attachment' };
  const draft = actions.mailDraft({ ...letter, htmlBody: '<b>A long letter</b>', parts: [part] });
  const planned = await actions.mailSend({ ...draft.sendSnapshot, sendAfterMs: Date.now() + 3_600_000 });
  assert.equal(planned.scheduled, true);
  const { draftId } = await actions.mailOutboxReconcile({ resolveOutboxId: planned.outboxId, resolution: 'to_draft' });
  const kept = db.getDraft(draftId);
  assert.deepEqual([kept.textBody, kept.htmlBody, kept.envelope.to, kept.parts.map(({ id }) => id)], ['A long letter', '<b>A long letter</b>', ['nobody@example.net'], [stagedPartId]]);
  assert.equal(server.sent.length, 0);
  assert.equal(actions.viewState().outboxPending.length, 0);
});

let packed;
before(async () => { packed = await startPackedMail(); });
after(() => packed?.stop());

test('a refused message says who was refused and why, and opens again to correct it', inChrome, async (t) => {
  const { page, mail, calls } = await packed.open(t);
  await page.evaluate((refusal) => {
    const outcome = { status: 'rejected_permanent', smtpCode: 550, error: refusal };
    const refused = { status: 'failed', recipientOutcomes: { 'nobody@example.net': outcome } };
    const state = window.answers.view_state;
    const draft = { draftId: 'd-1', draftVersion: 1, accountId: 'acc-1', identityId: 'id-1', to: ['nobody@example.net'], cc: [], bcc: [], subject: 'Hi', textBody: 'A long letter', stagedParts: [] };
    window.inOutbox = false;
    window.answers.mail_draft = () => ({ draftId: 'd-1', draftVersion: 1, sendSnapshot: {} });
    window.answers.mail_draft_get = () => draft;
    window.answers.mail_send = () => { window.inOutbox = true; return { outboxId: 'out-1', sent: false, errorCode: 'EENVELOPE', ...refused }; };
    window.answers.mail_outbox_reconcile = () => { window.inOutbox = false; return { resolved: true, status: 'drafted', draftId: 'd-1' }; };
    window.answers.view_state = () => ({ ...state(), outboxPending: window.inOutbox ? [{ id: 'out-1', accountId: 'acc-1', from: 'Alice <alice@example.com>', to: ['nobody@example.net'], subject: 'Hi', attempts: 1, sendAfterMs: 0, lastErrorCode: 'EENVELOPE', ...refused }] : [] });
  }, REFUSAL);
  await mail.getByRole('button', { name: /^Compose/ }).first().click();
  await mail.fill('#cmp-to-input', 'nobody@example.net');
  await mail.locator('#btn-send-mail').click();
  const said = 'Not sent to nobody@example.net. The mail server says: “<nobody@example.net>: Recipient address rejected: User unknown”';
  await mail.locator('#global-banner', { hasText: said }).waitFor({ timeout: 3000 });
  assert.equal(await mail.locator('#toast-bar').isVisible(), false, 'said once, and nothing covers the buttons');
  await mail.locator('#btn-banner-action', { hasText: 'Open Outbox' }).click();
  const card = mail.locator('.outbox-item');
  const shown = await card.innerText();
  assert.match(shown, /Not sent/);
  assert.match(shown, /From Alice <alice@example\.com>/);
  assert.doesNotMatch(shown, /EENVELOPE|acc-1|failed/);
  await card.getByRole('button', { name: 'Edit' }).click();
  await mail.locator('#cmp-to-wrap', { hasText: 'nobody@example.net' }).waitFor({ timeout: 3000 });
  assert.deepEqual(await calls('mail_outbox_reconcile'), [{ resolveOutboxId: 'out-1', resolution: 'to_draft' }]);
  assert.equal(await mail.locator('#outbox-modal').isVisible(), false);
});
