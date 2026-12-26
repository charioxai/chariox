// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from 'node:assert/strict';
import { after, before, test } from 'node:test';
import { inChrome, startPackedMail } from './app-host.mjs';

let packed;
before(async () => { packed = await startPackedMail(); });
after(() => packed?.stop());

test('a press on an email counts although the list was refreshed while the button was down', inChrome, async (t) => {
  const { page, mail, calls } = await packed.open(t);
  await page.evaluate(() => {
    let revision = 1;
    const changes = [];
    const known = window.answers.view_state;
    window.answers.view_state = () => ({ ...known(), revision });
    window.answers.view_changes = ({ since }) => ({ latest: revision, dropped: false, changes: changes.filter(({ seq }) => seq > since) });
    window.newMail = () => { revision += 1; changes.push({ seq: revision, delta: { kind: 'sync_completed', detail: {} } }); };
  });
  const measureStanding = async (selector) => {
    const deadline = Date.now() + 2000;
    while (Date.now() < deadline) {
      const box = await mail.locator(selector).first().boundingBox({ timeout: Math.max(100, deadline - Date.now()) }).catch(() => null);
      if (box && box.width > 0 && box.height > 0) return box;
      await page.waitForTimeout(25);
    }
    throw new Error(`${selector} had no bounding box within 2000 ms`);
  };
  const pressThrough = async (selector) => {
    const { x, y, width, height } = await measureStanding(selector);
    await page.mouse.move(x + width / 2, y + height / 2);
    await page.mouse.down();
    await mail.evaluate(() => { document.querySelector('.msg-row').dataset.old = 'yes'; });
    await page.evaluate(() => window.newMail());
    await mail.waitForFunction(() => document.querySelector('.msg-row') && !document.querySelector('.msg-row').dataset.old, null, { timeout: 8000 });
    await page.mouse.up();
  };

  await pressThrough('.msg-row .star-btn');
  await page.waitForFunction(() => window.calls.some(([method]) => method === 'mail_flag'), null, { timeout: 2000 });
  assert.deepEqual(await calls('mail_read'), [], 'the star does not open the email');
  assert.equal((await calls('mail_flag')).length, 1, 'one press sets the star once');
  await pressThrough('.msg-row .msg-subject');
  await page.waitForFunction(() => window.calls.some(([method]) => method === 'mail_read'), null, { timeout: 2000 });
});
