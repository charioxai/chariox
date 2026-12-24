import assert from 'node:assert/strict';
import { randomBytes } from 'node:crypto';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { after, before, test } from 'node:test';
import { MailActions } from '../runtime/actions.mjs';
import { MailDatabase } from '../runtime/db.mjs';
import { ReceivedFiles } from '../runtime/received-files.mjs';
import { MailSyncEngine } from '../runtime/sync-engine.mjs';
import { inChrome, startPackedMail } from './app-host.mjs';

// A mail server with two folders, as far as Mail reads it: mails by folder and number.
const offer = randomBytes(300 * 1024);
const source = Buffer.from([
  'From: Bob <bob@example.net>', 'To: alice@example.com', 'Subject: Offer', 'Message-ID: <offer@example.net>', 'MIME-Version: 1.0',
  'Content-Type: multipart/mixed; boundary=b', '', '--b', 'Content-Type: text/plain', '', 'Here it is.',
  '--b', 'Content-Type: application/pdf', 'Content-Disposition: attachment; filename="offer.pdf"', 'Content-Transfer-Encoding: base64', '',
  offer.toString('base64').replace(/.{76}/g, '$&\r\n'), '--b--', '',
].join('\r\n'));

function mailServer() {
  const server = { INBOX: new Map([[7, source]]), Archive: new Map(), reachable: true, slow: null, connections: 0 };
  server.client = () => {
    let folder;
    return {
      usable: true,
      mailbox: { uidValidity: 42, uidNext: 8, exists: 1, highestModseq: '1' },
      on() {}, close() {}, logout: async () => {},
      connect: async () => {
        server.connections += 1;
        if (!server.reachable) throw Object.assign(new Error('connect ECONNREFUSED'), { code: 'ECONNREFUSED' });
      },
      list: async () => ['INBOX', 'Archive'].map((name) => ({ path: name, specialUse: name === 'INBOX' ? '\\Inbox' : '\\Archive', flags: new Set() })),
      status: async (name) => ({ uidValidity: 42, uidNext: 8, messages: server[name].size, unseen: 0 }),
      getMailboxLock: async (name) => { folder = server[name]; return { release() {} }; },
      search: async () => [...folder.keys()],
      fetch: async function* () { for (const [uid, bytes] of folder) yield { uid, flags: new Set(), size: bytes.length, source: bytes }; },
      fetchOne: async (uid) => { await server.slow; const bytes = folder.get(Number(uid)); return bytes ? { source: bytes } : false; },
    };
  };
  return server;
}

async function mailWithOffer(t, options = {}) {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'mail-files-'));
  t.after(() => fs.rmSync(dir, { recursive: true, force: true }));
  const server = mailServer();
  const db = new MailDatabase(dir);
  const sync = new MailSyncEngine({ db, tcp: null, log: { write() {} }, onChange() {}, createImapClient: () => server.client() });
  const actions = new MailActions({ db, sync: null, outbox: {}, uiActions: [] });
  const endpoint = { host: 'mail.example.com', port: 993, tls: true };
  await actions.mailAccountRegister({ id: 'acc-1', email: 'alice@example.com', vaultAccountLabel: 'alice', imap: endpoint, smtp: { ...endpoint, port: 465 } });
  await sync.syncAccount('acc-1');
  sync.stopIdle('acc-1');
  const [message] = actions.mailSearch({}).messages;
  const [file] = actions.mailRead({ messageId: message.id }).messages[0].attachments;
  return { server, db, actions, wanted: { messageId: message.id, attachmentId: file.id }, files: new ReceivedFiles({ db, sync, ...options }) };
}

function contentOf(files, { stagedPartId }) {
  const pieces = [];
  for (let offset = 0; ;) {
    const { dataBase64, final } = files.read({ stagedPartId, offset });
    pieces.push(Buffer.from(dataBase64, 'base64'));
    offset += pieces.at(-1).length;
    if (final) return Buffer.concat(pieces);
  }
}

test('a received file comes whole from the mail server, and only once', async (t) => {
  const { server, files, wanted } = await mailWithOffer(t);
  const { part } = await files.fetch(wanted);
  assert.deepEqual([part.filename, part.contentType, part.sizeBytes], ['offer.pdf', 'application/pdf', offer.length]);
  assert.ok(contentOf(files, part).equals(offer));
  const before = server.connections;
  assert.deepEqual(await files.fetch(wanted), { part });
  assert.equal(server.connections, before);
});

test('a mail another program moved is found by its Message-ID', async (t) => {
  const { server, files, wanted } = await mailWithOffer(t);
  server.INBOX.clear();
  server.Archive.set(3, source);
  assert.ok(contentOf(files, (await files.fetch(wanted)).part).equals(offer));
});

test('a file that cannot come says why', async (t) => {
  const { server, files, wanted } = await mailWithOffer(t);
  server.reachable = false;
  await assert.rejects(files.fetch(wanted), { code: 'FILE_NOT_FETCHED', message: /cannot be reached right now/ });
  server.reachable = true;
  server.INBOX.clear();
  await assert.rejects(files.fetch(wanted), { code: 'FILE_NOT_ON_SERVER' });
  await assert.rejects(files.fetch({ ...wanted, attachmentId: 'other' }), { code: 'NOT_FOUND' });
  assert.throws(() => files.read({ stagedPartId: '../mail', offset: 0 }), { code: 'NOT_FOUND' });
});

test('a slow download goes on and is not started twice', async (t) => {
  const { server, files, wanted } = await mailWithOffer(t, { answerWithinMs: 5 });
  let arrive;
  server.slow = new Promise((resolve) => { arrive = resolve; });
  const before = server.connections;
  assert.deepEqual(await files.fetch(wanted), { pending: true });
  assert.deepEqual(await files.fetch(wanted), { pending: true });
  arrive();
  let answer;
  while (!(answer = await files.fetch(wanted)).part);
  assert.ok(contentOf(files, answer.part).equals(offer));
  assert.equal(server.connections, before + 1);
});

test('a file no draft needs is cleared after a day', async (t) => {
  let now = Date.now();
  const { db, actions, files, wanted } = await mailWithOffer(t, { now: () => now });
  const { part } = await files.fetch(wanted);
  const { draftId } = actions.mailDraft({ accountId: 'acc-1', to: ['carol@example.com'], subject: 'Fwd: Offer', textBody: '', parts: [part] });
  now += 25 * 60 * 60 * 1000;
  files.prune();
  assert.ok(contentOf(files, part).equals(offer), 'a draft still needs it');
  const { undoToken } = await actions.mailUndo({ undoToken: `draft:${draftId}` });
  files.prune();
  assert.ok(contentOf(files, part).equals(offer), 'Undo can still bring the draft back');
  await actions.mailUndo({ undoToken });
  db.deleteDraftIfVersion(draftId, db.getDraft(draftId).version);
  files.prune();
  assert.throws(() => files.read({ ...part, offset: 0 }), { code: 'NOT_FOUND' });
});

let packed;
before(async () => {
  packed = await startPackedMail({ hasAttachments: true, attachments: [{ id: 'm-1-att-1', filename: 'offer.pdf', contentType: 'application/pdf', sizeBytes: offer.length, isInline: false }] });
});
after(() => packed?.stop());

test('one press on a received file saves it', inChrome, async (t) => {
  const { page, mail, calls } = await packed.open(t);
  await page.evaluate((base64) => {
    const bytes = atob(base64);
    let asked = 0;
    window.answers.mail_attachment_fetch = () => ((asked += 1) === 1 ? { pending: true } : { part: { stagedPartId: 'received-1' } });
    window.answers.mail_attachment_read = ({ offset }) => ({ dataBase64: btoa(bytes.slice(offset, offset + 122880)), final: offset + 122880 >= bytes.length });
  }, offer.toString('base64'));
  await mail.click('.msg-row');
  const file = mail.getByRole('button', { name: /^Save offer\.pdf/ });
  const download = page.waitForEvent('download', { timeout: 5000 });
  await file.click();
  const saved = await download;
  assert.equal(saved.suggestedFilename(), 'offer.pdf');
  assert.ok(fs.readFileSync(await saved.path()).equals(offer));
  await mail.locator('#toast-text', { hasText: 'Saved offer.pdf' }).waitFor({ timeout: 2000 });
  assert.deepEqual((await calls('mail_attachment_fetch'))[0], { messageId: 'm-1', attachmentId: 'm-1-att-1' });

  await page.evaluate(() => { window.refuse = 'mail_attachment_fetch'; });
  await file.click();
  await mail.locator('#toast-text', { hasText: 'offer.pdf was not saved.' }).waitFor({ timeout: 2000 });
  assert.equal(await file.isEnabled(), true);
});

test('a forwarded mail carries its files, and goes only when all are there', inChrome, async (t) => {
  const { page, mail, calls } = await packed.open(t);
  const sent = () => page.waitForFunction(() => window.calls.some(([method]) => method === 'mail_draft'), null, { timeout: 3000 });
  await page.evaluate(() => {
    window.answers.mail_attachment_fetch = () => window.fileComes;
    window.answers.mail_draft = (input) => ({ draftId: 'd-1', draftVersion: 1, sendSnapshot: input });
    window.fileComes = Promise.reject(Object.assign(new Error('The mail server cannot be reached right now.'), { code: 'FILE_NOT_FETCHED' }));
  });
  await mail.click('.msg-row');
  await mail.locator('.reader-attachments').waitFor();
  await page.keyboard.press('f');
  const file = mail.locator('#cmp-attachments .att-chip', { hasText: 'offer.pdf' });
  await file.getByRole('button', { name: 'Try again' }).waitFor({ timeout: 2000 });
  await mail.fill('#cmp-to-input', 'carol@example.com');
  await mail.press('#cmp-to-input', 'Enter');
  await mail.click('#btn-send-mail');
  await mail.locator('#compose-problem', { hasText: 'offer.pdf is not loaded' }).waitFor({ timeout: 2000 });
  assert.deepEqual(await calls('mail_send'), [], 'it does not go without its file');

  await page.evaluate(() => {
    window.calls.length = 0;
    window.fileComes = new Promise((resolve) => { window.fileIsHere = () => resolve({ part: { stagedPartId: 'received-1' } }); });
  });
  await file.getByRole('button', { name: 'Try again' }).click();
  await file.getByText('Loading…').waitFor({ timeout: 2000 });
  await mail.click('#btn-send-mail');
  await page.waitForTimeout(200);
  assert.deepEqual(await calls('mail_send'), [], 'it waits for its file');
  await page.evaluate(() => window.fileIsHere());
  await sent();
  await mail.locator('#compose-modal.hidden').waitFor({ state: 'attached', timeout: 3000 });
  const [message] = await calls('mail_send');
  assert.deepEqual(message.parts, [{ stagedPartId: 'received-1', filename: 'offer.pdf', contentType: 'application/pdf', disposition: 'attachment' }]);
});

test('a forwarded mail that saved itself still waits for its files before it closes', inChrome, async (t) => {
  const { page, mail, calls } = await packed.open(t);
  await page.evaluate(() => {
    const fileComes = new Promise((resolve) => { window.fileIsHere = () => resolve({ part: { stagedPartId: 'received-1' } }); });
    window.answers.mail_attachment_fetch = () => fileComes;
    window.answers.mail_draft = (input) => ({ draftId: 'd-1', draftVersion: 1, sendSnapshot: input });
  });
  await mail.click('.msg-row');
  await mail.locator('.reader-attachments').waitFor();
  await page.keyboard.press('f');
  await mail.fill('#cmp-to-input', 'carol@example.com');
  await mail.press('#cmp-to-input', 'Enter');
  await page.waitForFunction(() => window.calls.some(([method]) => method === 'mail_draft'), null, { timeout: 6000 });
  await mail.locator('#compose-autosave', { hasText: 'Draft saved' }).waitFor({ timeout: 2000 });
  await mail.click('#btn-compose-close');
  await page.waitForTimeout(300);
  assert.equal(await mail.locator('#compose-modal').isVisible(), true, 'the file is not there yet');
  await page.evaluate(() => window.fileIsHere());
  await mail.locator('#compose-modal.hidden').waitFor({ state: 'attached', timeout: 3000 });
  assert.deepEqual((await calls('mail_draft')).at(-1).parts.map((part) => part.stagedPartId), ['received-1']);
});

test('a file that comes while the message saves itself is saved when it closes', inChrome, async (t) => {
  const { page, mail, calls } = await packed.open(t);
  await page.evaluate(() => {
    const fileComes = new Promise((resolve) => { window.fileIsHere = () => resolve({ part: { stagedPartId: 'received-1' } }); });
    const saveEnds = new Promise((resolve) => { window.endSave = resolve; });
    window.answers.mail_attachment_fetch = () => fileComes;
    window.answers.mail_draft = async (input) => {
      if (!input.parts?.length) await saveEnds;
      return { draftId: 'd-1', draftVersion: 1, sendSnapshot: input };
    };
  });
  await mail.click('.msg-row');
  await mail.locator('.reader-attachments').waitFor();
  await page.keyboard.press('f');
  await mail.fill('#cmp-to-input', 'carol@example.com');
  await mail.press('#cmp-to-input', 'Enter');
  await page.waitForFunction(() => window.calls.some(([method]) => method === 'mail_draft'), null, { timeout: 6000 });
  await page.evaluate(() => window.fileIsHere());
  await mail.locator('#cmp-attachments .att-chip:not(:has-text("Loading"))').waitFor({ timeout: 2000 });
  await page.evaluate(() => window.endSave());
  await mail.locator('#compose-autosave', { hasText: 'Draft saved' }).waitFor({ timeout: 2000 });
  await mail.click('#btn-compose-close');
  await mail.locator('#compose-modal.hidden').waitFor({ state: 'attached', timeout: 3000 });
  assert.deepEqual((await calls('mail_draft')).at(-1).parts.map((part) => part.stagedPartId), ['received-1']);
});

test('an answer carries no files, and a file taken out of a forward stays out', inChrome, async (t) => {
  const { page, mail, calls } = await packed.open(t);
  await page.evaluate(() => {
    window.answers.mail_attachment_fetch = () => ({ part: { stagedPartId: 'received-1' } });
    window.answers.mail_draft = (input) => ({ draftId: 'd-1', draftVersion: 1, sendSnapshot: input });
  });
  await mail.click('.msg-row');
  await mail.locator('.reader-attachments').waitFor();
  await page.keyboard.press('r');
  await mail.locator('#compose-modal:not(.hidden)').waitFor();
  assert.equal(await mail.locator('#cmp-attachments .att-chip').count(), 0);
  await mail.click('#btn-discard-draft');
  await page.keyboard.press('f');
  await mail.getByRole('button', { name: 'Remove offer.pdf' }).click();
  await mail.fill('#cmp-to-input', 'carol@example.com');
  await mail.press('#cmp-to-input', 'Enter');
  await mail.click('#btn-send-mail');
  await mail.locator('#compose-modal.hidden').waitFor({ state: 'attached', timeout: 3000 });
  assert.equal((await calls('mail_send'))[0].parts, undefined);
});
