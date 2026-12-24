import assert from 'node:assert/strict';
import { after, before, describe, test } from 'node:test';
import { inChrome, startPackedMail } from './app-host.mjs';

// An App's page can neither print nor hand the person a file: the sandbox drops both without a word.
describe('Mail offers only what an App can do', inChrome, () => {
  let packed;
  before(async () => { packed = await startPackedMail(); });
  after(() => packed?.stop());

  for (const width of [1280, 360]) {
    test(`no Print in the message menu (${width} px)`, async (t) => {
      const { mail } = await packed.open(t, { width });
      await mail.click('.msg-row');
      await mail.click('#btn-reader-more');
      const menu = mail.locator('#reader-more-menu:not(.hidden)');
      await menu.waitFor({ timeout: 2000 });
      const text = await menu.innerText();
      assert.match(text, /Show headers/);
      assert.doesNotMatch(text, /Print/);
    });
  }

  test('settings are read from a file, and no Export says it saved one', async (t) => {
    const { mail } = await packed.open(t);
    await mail.click('#btn-settings');
    await mail.click('[data-settings-tab="privacy"]');
    const modal = mail.locator('#settings-modal');
    const file = modal.locator('input[accept*=json]');
    await file.waitFor({ state: 'attached', timeout: 2000 });
    assert.equal(await modal.getByRole('button', { name: /export/i }).count(), 0);
    await file.setInputFiles({ name: 'settings.json', mimeType: 'application/json', buffer: Buffer.from('{"uiPrefs":{}}') });
    await mail.getByText('Settings imported').waitFor({ timeout: 2000 });
  });
});
