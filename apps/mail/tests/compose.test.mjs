import assert from 'node:assert/strict';
import { after, before, describe, test } from 'node:test';
import { isEmailAddress, readAddresses } from '../ui/components/utils.mjs';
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

const sender = (mail) => mail.locator('#cmp-identity').innerText();
const text = (mail) => mail.locator('#cmp-plain-body').inputValue();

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

  for (const [key, title] of [['r', 'Reply'], ['a', 'Reply All'], ['f', 'Forward']]) {
    test(`${title} writes from the account the email reached`, async (t) => {
      const { page, mail, calls } = await work.open(t);
      await mail.click('.msg-row');
      await mail.locator('#reader-subject', { hasText: 'Offer' }).waitFor();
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
    await mail.locator('#reader-subject', { hasText: 'Offer' }).waitFor();
    await page.keyboard.press('r');
    await mail.locator('#compose-modal:not(.hidden)').waitFor();
    assert.match(await sender(mail), /info@work\.example/);
    assert.match(await text(mail), /The info desk/);
  });

  test('an update of Mail keeps the sender and the conversation of an open answer', async (t) => {
    const { page, mail, calls } = await info.open(t);
    await mail.click('.msg-row');
    await mail.locator('#reader-subject', { hasText: 'Offer' }).waitFor();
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

describe('what the person typed', inChrome, () => {
  let packed;
  before(async () => { packed = await startPackedMail(received, { accounts, identitiesByAccount }); });
  after(() => packed?.stop());

  /** Mail with a machine that keeps drafts by their number. */
  async function open(t) {
    const opened = await packed.open(t);
    await opened.page.evaluate(() => {
      const kept = window.kept = new Map();
      window.answers.mail_draft = async (input) => {
        await window.slow;
        const draftId = input.draftId ?? `d-${kept.size + 1}`;
        const draftVersion = (kept.get(draftId)?.draftVersion ?? 0) + 1;
        kept.set(draftId, { ...input, draftVersion });
        return { draftId, draftVersion, sendSnapshot: { ...input, draftId } };
      };
      window.answers.mail_undo = ({ undoToken }) => ({ undone: kept.delete(undoToken.slice(6)) });
    });
    const kept = () => opened.page.evaluate(() => [...window.kept.values()]);
    const bodies = async (expected, ms = 4000) => {
      const until = Date.now() + ms;
      let now;
      do {
        now = (await kept()).map((draft) => draft.textBody.split('\n')[0]);
        if (JSON.stringify(now) === JSON.stringify(expected)) return;
        await opened.page.waitForTimeout(50);
      } while (Date.now() < until);
      assert.deepEqual(now, expected);
    };
    const write = async (text) => {
      await opened.mail.locator('#cmp-plain-body').focus();
      await opened.page.keyboard.press('Control+Home');
      await opened.page.keyboard.type(text);
    };
    return { ...opened, kept, bodies, write };
  }

  test('is saved without a recipient, and while the person goes on typing', async (t) => {
    const { page, mail, bodies, write, kept } = await open(t);
    await mail.click('#btn-compose');
    await write('Dear Carol');
    await bodies(['Dear Carol']);
    const from = Date.now();
    while (!(await kept())[0].textBody.startsWith('x') && Date.now() - from < 9000) {
      await write('x');
      await page.waitForTimeout(300);
    }
    assert.ok(Date.now() - from < 8000, 'someone who never pauses is saved too');
  });

  test('during a save is saved after it, in the same draft', async (t) => {
    const { page, mail, bodies, write } = await open(t);
    await page.evaluate(() => { window.slow = new Promise((done) => { window.saved = done; }); });
    await mail.click('#btn-compose');
    await write('one');
    await page.waitForFunction(() => window.calls.some(([method]) => method === 'mail_draft'));
    await write('two ');
    await page.evaluate(() => window.saved());
    await bodies(['two one']);
  });

  test('is saved before the window closes', async (t) => {
    const { page, mail, bodies, write } = await open(t);
    await mail.click('#btn-compose');
    await write('Last words');
    assert.equal(await page.evaluate(() => window.shown.hasUnsavedChanges()), true, 'so the browser asks before a reload');
    await page.evaluate(() => window.shown.close());
    await bodies(['Last words'], 0);
  });

  test('is saved with an address that was not finished when it last saved itself', async (t) => {
    const { page, mail, kept } = await open(t);
    await mail.click('#btn-compose');
    await mail.fill('#cmp-subject', 'Hi');
    await mail.locator('#cmp-to-input').pressSequentially('carol@example.net');
    await page.waitForFunction(() => window.kept.size === 1, null, { timeout: 4000 });
    await mail.locator('#compose-autosave', { hasText: 'Draft saved' }).waitFor({ timeout: 2000 });
    assert.deepEqual((await kept())[0].to, [], 'nobody is added while the person types');
    assert.equal(await page.evaluate(() => window.shown.hasUnsavedChanges()), true);
    await page.evaluate(() => window.shown.close());
    assert.deepEqual((await kept()).map(({ to }) => to), [['carol@example.net']]);
  });

  test('is kept when a discarded message comes back in its place', async (t) => {
    const { page, mail, bodies, write } = await open(t);
    await mail.click('#btn-compose');
    await write('Thrown away');
    await mail.click('#btn-discard-draft');
    await mail.locator('#compose-modal.hidden').waitFor({ state: 'attached' });
    await mail.click('#btn-compose');
    await write('The next one');
    await page.evaluate(() => { window.refuse = 'mail_draft'; });
    await mail.click('#btn-toast-undo');
    await mail.locator('#compose-problem', { hasText: 'The draft was not saved. The call did not complete. Keep writing, or discard it.' }).waitFor({ timeout: 2000 });
    assert.match(await text(mail), /^The next one/, 'what cannot be saved stays open');
    await page.evaluate(() => { window.refuse = null; });
    await mail.click('#btn-toast-undo');
    await mail.waitForFunction(() => document.getElementById('cmp-plain-body').value.startsWith('Thrown away'), null, { timeout: 2000 });
    await bodies(['The next one', 'Thrown away']);
  });

  test('comes back after Discard, with its recipients and its sender', async (t) => {
    const { page, mail, bodies, write } = await open(t);
    await mail.click('.msg-row');
    await mail.locator('#reader-subject', { hasText: 'Offer' }).waitFor();
    await page.keyboard.press('r');
    await mail.click('#btn-discard-draft');
    assert.equal(await mail.locator('#toast-bar:not(.hidden)').count(), 0, 'an answer never touched is just closed');
    await page.keyboard.press('r');
    await write('It costs ten.');
    await bodies(['It costs ten.']);
    await write('Hello Bob. ');
    await mail.click('#btn-discard-draft');
    await mail.locator('#compose-modal.hidden').waitFor({ state: 'attached' });
    await bodies([]);
    await mail.click('#btn-toast-undo');
    await mail.locator('#compose-modal:not(.hidden)').waitFor();
    assert.match(await text(mail), /^Hello Bob\. It costs ten\./);
    assert.match(await sender(mail), /alice@work\.example/);
    assert.match(await mail.locator('#cmp-to-wrap').textContent(), /bob@example\.net/);
    await bodies(['Hello Bob. It costs ten.']);
  });
});

test('addresses are read as people write them', () => {
  assert.deepEqual(readAddresses('bob@example.net, carol@example.net;dora@example.net\nemil@example.net frida@example.net'), ['bob@example.net', 'carol@example.net', 'dora@example.net', 'emil@example.net', 'frida@example.net']);
  assert.deepEqual(readAddresses('"Berg, Ben" <ben@example.net>, Carl M\u00f6ller <carl@example.net>'), ['ben@example.net', 'carl@example.net']);
  assert.deepEqual(readAddresses(' , '), []);
  for (const right of ['a@b.co', 'first.last+tag@sub.example.com', "o'neil@example.com", 'j\u00f6rg@m\u00fcller.example']) assert.ok(isEmailAddress(right), right);
  for (const wrong of ['bob', 'bob@', '@example.com', 'bob@example', 'bob@@example.com', 'bob@example..com', 'bob@example.com.', '.bob@example.com', 'bob@exa mple.com', '<bob@example.com>']) assert.ok(!isEmailAddress(wrong), wrong);
});

describe('a wrong address', inChrome, () => {
  let packed;
  before(async () => { packed = await startPackedMail(received, { accounts, identitiesByAccount }); });
  after(() => packed?.stop());

  test('is shown, keeps the message here, and is corrected with one press', async (t) => {
    const { page, mail, calls } = await packed.open(t);
    await page.evaluate(() => { window.answers.mail_draft = (input) => ({ draftId: 'd-1', draftVersion: 1, sendSnapshot: input }); });
    await mail.click('#btn-compose');
    await mail.fill('#cmp-to-input', 'Bob <bob@example.net>, carol@example');
    await mail.press('#cmp-to-input', 'Enter');
    assert.equal(await mail.locator('#cmp-to-wrap .addr-chip').count(), 2);
    await mail.click('#btn-send-mail');
    await mail.locator('#cmp-to-wrap + .field-error', { hasText: 'carol@example is not an email address.' }).waitFor({ timeout: 2000 });
    assert.deepEqual(await calls('mail_send'), []);
    await mail.getByRole('button', { name: 'Correct carol@example' }).click();
    assert.equal(await mail.locator('#cmp-to-input').inputValue(), 'carol@example');
    await mail.press('#cmp-to-input', 'End');
    await page.keyboard.type('.net');
    await mail.click('#btn-send-mail');
    await mail.locator('#compose-modal.hidden').waitFor({ state: 'attached', timeout: 3000 });
    assert.deepEqual((await calls('mail_send'))[0].to, ['bob@example.net', 'carol@example.net']);
  });

  test('is not made of one that is still being typed', async (t) => {
    const { page, mail } = await packed.open(t);
    await mail.click('#btn-compose');
    await mail.fill('#cmp-subject', 'Hi');
    await mail.locator('#cmp-to-input').pressSequentially('carol@exa');
    await page.waitForFunction(() => window.calls.some(([method]) => method === 'mail_draft'), null, { timeout: 4000 });
    assert.equal(await mail.locator('#cmp-to-input').inputValue(), 'carol@exa');
  });
});
