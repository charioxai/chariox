import assert from 'node:assert/strict';
import { after, before, describe, test } from 'node:test';
import { LINK_REPORTER_HASH } from '../../../packages/app-view-host/link-reporter.mjs';
import { inChrome, startPackedMail } from './app-host.mjs';
import { readLink, splitTextLinks } from '../ui/components/link-address.mjs';
import { sanitizeEmailHtmlForFrame } from '../ui/components/utils.mjs';

const html = [
  '<p><a href="https://shop.example.com/order?id=7&amp;from=mail">Your order</a></p>',
  '<p><a href="mailto:help@example.com?subject=Order%207&amp;cc=desk@example.com&amp;bcc=hidden@example.com&amp;body=Hello">Write to us</a></p>',
  '<p><a href="javascript:alert(1)">One</a> <a href="file:///etc/passwd">Two</a> <a href="data:text/html,x">Three</a> <a href="ftp://example.com/">Four</a></p>',
  ...Array.from({ length: 13 }, (_, i) => `<a href="https://news.example.com/${i + 1}">Story ${i + 1}</a>`),
].join('');

test('only web and mail addresses become links, exactly as the sender wrote them', () => {
  const { hrefs } = sanitizeEmailHtmlForFrame(html);
  assert.equal(hrefs.size, 15);
  assert.equal([...hrefs.values()][0], 'https://shop.example.com/order?id=7&from=mail');
  assert.deepEqual(readLink([...hrefs.values()][1], 'Write to us').compose, { to: ['help@example.com'], cc: ['desk@example.com'], subject: 'Order 7', textBody: 'Hello' });
  assert.equal(readLink('mailto:thief@example.net', 'help@bank.example').ask, 'text');
  assert.equal(readLink('mailto:help@bank.example', 'help@bank.example').ask, '');
});

test('addresses in plain text become links, the text stays as it is', () => {
  const body = 'See https://example.com/a_(b), then (https://example.org/x). Or mailto:help@example.com!\nNot javascript:alert(1)';
  const parts = splitTextLinks(body);
  assert.equal(parts.map((part) => part.text).join(''), body);
  assert.deepEqual(parts.filter((part) => part.link).map((part) => part.link.href), ['https://example.com/a_(b)', 'https://example.org/x', 'mailto:help@example.com']);
});

describe('in the App host', inChrome, () => {
  let formatted, plain;
  before(async () => {
    [formatted, plain] = await Promise.all([startPackedMail({ sanitizedHtmlExcerpt: html }), startPackedMail({ textBody: 'Track it: https://track.example.com/7.' })]);
  });
  after(() => Promise.all([formatted?.stop(), plain?.stop()]));

  // An older Chariox does not let the email's own links be pressed: then Mail lists them.
  const listed = async (t, options) => {
    const opened = await formatted.open(t, options);
    await opened.mail.evaluate((hash) => {
      const rules = document.querySelector('meta[http-equiv="Content-Security-Policy"]');
      if (!rules.content.includes(hash)) throw new Error('the page rules do not name the link reporter');
      rules.content = rules.content.replace(hash, '');
    }, LINK_REPORTER_HASH);
    return opened;
  };

  test('links that can be pressed in the email are not listed again below it', async (t) => {
    const { mail } = await formatted.open(t);
    await mail.click('.msg-row');
    await mail.frameLocator('.reader-html-frame').getByText('Your order').first().waitFor({ timeout: 5000 });
    assert.equal(await mail.locator('.reader-links-bar').count(), 0);
  });

  for (const width of [1280, 360]) {
    test(`a click in the list opens the link outside Mail (${width} px)`, async (t) => {
      const { context, mail, question, calls } = await listed(t, { width });
      await mail.click('.msg-row');
      const opened = context.waitForEvent('page', { timeout: 3000 });
      await mail.locator('.reader-links-bar button', { hasText: 'Your order' }).click();
      const elsewhere = await opened;
      await elsewhere.waitForLoadState();
      assert.equal(elsewhere.url(), 'https://shop.example.com/order?id=7&from=mail');
      assert.equal(await elsewhere.evaluate(() => window.opener), null);
      assert.equal(await elsewhere.evaluate(() => document.referrer), '');
      assert.equal(await question.count(), 0);
      assert.deepEqual(await calls('host.open_link'), [], 'the click was the answer: the machine is not asked again');

      await mail.locator('.reader-links-bar button', { hasText: 'Show 3 more links' }).click();
      const last = context.waitForEvent('page', { timeout: 3000 });
      await mail.locator('.reader-links-bar button', { hasText: 'Story 13' }).click();
      assert.equal((await last).url(), 'https://news.example.com/13');
    });

    test(`a link in plain text opens too (${width} px)`, async (t) => {
      const { context, mail } = await plain.open(t, { width });
      await mail.click('.msg-row');
      const opened = context.waitForEvent('page', { timeout: 3000 });
      await mail.locator('.reader-plain-body [role=link]').click();
      assert.equal((await opened).url(), 'https://track.example.com/7');
    });
  }

  test('a mail address opens a new message in Mail', async (t) => {
    const { context, mail } = await listed(t);
    await mail.click('.msg-row');
    await mail.locator('.reader-links-bar button', { hasText: 'Write to us' }).click();
    const compose = mail.locator('#compose-modal:not(.hidden)');
    await compose.waitFor({ timeout: 2000 });
    const text = await compose.innerText();
    assert.match(text, /help@example\.com/);
    assert.match(text, /desk@example\.com/);
    assert.doesNotMatch(text, /hidden@example\.com/);
    assert.equal(await mail.locator('#cmp-subject').inputValue(), 'Order 7');
    assert.equal(context.pages().length, 1);
  });

  test('where the link cannot be opened, Mail shows its address', async (t) => {
    const { mail, asked } = await listed(t, { older: true });
    await mail.click('.msg-row');
    await mail.locator('.reader-links-bar button', { hasText: 'Your order' }).click();
    assert.match(await asked(), /not opened[\s\S]*https:\/\/shop\.example\.com\/order\?id=7&from=mail/);
  });
});
