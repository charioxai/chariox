import assert from 'node:assert/strict';
import { after, before, test } from 'node:test';
import { inChrome, startPackedMail } from './app-host.mjs';

// The App host's sandbox has no `allow-modals`, so confirm(), alert() and prompt() return at once
// without showing anything: whatever Mail asks, it must ask in its own page.
let packedMail;
before(async () => {
  packedMail = await startPackedMail({ sanitizedHtmlExcerpt: '<p>Sign in at <a href="https://login.example.net/session">https://bank.example.com</a>.</p>' });
});
after(() => packedMail?.stop());

test('removing an account asks first, removes it on yes and keeps it on no', inChrome, async (t) => {
  const { page, mail, calls, question, asked, yes, no } = await packedMail.open(t);
  await mail.click('#btn-settings');
  await mail.click('[data-settings-tab="accounts"]');
  const remove = mail.getByRole('button', { name: 'Remove account' }).first();
  await remove.click();
  assert.match(await asked(), /Remove alice@example\.com\?/);
  await no();
  assert.deepEqual(await calls('mail_account_remove'), []);

  await remove.click();
  await asked();
  await page.keyboard.press('Escape');
  assert.equal(await question.count(), 0, 'Escape answers the question with no');
  assert.equal(await mail.locator('#settings-modal:not(.hidden)').count(), 1, 'and leaves the settings open');

  await page.evaluate(() => { window.refuse = 'mail_account_remove'; });
  await remove.click();
  await asked();
  await yes();
  assert.match(await asked(), /was not removed[\s\S]*did not complete/, 'a removal that fails says so');
  await yes();

  await page.evaluate(() => { window.refuse = null; window.calls.length = 0; });
  await remove.click();
  await asked();
  await yes();
  await page.waitForFunction(() => window.calls.some(([method]) => method === 'mail_account_remove'));
  assert.deepEqual(await calls('mail_account_remove'), [{ accountId: 'acc-1' }]);
  await remove.waitFor({ state: 'detached', timeout: 2000 });
});

test('deleting asks first when the person wants to be asked', inChrome, async (t) => {
  const { page, mail, calls, question, asked, yes, no } = await packedMail.open(t);
  await mail.click('.msg-row');
  await mail.frameLocator('.reader-html-frame').locator('[data-chx-link]').first().waitFor();
  await page.keyboard.press('#');
  assert.match(await asked(), /Move 1 message to Trash\?/);
  await no();
  assert.deepEqual(await calls('mail_delete'), []);
  await page.keyboard.press('#');
  await asked();
  await yes();
  await page.waitForFunction(() => window.calls.some(([method]) => method === 'mail_delete'));
  assert.deepEqual(await calls('mail_delete'), [{ messageIds: ['m-1'] }]);
});

test('a link whose text names another address asks before it opens', inChrome, async (t) => {
  const { context, mail, asked, yes, no } = await packedMail.open(t);
  await mail.click('.msg-row');
  const link = mail.frameLocator('.reader-html-frame').locator('[data-chx-link]').first();
  await link.click();
  const text = await asked();
  assert.match(text, /https:\/\/bank\.example\.com/);
  assert.match(text, /login\.example\.net/);
  await no();
  assert.equal(context.pages().length, 1);
  await link.click();
  await asked();
  const opened = context.waitForEvent('page', { timeout: 3000 });
  await yes();
  assert.equal((await opened).url(), 'https://login.example.net/session');
});

test('a link can be added to a message in rich text', inChrome, async (t) => {
  const { page, mail, question, asked, yes } = await packedMail.open(t);
  await mail.click('#btn-compose');
  if (await mail.locator('#cmp-format-bar.hidden').count()) await mail.click('#btn-compose-mode');
  const editor = mail.locator('#cmp-html-editor');
  await editor.click();
  await page.keyboard.type('our plan');
  await page.keyboard.press('Shift+Home');
  await mail.click('[data-cmd="createLink"]');
  await asked();
  await question.locator('input').fill('plan.example.com');
  await yes();
  assert.match(await question.innerText(), /https:\/\//, 'an address that cannot be a link says what is missing');
  await question.locator('input').fill('https://plan.example.com/a');
  await page.keyboard.press('Enter');
  assert.equal(await question.count(), 0);
  assert.equal(await editor.locator('a[href="https://plan.example.com/a"]').innerText(), 'our plan');

  await editor.click();
  await page.keyboard.press('End');
  await mail.click('[data-cmd="createLink"]');
  await question.locator('input').fill('https://second.example.com/');
  await yes();
  assert.equal(await editor.locator('a[href="https://second.example.com/"]').innerText(), 'https://second.example.com/', 'with nothing selected the address itself becomes the link');
});

test('a settings file that cannot be read says so', inChrome, async (t) => {
  const { mail, question, asked, yes } = await packedMail.open(t);
  await mail.click('#btn-settings');
  for (const tab of await mail.locator('[data-settings-tab]').all()) {
    await tab.click();
    if (await mail.locator('.settings-panel:visible input[type=file], [id^=settings-panel]:visible input[type=file]').count()) break;
  }
  const file = mail.locator('#settings-modal input[accept*=json]');
  for (const body of ['{ broken', 'null']) {
    await file.setInputFiles({ name: 'settings.json', mimeType: 'application/json', buffer: Buffer.from(body) });
    assert.match(await asked(), /not imported/);
    await yes();
    assert.equal(await question.count(), 0);
  }
});
