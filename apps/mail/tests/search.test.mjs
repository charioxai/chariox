import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { after, before, test } from 'node:test';
import { MailDatabase } from '../runtime/db.mjs';
import { inChrome, startPackedMail } from './app-host.mjs';

let packed;
before(async () => { packed = await startPackedMail(); });
after(() => packed?.stop());

test('the search filters offer nothing Mail does not do', inChrome, async (t) => {
  const { mail } = await packed.open(t);
  await mail.click('#btn-search-adv');
  const filters = mail.locator('#search-adv-panel');
  await filters.getByText('After date').waitFor({ timeout: 2000 });
  assert.doesNotMatch(await filters.innerText(), /server/i);
});

test('a search looks in every folder, except from Trash and Spam', inChrome, async (t) => {
  const { page, mail, calls } = await packed.open(t);
  const searchedFor = async (words) => {
    await page.waitForFunction((query) => window.calls.some(([method, input]) => method === 'mail_search' && input.query === query), words, { timeout: 3000 });
    const { everywhere, folder } = (await calls('mail_search')).findLast((input) => input.query === words);
    return { everywhere, folder };
  };
  await mail.fill('#search-input', 'offer');
  assert.deepEqual(await searchedFor('offer'), { everywhere: true, folder: undefined });
  await mail.locator('#list-summary', { hasText: 'All folders' }).waitFor({ timeout: 2000 });
  for (const [typed, asked] of [['is:unread', 'unreadOnly'], ['is:starred', 'starredOnly'], ['has:attachment', 'hasAttachment']]) {
    await mail.fill('#search-input', typed);
    await page.waitForFunction((name) => window.calls.some(([method, input]) => method === 'mail_search' && input[name]), asked, { timeout: 3000 });
    const { everywhere, folder } = (await calls('mail_search')).findLast((input) => input[asked]);
    assert.deepEqual({ everywhere, folder }, { everywhere: true, folder: undefined }, typed);
  }
  await mail.fill('#search-input', 'in:archive plan');
  assert.deepEqual(await searchedFor('plan'), { everywhere: undefined, folder: 'archive' });
});

test('everywhere means each mail once, and nothing from Trash or Spam', (t) => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'mail-search-'));
  t.after(() => fs.rmSync(dir, { recursive: true, force: true }));
  const db = new MailDatabase(dir);
  db.upsertAccount({ id: 'a', email: 'alice@example.com', vaultAccountLabel: 'a', imap: {}, smtp: {} });
  const put = (folder, specialUse, uid, messageId, subject) => {
    const { id } = db.upsertFolder({ accountId: 'a', path: folder, specialUse });
    db.upsertMessage({ id: `${folder}-${uid}`, occurrenceId: `${folder}-${uid}`, accountId: 'a', folderId: id, uid, messageId, threadId: subject, subject, from: { address: 'bob@example.net' }, to: [], dateMs: uid, flags: [] }, { textBody: '' });
  };
  put('All Mail', 'all', 1, '<1@x>', 'Offer one');
  put('INBOX', 'inbox', 2, '<1@x>', 'Offer one');
  put('Projects', '', 3, '<2@x>', 'Offer two');
  put('Trash', 'trash', 4, '<3@x>', 'Offer three');
  put('Junk', 'spam', 5, '<4@x>', 'Offer four');
  assert.deepEqual(db.searchMessages({ query: 'offer', everywhere: true }).map((m) => m.id), ['Projects-3', 'INBOX-2']);
  assert.deepEqual(db.searchMessages({ query: 'offer', folder: 'trash' }).map((m) => m.id), ['Trash-4']);
  for (let i = 0; i < 7; i += 1) for (const [folder, use] of [['All Mail', 'all'], ['INBOX', 'inbox']]) put(folder, use, 100 + i, `<copy-${i}@x>`, `Plan ${i}`);
  assert.deepEqual(db.searchMessages({ query: 'plan', everywhere: true, limit: 5 }).map((m) => m.id), ['INBOX-106', 'INBOX-105', 'INBOX-104', 'INBOX-103', 'INBOX-102'], 'the limit counts mails, not copies');
  assert.equal(db.searchMessages({ query: 'plan', everywhere: true, limit: 50 }).length, 7);
});
