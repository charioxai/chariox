import assert from 'node:assert/strict';
import { after, before, test } from 'node:test';
import { inChrome, startPackedMail } from './app-host.mjs';

// The open email of a mailing list reached the second of two accounts.
const account = (id, email) => ({ id, email, displayName: email, color: '#2563eb', status: 'connected', authKind: 'password' });
const accounts = [account('acc-1', 'alice@example.com'), account('acc-2', 'alice@work.example')];
const SITE = 'https://list.example.org/leave?u=1';
const MAILTO = 'mailto:leave@list.example.org?subject=unsubscribe%20alice';
const listMail = (listUnsubscribe) => startPackedMail({ accountId: 'acc-2', to: [{ address: 'alice@work.example' }], listUnsubscribe }, { accounts });

const packed = {};
before(async () => {
  [packed.email, packed.site, packed.oneClick] = await Promise.all([listMail({ mailto: MAILTO, oneClick: false }), listMail({ http: SITE, mailto: MAILTO, oneClick: false }), listMail({ http: SITE, oneClick: true })]);
});
after(() => Promise.all(Object.values(packed).map((mail) => mail?.stop())));

async function pressUnsubscribe(t, which, answer) {
  const opened = await packed[which].open(t);
  if (answer) await opened.page.evaluate((reply) => { window.answers.mail_unsubscribe = () => reply; }, answer);
  await opened.mail.click('.msg-row');
  await opened.mail.locator('#reader-banners button', { hasText: 'Unsubscribe' }).click();
  return opened;
}

test('a list that is left by email gets a filled-in message from the account the email reached', inChrome, async (t) => {
  const { mail, calls } = await pressUnsubscribe(t, 'email');
  await mail.locator('#compose-modal:not(.hidden)').waitFor({ timeout: 2000 });
  assert.match(await mail.locator('#cmp-to-wrap').textContent(), /leave@list\.example\.org/);
  assert.equal(await mail.locator('#cmp-subject').inputValue(), 'unsubscribe alice');
  assert.equal(await mail.locator('#compose-title').textContent(), 'Send this to leave the list');
  assert.match(await mail.locator('#cmp-identity').innerText(), /alice@work\.example/);
  assert.deepEqual(await calls('mail_send'), [], 'the person sends it');
});

test('a list that is left on its website opens it after a question', inChrome, async (t) => {
  const { context, asked, yes } = await pressUnsubscribe(t, 'site');
  assert.match(await asked(), /list\.example\.org\/leave/);
  const [site] = await Promise.all([context.waitForEvent('page', { timeout: 3000 }), yes()]);
  assert.equal(site.url(), SITE);
});

test('one press leaves a list that takes it, and a refusal is said', inChrome, async (t) => {
  const { mail } = await pressUnsubscribe(t, 'oneClick', { unsubscribed: true });
  await mail.getByText('Unsubscribed. The list took your request.').waitFor({ timeout: 2000 });
  const { asked } = await pressUnsubscribe(t, 'oneClick', { unsubscribed: false, method: 'refused', status: 500, url: SITE });
  assert.match(await asked(), /did not take the request/);
});
