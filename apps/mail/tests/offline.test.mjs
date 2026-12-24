import assert from 'node:assert/strict';
import { after, before, test } from 'node:test';
import { inChrome, startPackedMail } from './app-host.mjs';

let packed;
before(async () => { packed = await startPackedMail(); });
after(() => packed?.stop());

test('a mail that cannot be read without a network says so in its row, and opens later', inChrome, async (t) => {
  const { page, mail } = await packed.open(t, { width: 360 });
  await page.evaluate(() => {
    window.readMail = window.answers.mail_read;
    window.answers.mail_read = () => new Promise(() => {});
  });
  await mail.click('.msg-row');
  await mail.locator('#status-pill', { hasText: 'Opening' }).waitFor({ state: 'attached', timeout: 2000 });
  const row = mail.locator('.msg-row').first();
  const preview = await row.locator('.msg-snippet').textContent();
  await row.getByText('Not opened: no connection.').waitFor({ timeout: 10_000 });
  assert.match(await mail.locator('#global-banner').innerText(), /You are offline/);
  assert.equal(await mail.locator('#toast-bar').isVisible(), false, 'the bar says why; nothing says it twice');
  assert.equal(await mail.locator('#status-pill').textContent(), '');
  await mail.click('.msg-row');
  await row.getByText('Opening…').waitFor({ timeout: 1000 });
  await row.getByText('Not opened: no connection.').waitFor({ timeout: 5000 });
  await page.evaluate(() => { window.answers.mail_read = window.readMail; });
  await mail.click('.msg-row');
  await mail.locator('#reader-subject', { hasText: 'Your account' }).waitFor({ timeout: 2000 });
  assert.equal(await row.locator('.msg-snippet').textContent(), preview, 'the row is as it was');
});
