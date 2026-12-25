// What app.json says about Mail's actions is what a person's switches rest on: these tests hold it against the code.
import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { test } from 'node:test';
import { MailActions } from '../runtime/actions.mjs';
import { sha256Hex } from '../runtime/canonical.mjs';
import { MailDatabase } from '../runtime/db.mjs';
import { ReceivedFiles } from '../runtime/received-files.mjs';
import { createStandingRulesEngine } from '../runtime/standing-rules.mjs';

const json = (file) => JSON.parse(fs.readFileSync(new URL(`../${file}`, import.meta.url), 'utf8'));
const { agentActions } = json('app.json');
const schemas = new Map(json('schemas/tools.json').tools.map((tool) => [tool.name, tool.inputSchema.properties ?? {}]));

// One mailbox knows these ids; every yes/no input is set to yes, so nothing hides behind an option.
const KNOWN = {
  accountId: 'acc', messageId: 'msg', attachmentId: 'file', stagedPartId: `received-${'0'.repeat(32)}`, offset: 0,
  draftId: 'draft-own', query: 'Lunch', folder: 'INBOX',
};
const MENU = Buffer.from([
  'From: bob@example.com', 'MIME-Version: 1.0', 'Content-Type: multipart/mixed; boundary=b', '',
  '--b', 'Content-Type: text/plain', 'Content-Disposition: attachment; filename="menu.txt"', '', 'Soup', '--b--', '',
].join('\r\n'));

function mailbox(t) {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'chariox-mail-facts-'));
  const db = new MailDatabase(dir);
  t.after(() => {
    db.close();
    fs.rmSync(dir, { recursive: true, force: true });
  });
  const server = { host: 'mail.example.com', port: 993, tls: true };
  db.upsertAccount({ id: 'acc', email: 'ann@example.com', displayName: 'Ann', vaultAccountLabel: 'acc', imap: server, smtp: server });
  const inbox = db.upsertFolder({ accountId: 'acc', path: 'INBOX', specialUse: 'inbox', uidValidity: '1', uidNext: 9 });
  db.upsertMessage({
    id: 'msg',
    occurrenceId: 'occ',
    accountId: 'acc',
    folderId: inbox.id,
    uid: 5,
    messageId: '<msg@example.com>',
    threadId: 'thread',
    subject: 'Lunch',
    from: { name: 'Bob', address: 'bob@example.com' },
    to: [{ name: 'Ann', address: 'ann@example.com' }],
    dateMs: 1,
    flags: [],
    labels: [],
  }, null, [{ id: 'file', filename: 'menu.txt', contentType: 'text/plain', sizeBytes: 4, sha256: sha256Hex('Soup') }]);
  const actions = new MailActions({ db, sync: null, outbox: null, uiActions: [] });
  const rules = createStandingRulesEngine({ db: db.db, listAccounts: () => db.listAccounts() });
  actions.mailDraft({ draftId: 'draft-own', accountId: 'acc', to: ['bob@example.com'], subject: 'Trip', textBody: 'Long letter', openCompose: false });
  const files = new ReceivedFiles({ db, sync: { messageSources: async function* () { yield MENU; } } });
  fs.writeFileSync(path.join(db.blobsDir, `${KNOWN.stagedPartId}.bin`), 'Soup');
  const elsewhere = {
    ...rules,
    mail_attachment_fetch: (input) => files.fetch(input),
    mail_attachment_read: (input) => files.read(input),
  };
  const run = (name, input) =>
    elsewhere[name] ? elsewhere[name](input) : actions[name.replace(/_(.)/g, (_, letter) => letter.toUpperCase())](input);
  const everything = () => {
    const tables = db.db.prepare("SELECT name FROM sqlite_master WHERE type = 'table' ORDER BY name").all();
    return Object.fromEntries(tables.map(({ name }) => [name, db.db.prepare(`SELECT * FROM "${name}"`).all()]));
  };
  return { db, run, everything };
}

for (const action of agentActions.filter((group) => group.does === 'read').flatMap((group) => group.actions)) {
  test(`${action} only reads, whatever is asked of it`, async (t) => {
    const { run, everything } = mailbox(t);
    const input = {};
    for (const [name, schema] of Object.entries(schemas.get(action))) {
      if (schema.type === 'boolean') input[name] = true;
      else if (name in KNOWN) input[name] = KNOWN[name];
    }
    const before = everything();
    await run(action, input);
    assert.deepEqual(everything(), before);
  });
}

for (const [name, input] of [
  ['mail_delete', { messageIds: ['draft-own'] }],
  ['mail_undo', { undoToken: 'draft:draft-own' }],
]) {
  test(`${name} can bring back the draft it discards, because no label says it is gone for good`, async (t) => {
    const { labels = [] } = agentActions.find((group) => group.actions.includes(name));
    assert.ok(!labels.includes('permanent'));
    const { db, run } = mailbox(t);
    const before = db.getDraft('draft-own');
    const { undoToken } = await run(name, input);
    assert.equal(db.getDraft('draft-own'), null);
    assert.ok(undoToken, 'nothing to undo it with');
    assert.equal((await run('mail_undo', { undoToken })).undone, true);
    assert.deepEqual(db.getDraft('draft-own'), before);
  });
}

test('one undo brings back the message and the draft of one mail_delete, and only once', async (t) => {
  const { db, run } = mailbox(t);
  db.upsertFolder({ accountId: 'acc', path: 'Trash', specialUse: 'trash', uidValidity: '1', uidNext: 1 });
  const { moved, discardedDrafts, undoToken } = await run('mail_delete', { messageIds: ['msg', 'draft-own'] });
  assert.deepEqual([moved, discardedDrafts, db.getMessageById('msg').folder], [1, 1, 'Trash']);
  assert.deepEqual(await run('mail_undo', { undoToken }), { undone: true, restoredDrafts: ['draft-own'] });
  assert.equal(db.getMessageById('msg').folder, 'INBOX');
  assert.equal(db.getDraft('draft-own').textBody, 'Long letter');
  await run('mail_undo', { undoToken: 'draft:draft-own' });
  assert.equal((await run('mail_undo', { undoToken })).undone, false);
  assert.equal(db.getDraft('draft-own'), null);
});

test('an undo that brings back the draft but not the message says both', async (t) => {
  const { db, run } = mailbox(t);
  const trash = db.upsertFolder({ accountId: 'acc', path: 'Trash', specialUse: 'trash', uidValidity: '1', uidNext: 1 });
  const { undoToken } = await run('mail_delete', { messageIds: ['msg', 'draft-own'] });
  // The server moved the message but named no new place for it, so Mail cannot find it again.
  db.db.prepare("UPDATE pending_ops SET status = 'done' WHERE undo_token = ?").run(undoToken);
  assert.deepEqual(await run('mail_undo', { undoToken }), { undone: false, reason: 'UNDO_UID_UNAVAILABLE', restoredDrafts: ['draft-own'] });
  assert.equal(db.getMessageById('msg').folderId, trash.id);
  assert.equal(db.getDraft('draft-own').textBody, 'Long letter');
});

test('a discarded draft goes for good after 30 days, and at once with its account', async (t) => {
  const { db, run } = mailbox(t);
  const kept = () => db.db.prepare('SELECT COUNT(*) AS n FROM discarded_drafts').get().n;
  const { undoToken } = await run('mail_undo', { undoToken: 'draft:draft-own' });
  const age = (days) => db.db.prepare('UPDATE discarded_drafts SET discarded_at_ms = ?').run(Date.now() - days * 86_400_000);
  age(29);
  db.migrate();
  assert.equal(kept(), 1);
  age(31);
  db.migrate();
  assert.equal(kept(), 0);
  assert.equal((await run('mail_undo', { undoToken })).undone, false);
  await run('mail_draft', { draftId: 'other', accountId: 'acc', textBody: 'x', openCompose: false });
  await run('mail_undo', { undoToken: 'draft:other' });
  assert.equal(kept(), 1);
  db.removeAccount('acc');
  assert.equal(kept(), 0);
});
