import assert from 'node:assert/strict';
import { after, before, test } from 'node:test';
import { MAX_QUOTED_BYTES, composeBodyWithSignatureAndQuote } from '../ui/components/utils.mjs';
import { inChrome, startPackedMail } from './app-host.mjs';

const PIECE = 10_000;
const lines = (count) => Array.from({ length: count }, (_, i) => `Line ${i + 1} of the report`).join('\n');
const people = Array.from({ length: 45 }, (_, i) => ({ name: '', address: `person${i + 1}@example.net` }));
const files = Array.from({ length: 25 }, (_, i) => ({ id: `file-${i + 1}`, filename: `scan ${i + 1}.pdf`, contentType: 'application/pdf', sizeBytes: 1024, isInline: false }));

let packed;
before(async () => { packed = await startPackedMail(); });
after(() => packed?.stop());

/** Mail's machine gives the email in pieces of 10,000 letters, 20 people and 20 files. */
async function openLong(t, text, html = '', broken = null) {
  const opened = await packed.open(t);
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
