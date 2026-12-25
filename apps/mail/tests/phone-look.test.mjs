import assert from 'node:assert/strict';
import { after, before, test } from 'node:test';
import { inChrome, startPackedMail } from './app-host.mjs';

// What a person sees of Mail at phone width, measured in the real App host.
const accounts = [
  { id: 'acc-1', email: 'alice@example.com', displayName: 'Alice', status: 'connected', authKind: 'password' },
  { id: 'acc-2', email: 'alice@work.example', displayName: 'Alice at work', color: '#16a34a', status: 'connected', authKind: 'password' },
];
const identitiesByAccount = { 'acc-1': [{ id: 'home', accountId: 'acc-1', name: 'Alice', email: 'alice@example.com', signatureText: '' }] };
const width = 390;

let packed;
before(async () => { packed = await startPackedMail({ unread: true }, { accounts, identitiesByAccount }); });
after(() => packed?.stop());

const box = (mail, selector) => mail.locator(selector).evaluate((el) => {
  const { left, right, top, bottom } = el.getBoundingClientRect();
  return { left, right, top, bottom };
});
const lines = (mail, selector) => mail.locator(selector).evaluate((el) => {
  const range = document.createRange();
  range.selectNodeContents(el);
  return new Set([...range.getClientRects()].map(({ top }) => Math.round(top))).size;
});

test('a notice is as wide as the page and stays above Compose', inChrome, async (t) => {
  const { page, mail } = await packed.open(t, { width });
  await page.evaluate(() => { window.answers.mail_read = () => { throw new Error('gone'); }; });
  await mail.click('.msg-row');
  await mail.locator('#toast-bar', { hasText: 'This mail was not opened.' }).waitFor({ timeout: 5000 });
  await mail.evaluate(() => { document.getElementById('toast-text').textContent = 'This mail was not opened. There is no connection right now.'; });
  const notice = await box(mail, '#toast-bar');
  const compose = await box(mail, '#btn-mobile-fab');
  assert.deepEqual([notice.left, width - notice.right], [16, 16]);
  assert.ok(notice.bottom <= compose.top, `the notice ends at ${notice.bottom}, Compose starts at ${compose.top}`);
  assert.ok(await lines(mail, '#toast-text') <= 2);
});

for (const wide of [width, 1440]) {
  test(`a notice covers nothing of the message being written, ${wide} pixels wide`, inChrome, async (t) => {
    const { page, mail } = await packed.open(t, { width: wide });
    await page.evaluate(() => { window.answers.mail_draft = (input) => ({ draftId: 'd-1', draftVersion: 1, sendSnapshot: input }); });
    const write = wide === width ? '#btn-mobile-fab' : '#btn-compose';
    await mail.click(write);
    await mail.fill('#cmp-plain-body', 'The first message');
    await mail.click('#btn-discard-draft');
    await mail.locator('#toast-bar', { hasText: 'Draft discarded' }).waitFor({ timeout: 5000 });
    await mail.click(write);
    const [notice, content, buttons] = [await box(mail, '#toast-bar'), await box(mail, '#compose-modal .modal-body'), await box(mail, '#compose-modal .modal-footer')];
    assert.ok(notice.bottom > notice.top, 'the notice is still there');
    assert.ok(content.bottom <= notice.top && notice.bottom <= buttons.top, `fields end at ${content.bottom}, notice ${notice.top} to ${notice.bottom}, buttons start at ${buttons.top}`);
    await mail.click('#btn-toast-undo');
    await mail.waitForFunction(() => document.getElementById('cmp-plain-body').value.includes('The first message'), null, { timeout: 5000 });
    await mail.click('#btn-compose-close');
    await mail.locator('#compose-modal').waitFor({ state: 'hidden', timeout: 5000 });
    assert.equal(await mail.locator('.modal-card .toast-bar').count(), 0, 'closed, notices are back on the page');
  });
}

test('"Try again" stays on one line', inChrome, async (t) => {
  const { context, mail } = await packed.open(t, { width });
  await context.setOffline(true);
  await mail.evaluate(() => window.dispatchEvent(new Event('offline')));
  await mail.locator('#btn-banner-action', { hasText: 'Try again' }).waitFor({ timeout: 5000 });
  assert.equal(await lines(mail, '#btn-banner-action'), 1);
});

test('a wrong address is said under its field, and nothing in the title bar moves', inChrome, async (t) => {
  const { page, mail, calls } = await packed.open(t, { width });
  await page.evaluate(() => { window.answers.mail_draft = (input) => ({ draftId: 'd-1', draftVersion: 1, sendSnapshot: input }); });
  await mail.click('#btn-mobile-fab');
  const bar = async () => [await box(mail, '#compose-title').then(({ left, top, bottom }) => ({ left, top, bottom })), await box(mail, '#btn-compose-mode'), await box(mail, '#btn-compose-close')];
  const before = await bar();
  assert.equal(await lines(mail, '#compose-title'), 1);
  await mail.fill('#cmp-cc-input', 'a-person-with-a-long-name@example');
  await mail.press('#cmp-cc-input', 'Enter');
  assert.deepEqual(await bar(), before, 'while it is not saved');
  await mail.fill('#cmp-to-input', 'bob@example.net');
  await mail.press('#cmp-to-input', 'Enter');
  await mail.click('#btn-send-mail');
  const said = mail.locator('#cmp-cc-wrap + .field-error', { hasText: 'a-person-with-a-long-name@example is not an email address.' });
  await said.waitFor({ timeout: 2000 });
  assert.deepEqual(await bar(), before, 'with the error');
  await mail.locator('#compose-autosave', { hasText: 'Draft saved' }).waitFor({ timeout: 8000 });
  assert.deepEqual(await bar(), before, 'when it is saved');
  assert.equal(await said.isVisible(), true, 'a save does not hide what is still wrong');
  assert.deepEqual(await calls('mail_send'), []);
  await mail.getByRole('button', { name: 'Correct a-person' }).click();
  assert.equal(await mail.locator('.field-error').count(), 0);
});

test('an unread email has one dot, under the tick box; its account is the ring of the picture', inChrome, async (t) => {
  const { mail } = await packed.open(t, { width });
  const dots = await mail.locator('.msg-row').first().evaluate((row) => [...row.querySelectorAll('*')]
    .filter((el) => { const { width: w, height: h } = el.getBoundingClientRect(); return w > 0 && w <= 10 && h <= 10 && getComputedStyle(el).borderRadius !== '0px'; })
    .map((el) => el.className));
  assert.deepEqual(dots, ['unread-dot']);
  const ring = (selector) => mail.locator(selector).first().evaluate((el) => { const { borderTopColor, borderTopWidth } = getComputedStyle(el); return [borderTopColor, borderTopWidth]; });
  assert.deepEqual(await ring('.msg-row .account-avatar'), await ring('.mail-rail .account-avatar'), 'the same ring as beside the name of the account');
});

test('only Compose and Send are filled; the chosen filter is marked as elsewhere in Chariox', inChrome, async (t) => {
  const { mail } = await packed.open(t, { width });
  const fill = (selector) => mail.locator(selector).first().evaluate((el) => getComputedStyle(el).backgroundColor);
  const primary = await fill('#btn-mobile-fab');
  await mail.click('#btn-mobile-fab');
  assert.equal(await fill('#btn-send-mail'), primary);
  assert.notEqual(await fill('.pill-btn.active'), primary);
});

test('a long title is cut, and the buttons beside it stay on its line', inChrome, async (t) => {
  const { mail } = await packed.open(t, { width });
  await mail.click('#btn-mobile-fab');
  await mail.evaluate(() => { document.getElementById('compose-title').textContent = 'Send this to leave the list of a very long name'; });
  const [title, mode, close] = [await box(mail, '#compose-title'), await box(mail, '#btn-compose-mode'), await box(mail, '#btn-compose-close')];
  assert.equal(await lines(mail, '#compose-title'), 1);
  assert.ok(title.right <= mode.left && mode.right <= close.left && close.right <= width, 'title, Rich text and the cross side by side');
  assert.ok(close.top < title.bottom && title.top < close.bottom, 'on one line');
});
