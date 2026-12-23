import assert from 'node:assert/strict';
import { after, before, test } from 'node:test';
import { inChrome, startPackedMail } from './app-host.mjs';

let packed;
before(async () => { packed = await startPackedMail(); });
after(() => packed?.stop());

test('the search filters offer nothing Mail does not do', inChrome, async (t) => {
  const { mail } = await packed.open(t);
  await mail.click('#btn-search-adv');
  const filters = mail.locator('#search-adv-panel');
  await filters.getByText('After date').waitFor({ timeout: 2000 });
  assert.doesNotMatch(await filters.innerText(), /server/i);
});
