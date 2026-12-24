import assert from 'node:assert/strict';
import { after, before, describe, test } from 'node:test';
import { inChrome, startPackedMail } from './app-host.mjs';

// The blue text of a formatted email, in the real App host: one press opens the link outside Mail, and only a link that
// may deceive is asked about (docs/MAIL.md §6; the rule itself: link-address.test.mjs).
const links = [
  ['order', 'https://shop.example.com/order?id=7', 'Your order'],
  ['bold', 'https://shop.example.com/bold', '<b>Bold <i>order</i></b>'],
  ['same', 'https://www.shop.example.com/long/path', 'shop.example.com'],
  ['umlaut', 'https://b\u00fccher.example/', 'Books'],
  ['tracking', 'https://click.mailer.example/x1', 'shop.com'],
  ['split', 'https://click.mailer.example/x2', 'shop<b>.com</b>'],
  ['comment', 'https://click.mailer.example/x3', 'Click <!-- </a> --> shop.com'],
  ['picture', 'https://click.mailer.example/x4', '<img alt="shop.com" src="https://pictures.example/a.png" width="90" height="20">'],
  ['blocks', 'https://click.mailer.example/x5', '<div>Read more.</div><div>Soon</div>'],
  ['pieces', 'https://click.mailer.example/x6', '<div></div><div>shop.com</div>'],
  ['number', 'http://192.0.2.7/', 'Number'],
  ['alphabet', 'https://\u0440\u0430ypal.com/', 'Letters'],
  ['name', 'https://shop.com@evil.example/', 'Name'],
];
const html = '<noscript>Shown without scripts</noscript><form><input name="closest"></form><a id="addEventListener"></a><img name="parent" alt="">'
  + links.map(([id, href, text]) => `<p><a class="${id}" title="https://not-this.example/" href="${href}">${text}</a></p>`).join('')
  + '<p><a class="write" href="mailto:help@example.com?subject=Hi">Write to us</a></p><p class="loose" data-chx-link="1">Not a link</p>';

describe('blue text in a formatted email', inChrome, () => {
  let packed;
  before(async () => {
    packed = await startPackedMail({ sanitizedHtmlExcerpt: html });
  });
  after(() => packed?.stop());

  async function openMail(t, options) {
    const opened = await packed.open(t, options);
    await opened.mail.click('.msg-row');
    const email = opened.mail.frameLocator('.reader-html-frame');
    await email.locator('.order').waitFor();
    const gone = [];
    const pages = () => [...gone, ...opened.context.pages().slice(1).map((page) => page.url())];
    /** What one act leads to: the address that opened, or what Mail asked. */
    const after = async (act) => {
      const before = pages().length;
      await act();
      for (let tries = 0; tries < 60; tries += 1) {
        if (pages().length > before && pages().at(-1) !== 'about:blank') {
          // Left open, it keeps Mail in the background, where the browser answers a press late or never.
          for (const page of opened.context.pages().slice(1)) {
            gone.push(page.url());
            await page.close();
          }
          return gone.at(-1);
        }
        if (await opened.question.count()) return opened.question.innerText();
        await opened.page.waitForTimeout(25);
      }
      return 'nothing';
    };
    return { ...opened, email, pages, after };
  }

  for (const width of [1280, 360]) {
    test(`one press opens an honest link, a deceptive one is asked about (${width} px)`, async (t) => {
      const { email, after, question, yes, no, pages } = await openMail(t, { width });
      assert.equal(await email.locator('text=Shown without scripts').count(), 1);
      for (const [id, address] of [['order', 'https://shop.example.com/order?id=7'], ['bold', 'https://shop.example.com/bold'], ['same', 'https://www.shop.example.com/long/path'], ['umlaut', 'https://xn--bcher-kva.example/'], ['blocks', 'https://click.mailer.example/x5']]) {
        assert.equal(await after(() => email.locator(`.${id}`).last().click()), address, id);
      }
      const opened = pages().length;
      for (const [id, address] of [['tracking', 'https://click.mailer.example/x1'], ['split', 'https://click.mailer.example/x2'], ['comment', 'https://click.mailer.example/x3'], ['picture', 'https://click.mailer.example/x4'], ['pieces', 'https://click.mailer.example/x6'], ['number', 'http://192.0.2.7/'], ['alphabet', 'https://xn--ypal-43d9g.com/'], ['name', 'https://evil.example/']]) {
        const asked = await after(() => email.locator(`.${id}`).last().click());
        assert.ok(asked.includes('Open this link?') && asked.includes(address), `${id}: ${asked}`);
        await no();
        await question.waitFor({ state: 'detached' });
      }
      assert.equal(pages().length, opened, 'Cancel opens nothing');
      await after(() => email.locator('.name').click());
      await yes();
      await email.locator('.order').waitFor();
      for (let tries = 0; pages().length === opened && tries < 60; tries += 1) await new Promise((done) => setTimeout(done, 25));
      assert.deepEqual(pages().slice(opened), ['https://evil.example/']);
    });
  }

  test('Enter opens too, the tooltip is the real address, a mail address starts a new message', async (t) => {
    const { mail, email, after, pages } = await openMail(t);
    await email.locator('.order').focus();
    assert.equal(await after(() => email.locator('.order').press('Enter')), 'https://shop.example.com/order?id=7');
    assert.equal(await email.locator('.order').getAttribute('title'), 'https://shop.example.com/order?id=7');
    const opened = pages().length;
    await email.locator('.loose').click();
    await email.locator('.write').click();
    await mail.locator('#compose-modal:not(.hidden)').waitFor({ timeout: 2000 });
    assert.equal(await mail.locator('#cmp-subject').inputValue(), 'Hi');
    assert.equal(pages().length, opened);
  });

  test('a long press shows the address and opens it only on the person\'s word', async (t) => {
    const { context, page, email, after, asked, no, yes, question, pages } = await openMail(t, { width: 360, touch: true });
    const touch = await context.newCDPSession(page);
    const hold = async (ms) => {
      const box = await email.locator('.order').boundingBox();
      await touch.send('Input.dispatchTouchEvent', { type: 'touchStart', touchPoints: [{ x: box.x + 8, y: box.y + 8 }] });
      await page.waitForTimeout(ms);
      await touch.send('Input.dispatchTouchEvent', { type: 'touchEnd', touchPoints: [] });
    };
    await hold(800);
    assert.match(await asked(), /Link address[\s\S]*https:\/\/shop\.example\.com\/order\?id=7/);
    await page.waitForTimeout(300);
    assert.deepEqual(pages(), []);
    await no();
    await question.waitFor({ state: 'detached' });
    assert.equal(await after(() => hold(40)), 'https://shop.example.com/order?id=7', 'a short touch opens');
    await hold(800);
    await asked();
    assert.match(await after(async () => { await yes(); await question.waitFor({ state: 'detached' }); }), /^https:\/\/shop/);
  });

  test('only the email\'s own frame is believed, and only a number it was given', async (t) => {
    const { page, mail, question, pages, calls } = await openMail(t);
    await mail.evaluate(() => {
      const shown = document.querySelector('.reader-html-frame');
      const number = Number(/data-chx-link="(\d+)"/.exec(shown.srcdoc)[1]);
      const other = document.createElement('iframe');
      other.sandbox = 'allow-scripts';
      document.body.append(other);
      const say = (source, data) => window.dispatchEvent(new MessageEvent('message', { source, data }));
      say(other.contentWindow, number);
      say(window, number);
      for (const data of [1, 0, -1, 1.5, NaN, String(number), [number], { number }, 'https://evil.example/', { href: 'https://evil.example/' }]) say(shown.contentWindow, data);
    });
    await page.waitForTimeout(400);
    assert.deepEqual(pages(), []);
    assert.equal(await question.count(), 0);
    assert.deepEqual(await calls('host.open_link'), []);
  });
});
