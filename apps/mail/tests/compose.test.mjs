import assert from 'node:assert/strict';
import { after, before, describe, test } from 'node:test';
import { inChrome, startPackedMail } from './app-host.mjs';

// Writing a message in the real App host. The open email reached the second of two accounts.
const accounts = [
  { id: 'acc-1', email: 'alice@example.com', displayName: 'Alice', color: '#2563eb', status: 'connected', authKind: 'password' },
  { id: 'acc-2', email: 'alice@work.example', displayName: 'Alice at work', color: '#16a34a', status: 'connected', authKind: 'password' },
];
const identity = (accountId, id, email, signatureText) => ({ id, accountId, name: 'Alice', email, signatureText, signaturePosition: 'below_quote' });
const identitiesByAccount = {
  'acc-1': [identity('acc-1', 'home', 'alice@example.com', 'Alice, at home')],
  'acc-2': [identity('acc-2', 'work', 'alice@work.example', 'Alice, Sales'), identity('acc-2', 'info', 'info@work.example', 'The info desk')],
};
const received = {
  accountId: 'acc-2', from: { name: 'Bob', address: 'bob@example.net' }, subject: 'Offer', messageId: '<offer@example.net>', textBody: 'What does it cost?',
  to: [{ name: 'Alice', address: 'alice@work.example' }, { name: 'Carol', address: 'carol@example.net' }],
};

describe('the sender of a message', inChrome, () => {
  let work;
  let info;
  before(async () => {
    [work, info] = await Promise.all([
      startPackedMail(received, { accounts, identitiesByAccount }),
      startPackedMail({ ...received, to: ['Info <INFO@work.example>'] }, { accounts, identitiesByAccount }),
    ]);
  });
  after(() => Promise.all([work?.stop(), info?.stop()]));

  const sender = (mail) => mail.locator('#cmp-identity').innerText();
  const text = (mail) => mail.locator('#cmp-plain-body').inputValue();

  for (const [key, title] of [['r', 'Reply'], ['a', 'Reply All'], ['f', 'Forward']]) {
    test(`${title} writes from the account the email reached`, async (t) => {
      const { page, mail, calls } = await work.open(t);
      await mail.click('.msg-row');
      await mail.locator('.reader-toolbar-group').first().waitFor();
      await page.keyboard.press(key);
      await mail.locator('#compose-modal:not(.hidden)').waitFor();
      assert.match(await sender(mail), /alice@work\.example/);
      assert.match(await text(mail), /Alice, Sales/);
      assert.doesNotMatch(await text(mail), /at home/);
      if (key === 'a') {
        const copies = await mail.locator('#cmp-cc-wrap').textContent();
        assert.match(copies, /carol@example\.net/);
        assert.doesNotMatch(copies, /alice@/, 'the person does not write to themselves');
      }
      if (key === 'f') return;
      await mail.click('#btn-send-mail');
      await page.waitForFunction(() => window.calls.some(([method]) => method === 'mail_draft'));
      const [draft] = await calls('mail_draft');
      assert.deepEqual([draft.accountId, draft.identityId], ['acc-2', 'work']);
    });
  }

  test('an answer comes from the address the email was sent to', async (t) => {
    const { page, mail } = await info.open(t);
    await mail.click('.msg-row');
    await mail.locator('.reader-toolbar-group').first().waitFor();
    await page.keyboard.press('r');
    await mail.locator('#compose-modal:not(.hidden)').waitFor();
    assert.match(await sender(mail), /info@work\.example/);
    assert.match(await text(mail), /The info desk/);
  });

  test('an update of Mail keeps the sender and the conversation of an open answer', async (t) => {
    const { page, mail, calls } = await info.open(t);
    await mail.click('.msg-row');
    await mail.locator('.reader-toolbar-group').first().waitFor();
    await page.keyboard.press('r');
    await mail.locator('#compose-modal:not(.hidden)').waitFor();
    await page.evaluate(() => window.shown.requestBeforeUpdate({ handoffId: 'update-1', generation: '1', nextGeneration: '2' }));
    await page.waitForFunction(() => window.calls.some(([method]) => method === 'chariox.view.prepareReady'));
    const [{ draft }] = await calls('chariox.view.prepareReady');
    const kept = { handoffId: 'update-1', entityId: draft.entity_id, baseRevision: draft.base_revision, draft: draft.draft, sha256: draft.sha256 };

    const updated = await info.open(t, { prepare: (next) => next.addInitScript((value) => { window.kept = value; }, kept) });
    await updated.mail.locator('#compose-modal:not(.hidden)').waitFor();
    assert.match(await sender(updated.mail), /info@work\.example/);
    await updated.mail.click('#btn-send-mail');
    await updated.page.waitForFunction(() => window.calls.some(([method]) => method === 'mail_draft'));
    const [sent] = await updated.calls('mail_draft');
    assert.deepEqual([sent.accountId, sent.identityId, sent.inReplyTo], ['acc-2', 'info', '<offer@example.net>']);
  });

  test('a new message starts from the first account', async (t) => {
    const { mail } = await work.open(t);
    await mail.click('#btn-compose');
    assert.match(await sender(mail), /alice@example\.com/);
  });
});
