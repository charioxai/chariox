import assert from 'node:assert/strict';
import { after, before, test } from 'node:test';
import { describeSending } from '../ui/components/outbox-words.mjs';
import { inChrome, startPackedMail } from './app-host.mjs';

const FOR_DEVELOPERS = /\b(kernel|stag(e|ed|ing)|chunks?|expunge|CSP|LSUB|IDLE|RPC|RFC \d+|SQLite|endpoints?|payload|reconcile|X-Mailer|User-Agent|allowlist|mail_[a-z_]+|person_confirmed)\b/;

let packed;
before(async () => { packed = await startPackedMail({ subject: '' }); });
after(() => packed?.stop());

test('a message for later says when it goes out', () => {
  const noon = new Date(2026, 11, 23, 12).getTime();
  const at = (sendAfterMs) => describeSending({ status: 'queued', attempts: 0, sendAfterMs }, noon);
  assert.deepEqual(at(noon + 2 * 3_600_000), { title: 'Scheduled', text: 'Goes out today at 14:00.' });
  assert.match(at(noon + 26 * 3_600_000).text, /^Goes out .*24.*14:00\.$/);
  assert.equal(describeSending({ status: 'queued', attempts: 0, sendAfterMs: 0 }, noon).title, 'Waiting');
});

test('Mail speaks to a person', inChrome, async (t) => {
  const { mail } = await packed.open(t);
  await mail.click('.msg-row');
  await mail.locator('#reader-subject', { hasText: '(no subject)' }).waitFor({ timeout: 2000 });
  await mail.locator('#btn-settings').click();
  for (const tab of ['setup', 'accounts', 'display', 'privacy']) {
    await mail.locator(`[data-settings-tab="${tab}"]`).click();
    assert.doesNotMatch(await mail.locator(`#settings-panel-${tab}`).textContent(), FOR_DEVELOPERS, tab);
  }
  assert.doesNotMatch(await mail.locator('body').evaluate((body) => { const words = body.cloneNode(true); for (const code of words.querySelectorAll('script, style')) code.remove(); return words.textContent; }), FOR_DEVELOPERS);
});
