// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from 'node:assert/strict';
import { after, before, test } from 'node:test';
import { MAX_QUOTED_BYTES, composeBodyWithSignatureAndQuote } from '../ui/components/utils.mjs';
import { LINK_REPORTER_HASH } from '../../../packages/app-view-host/link-reporter.mjs';
import { inChrome, startPackedMail } from './app-host.mjs';

const PIECE = 10_000;
const lines = (count) => Array.from({ length: count }, (_, i) => `Line ${i + 1} of the report`).join('\n');
const people = Array.from({ length: 45 }, (_, i) => ({ name: '', address: `person${i + 1}@example.net` }));
const files = Array.from({ length: 25 }, (_, i) => ({ id: `file-${i + 1}`, filename: `scan ${i + 1}.pdf`, contentType: 'application/pdf', sizeBytes: 1024, isInline: false }));

let packed;
before(async () => { packed = await startPackedMail(); });
after(() => packed?.stop());

/** Mail's machine gives the email in pieces of 10,000 letters, 20 people and 20 files. */
async function openLong(t, text, html = '', broken = null, linksListed = false, openOptions = {}) {
  const opened = await packed.open(t, openOptions);
  await opened.page.evaluate(({ text: whole, html: page, people: all, files: allFiles, PIECE: size, broken: from }) => {
    window.broken = from;
    const known = window.answers.mail_read();
    window.answers.mail_read = ({ bodyOffset = 0, htmlOffset = 0, toOffset = 0, attachmentOffset = 0, bodyLimit = size, htmlLimit = size }) => {
      if ({ bodyOffset, htmlOffset, toOffset, attachmentOffset }[window.broken] > 0) throw new Error('The connection broke');
      const next = (offset, length, total) => (offset + length < total ? offset + length : null);
      const textSize = Math.min(size, bodyLimit);
      const htmlSize = Math.min(size, htmlLimit);
      return {
        ...known,
        messages: [{
          ...known.messages[0],
          to: all.slice(toOffset, toOffset + 20), nextToOffset: next(toOffset, 20, all.length),
          attachments: allFiles.slice(attachmentOffset, attachmentOffset + 20), nextAttachmentOffset: next(attachmentOffset, 20, allFiles.length),
          textBody: whole.slice(bodyOffset, bodyOffset + textSize), nextBodyOffset: next(bodyOffset, textSize, whole.length), textBodyTotalBytes: whole.length,
          sanitizedHtmlExcerpt: page.slice(htmlOffset, htmlOffset + htmlSize), nextHtmlOffset: next(htmlOffset, htmlSize, page.length), sanitizedHtmlTotalBytes: page.length,
        }],
      };
    };
  }, { text, html, people, files, PIECE, broken });
  // As in an older Chariox, whose page rules do not let the links in the email be pressed: Mail lists them below it.
  if (linksListed) {
    await opened.mail.evaluate((hash) => {
      const rules = document.querySelector('meta[http-equiv="Content-Security-Policy"]');
      if (!rules.content.includes(hash)) throw new Error('the page rules do not name the link reporter');
      rules.content = rules.content.replace(hash, '');
    }, LINK_REPORTER_HASH);
  }
  await opened.mail.click('.msg-row');
  await opened.mail.locator('#reader-subject', { hasText: 'Your account' }).waitFor();
  return opened;
}

test('one press shows all of a long email', inChrome, async (t) => {
  const { mail } = await openLong(t, lines(30_000));
  const more = mail.getByRole('button', { name: /^Show the whole email/ });
  await more.click();
  await more.waitFor({ state: 'detached', timeout: 10_000 });
  assert.match(await mail.locator('.reader-plain-body').textContent(), /Line 30000 of the report$/);
});

/** The reason stands in the email, right above the button and nothing over it, and not in the floating notice. */
async function saysWhy(mail) {
  const why = mail.locator('.reader-rest-error', { hasText: 'The rest of this email was not loaded.' });
  await why.waitFor({ timeout: 5000 });
  const more = mail.getByRole('button', { name: /^Show the whole email/ });
  await more.scrollIntoViewIfNeeded();
  const [text, button] = [await why.boundingBox(), await more.boundingBox()];
  assert.ok(text.y + text.height <= button.y && button.y - text.y - text.height < 24, 'the reason stands right above the button');
  assert.equal(await mail.locator('#toast-bar:not(.hidden)').count(), 0);
}

/** Once all of it is here, neither the button nor the reason is left. */
async function allHere(mail) {
  await mail.getByRole('button', { name: /^Show the whole email/ }).waitFor({ state: 'detached', timeout: 10_000 });
  assert.equal(await mail.getByText(/was not loaded/).filter({ visible: true }).count(), 0);
}

test('when the rest does not come, the same button tries again', inChrome, async (t) => {
  const { page, mail } = await openLong(t, lines(30_000));
  const more = mail.getByRole('button', { name: /^Show the whole email/ });
  await more.waitFor({ timeout: 10_000 });
  await page.evaluate(() => { window.refuse = 'mail_read'; });
  await more.click();
  await saysWhy(mail);
  await page.evaluate(() => { window.refuse = null; });
  await more.click({ timeout: 3000 });
  await allHere(mail);
  assert.match(await mail.locator('.reader-plain-body').textContent(), /Line 30000 of the report$/);
});

for (const [what, broken, html] of [['text', 'bodyOffset', ''], ['page', 'htmlOffset', `<p>${'Report '.repeat(4_000)}</p>`], ['list of people', 'toOffset', '']]) {
  test(`an email opens with what is here when a later part of its ${what} does not come`, inChrome, async (t) => {
    const { page, mail } = await openLong(t, lines(1_500), html, broken);
    await saysWhy(mail);
    if (!html) assert.match(await mail.locator('.reader-plain-body').textContent(), /^Line 1 of the report/);
    const more = mail.getByRole('button', { name: /^Show the whole email/ });
    await more.waitFor({ timeout: 5000 });
    await page.evaluate(() => { window.broken = null; });
    await more.click();
    await allHere(mail);
    if (!html) assert.match(await mail.locator('.reader-plain-body').textContent(), /Line 1500 of the report$/);
  });
}

for (const [what, broken] of [['people', 'toOffset'], ['files', 'attachmentOffset']]) {
  test(`one press shows the ${what} of a short email that did not come at first`, inChrome, async (t) => {
    const { page, mail } = await openLong(t, 'See you at noon.', '', broken);
    const more = mail.getByRole('button', { name: 'Show the whole email', exact: true });
    await more.waitFor({ timeout: 5000 });
    await saysWhy(mail);
    await page.evaluate(() => { window.broken = null; });
    await more.click();
    await allHere(mail);
    assert.equal(await mail.locator('.reader-attachments .att-chip').count(), 25);
    await mail.getByRole('button', { name: 'Details', exact: true }).click();
    await mail.getByText(/person45@example\.net/).first().waitFor({ timeout: 5000 });
  });
}

test('an answer goes to everyone and quotes an email that came in pieces to its end', inChrome, async (t) => {
  const { page, mail } = await openLong(t, lines(1_500), `<p>${'Report '.repeat(4_000)}</p>`);
  await page.keyboard.press('a');
  await mail.locator('#compose-modal:not(.hidden)').waitFor({ timeout: 5000 });
  assert.match(await mail.locator('#cmp-plain-body').inputValue(), /> Line 1500 of the report/);
  assert.match(await mail.locator('#cmp-cc-wrap').textContent(), /person45@example\.net/);
});

test('what does not fit a message is named in it', () => {
  const quote = (text) => composeBodyWithSignatureAndQuote({ replyMode: 'forward', originalMessage: { from: 'bob@example.net', subject: 'Report', textBody: text } });
  assert.match(quote(lines(30_000)), /\[The email is longer\. The rest is missing here\.\]$/);
  assert.ok(JSON.stringify(quote(lines(30_000))).length < MAX_QUOTED_BYTES + 1024);
  assert.doesNotMatch(quote(lines(100)), /is longer/);
});

/** Every text of the message area with its contrast as a person sees it: all backgrounds behind it painted one over the other. */
const contrasts = (mail) => mail.locator('.thread-msg-body-wrap').evaluate((area) => {
  const brush = Object.assign(document.createElement('canvas'), { width: 1, height: 1 }).getContext('2d', { willReadFrequently: true });
  const paint = (colours) => {
    brush.fillStyle = '#fff';
    for (const colour of ['#fff', ...colours]) { brush.fillStyle = colour; brush.fillRect(0, 0, 1, 1); }
    return [...brush.getImageData(0, 0, 1, 1).data].slice(0, 3);
  };
  const light = (rgb) => rgb.map((v) => v / 255).map((v) => (v <= 0.04045 ? v / 12.92 : ((v + 0.055) / 1.055) ** 2.4)).reduce((sum, v, i) => sum + v * [0.2126, 0.7152, 0.0722][i], 0);
  const seen = [];
  const texts = document.createTreeWalker(area, NodeFilter.SHOW_TEXT);
  while (texts.nextNode()) {
    const holder = texts.currentNode.parentElement;
    if (!texts.currentNode.data.trim() || !holder.getClientRects().length) continue;
    const behind = [];
    for (let el = holder; el; el = el.parentElement) behind.unshift(getComputedStyle(el).backgroundColor);
    const [a, b] = [light(paint(behind)), light(paint([...behind, getComputedStyle(holder).color]))].sort((x, y) => y - x);
    seen.push({ text: texts.currentNode.data.trim().slice(0, 40), contrast: Math.round(((a + 0.05) / (b + 0.05)) * 10) / 10 });
  }
  return seen;
});

const manyLinks = Array.from({ length: 14 }, (_, i) => `<p><a href="https://shop.example.test/${i + 1}">Story ${i + 1}</a></p>`).join('');
// The colours Chariox gives its Apps change with its look, so one of the two sets here is as wrong for the chosen background as it gets.
for (const [theme, chosen, host] of [['dark', 'light', ['#f4efe6', '#c9c2b6', '#ff9d9d', '#1b1a18']], ['light', 'dark', ['#1f1b16', '#5c564d', '#a3261b', '#fffdf7']]]) {
  for (const inChariox of [false, true]) {
    test(`every text on a ${chosen} message background can be read in the ${theme} theme${inChariox ? ' with the colours of Chariox' : ''}`, inChrome, async (t) => {
      for (const html of ['', manyLinks]) {
        const { mail } = await openLong(t, 'See you at https://shop.example.test/noon.', html, 'toOffset', Boolean(html));
        await saysWhy(mail);
        await mail.evaluate(([base, colours]) => {
          const root = document.documentElement;
          root.dataset.theme = base;
          if (!colours) return;
          root.dataset.charioxTheme = base;
          ['ink', 'muted', 'danger', 'panel'].forEach((name, i) => root.style.setProperty(`--chariox-${name}`, colours[i]));
        }, [theme, inChariox ? host : null]);
        await mail.locator('[data-reader-action="toggle-reader-theme"]').evaluate((item) => item.click());
        await mail.locator(`.thread-msg-body-wrap.reader-${chosen}`).waitFor({ timeout: 5000 });
        await mail.waitForTimeout(300);
        const seen = await contrasts(mail);
        const words = seen.map(({ text }) => text).join('\n');
        for (const part of ['The rest of this email was not loaded', 'Show the whole email', ...(html ? ['Links:', 'Story 1 (', 'Show 2 more links'] : ['See you at', 'https://shop'])]) assert.ok(words.includes(part), `${part} is measured`);
        assert.deepEqual(seen.filter(({ contrast }) => contrast < 4.5), []);
      }
    });
  }
}

// Row 1745: a formatted HTML email grows to the height of its content instead of scrolling in a small fixed box.
const longNewsletter = Array.from({ length: 80 }, (_, i) =>
  `<p>Offer ${i + 1}: Long text about offer ${i + 1} that goes on for a while. <a href="https://shop.example.test/offer/${i + 1}">See it</a></p>`
).join('');

for (const width of [1280, 360]) {
  test(`a long formatted email grows to its content height without a nested scrollbar or link list (${width} px)`, inChrome, async (t) => {
    const { mail } = await openLong(t, 'plain fallback', longNewsletter, null, false, { width });
    const frame = mail.locator('.reader-html-frame');
    await frame.waitFor({ timeout: 5000 });
    await mail.waitForFunction(() => {
      const el = document.querySelector('.reader-html-frame');
      return Boolean(el && el.getBoundingClientRect().height > 1000);
    }, null, { timeout: 5000 });
    const measured = await frame.evaluate((el) => ({
      height: Math.round(el.getBoundingClientRect().height),
      linksBarCount: document.querySelectorAll('.reader-links-bar').length,
    }));
    const inner = await mail.frameLocator('.reader-html-frame').locator('body').evaluate(() => ({
      scrollHeight: document.documentElement.scrollHeight,
      clientHeight: document.documentElement.clientHeight,
    }));
    assert.equal(measured.linksBarCount, 0, 'no duplicate link button list below the email');
    assert.ok(measured.height >= inner.scrollHeight - 2, `iframe height ${measured.height} must fit full content ${inner.scrollHeight}`);
    assert.ok(inner.scrollHeight <= inner.clientHeight + 2, `email frame must not trap content in an inner scrollbar (${inner.scrollHeight} > ${inner.clientHeight})`);
  });
}

test('a formatted email with 100vh/100% height, html padding, body margins and clobbered body name fits without a scrollbar or resize loop', inChrome, async (t) => {
  const quirky = [
    '<style>html, body { height: 100%; min-height: 100vh; padding: 24px; } body { display: block; margin: 20px 0; } p { margin: 24px 0; }</style>',
    '<img name="body"><form name="body"></form><p>Short note.</p>',
  ].join('');
  const { mail } = await openLong(t, 'Short note.', quirky, null, false);
  const frame = mail.locator('.reader-html-frame');
  await frame.waitFor({ timeout: 5000 });
  await mail.waitForTimeout(400);
  const h1 = Math.round((await frame.boundingBox()).height);
  await mail.waitForTimeout(300);
  const h2 = Math.round((await frame.boundingBox()).height);
  const inner = await mail.frameLocator('.reader-html-frame').locator(':root').evaluate((root) => ({
    scrollHeight: root.scrollHeight,
    clientHeight: root.clientHeight,
  }));
  assert.equal(h2, h1, 'frame height must stabilize without growing forever');
  assert.ok(h1 < 260, `short quirky email stayed compact (got ${h1}px)`);
  assert.ok(inner.scrollHeight <= inner.clientHeight + 2, `email frame must include html padding and body margins (${inner.scrollHeight} > ${inner.clientHeight})`);
});

test('a truncated formatted newsletter grows again when "Show the whole email" loads the rest, and ignores height messages from other frames', inChrome, async (t) => {
  // Exceed 512 KiB so Mail stops after the initial excerpt and offers "Show the whole email".
  const hugeHtml = Array.from({ length: 6500 }, (_, i) =>
    `<p>Offer ${i + 1}: Long text about offer ${i + 1} that goes on for a while. <a href="https://shop.example.test/o/${i + 1}">See it</a></p>`
  ).join('');
  const { mail } = await openLong(t, 'plain fallback', hugeHtml, null, false);
  const more = mail.getByRole('button', { name: /^Show the whole email/ });
  await more.waitFor({ timeout: 10_000 });
  const frame = mail.locator('.reader-html-frame');
  await mail.waitForFunction(() => {
    const el = document.querySelector('.reader-html-frame');
    return Boolean(el && el.getBoundingClientRect().height > 1000);
  }, null, { timeout: 5000 });
  const beforeH = Math.round((await frame.boundingBox()).height);

  // A spoofed { height } from another iframe must be ignored.
  await mail.evaluate(() => {
    const other = document.createElement('iframe');
    document.body.append(other);
    window.dispatchEvent(new MessageEvent('message', { source: other.contentWindow, data: { height: 99999 } }));
    other.remove();
  });
  await mail.waitForTimeout(100);
  assert.equal(Math.round((await frame.boundingBox()).height), beforeH, 'spoofed height from another frame is ignored');

  await more.click();
  await more.waitFor({ state: 'detached', timeout: 10_000 });
  await mail.waitForFunction((prev) => {
    const el = document.querySelector('.reader-html-frame');
    return Boolean(el && el.getBoundingClientRect().height > prev + 1000);
  }, beforeH, { timeout: 10_000 });
  const afterH = Math.round((await frame.boundingBox()).height);
  assert.ok(afterH > beforeH + 1000, `frame height grew after loading the rest (${beforeH} -> ${afterH})`);
});
