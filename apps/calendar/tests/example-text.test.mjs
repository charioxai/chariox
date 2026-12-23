import { test } from 'node:test';
import assert from 'node:assert/strict';
import { chromium } from 'playwright-core';
import { readFileSync } from 'node:fs';
import { createCalendar } from '../runtime/calendar.mjs';
import { SOURCE_PREFIX, SOURCE_SUFFIX } from '../../../packages/app-view-host/bundle.mjs';

const stage = process.env.CALENDAR_STAGE;
const LOOKS = {
  light: ':root{--chariox-paper:#fdf6e8;--chariox-ink:#1f1b16;--chariox-muted:#5c564d;--chariox-panel:#fffef5}',
  dark: ':root{--chariox-paper:#1b1b29;--chariox-ink:#cdd6f4;--chariox-muted:#a6adc8;--chariox-panel:#232334}',
};

test('example text can be read and is weaker than typed text in both looks', { skip: !stage }, async (t) => {
  const browser = await chromium.launch({
    executablePath: process.env.CHROME_BIN || '/usr/bin/google-chrome',
    args: ['--no-sandbox'],
  });
  t.after(() => browser.close());
  const html = readFileSync(stage + '/ui/index.html', 'utf8');
  const source = JSON.parse(Buffer.from(html.slice(SOURCE_PREFIX.length, -SOURCE_SUFFIX.length), 'base64'));
  for (const [look, colours] of Object.entries(LOOKS)) {
    const page = await browser.newPage({ viewport: { width: 390, height: 780 } });
    const app = createCalendar({
      file: ':memory:',
      schedule: { set() {}, cancel() {} },
      notifications: { clear() {}, raise() {} },
    });
    await page.exposeFunction('invoke', (name, input) => app.tools[name](input));
    await page.setContent(`<html data-chariox-theme="${look}"><div id="${source.rootId}"></div></html>`);
    await page.addStyleTag({ content: colours + source.style });
    await page.evaluate(() => {
      window.chariox = { call: window.invoke };
    });
    await page.addScriptTag({ content: source.script });
    const measured = [];
    for (const [open, close] of [
      ['#search', '#searchClose'],
      ['#add', null],
    ]) {
      await page.click(open);
      const fields = await page
        .locator('input[placeholder]:visible, textarea[placeholder]:visible')
        .evaluateAll((all) => {
          const brush = document.createElement('canvas').getContext('2d', { willReadFrequently: true });
          const light = (colours) => {
            for (const colour of ['white', ...colours]) {
              brush.fillStyle = colour;
              brush.fillRect(0, 0, 1, 1);
            }
            const [r, g, b] = [...brush.getImageData(0, 0, 1, 1).data].map((v) =>
              v / 255 <= 0.04045 ? v / 255 / 12.92 : ((v / 255 + 0.055) / 1.055) ** 2.4,
            );
            return 0.2126 * r + 0.7152 * g + 0.0722 * b;
          };
          return all.map((field) => {
            const behind = [];
            for (let el = field; el; el = el.parentElement) behind.unshift(getComputedStyle(el).backgroundColor);
            const contrast = (colour) => {
              const [high, low] = [light(behind), light([...behind, colour])].sort((a, b) => b - a);
              return (high + 0.05) / (low + 0.05);
            };
            return {
              name: field.placeholder,
              example: contrast(getComputedStyle(field, '::placeholder').color),
              typed: contrast(getComputedStyle(field).color),
            };
          });
        });
      measured.push(...fields);
      if (close) await page.click(close);
    }
    const names = measured.map(({ name }) => name);
    for (const name of ['Search events', 'Title', 'Location', 'Email addresses', 'URL', 'Notes'])
      assert.ok(names.includes(name), `${name} is measured`);
    assert.deepEqual(
      measured.filter(({ example, typed }) => example < 4.5 || example > typed * 0.8),
      [],
      look,
    );
    await app.lifecycle.shutdown();
    await page.close();
  }
});
