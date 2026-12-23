import assert from 'node:assert/strict';
import { after, before, test } from 'node:test';
import { inChrome, startPackedMail } from './app-host.mjs';

let packed;
before(async () => { packed = await startPackedMail(); });
after(() => packed?.stop());

test('a mail that cannot be read without a network says so, and opens later', inChrome, async (t) => {
  const { page, mail } = await packed.open(t, { width: 360 });
  await page.evaluate(() => {
    window.readMail = window.answers.mail_read;
    window.answers.mail_read = () => new Promise(() => {});
  });
  await mail.click('.msg-row');
  await mail.locator('#status-pill', { hasText: 'Opening' }).waitFor({ state: 'attached', timeout: 2000 });
  await mail.locator('#toast-text', { hasText: 'This mail was not opened. There is no connection right now.' }).waitFor({ timeout: 10_000 });
  assert.equal(await mail.locator('#status-pill').textContent(), '');
  await page.evaluate(() => { window.answers.mail_read = window.readMail; });
  await mail.click('.msg-row');
  await mail.locator('#reader-subject', { hasText: 'Your account' }).waitFor({ timeout: 2000 });
});
