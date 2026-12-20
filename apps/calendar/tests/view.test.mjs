import { test } from 'node:test';
import assert from 'node:assert/strict';
import { chromium } from 'playwright-core';
import { readFileSync } from 'node:fs';
import { createCalendar } from '../runtime/calendar.mjs';
import { SOURCE_PREFIX, SOURCE_SUFFIX } from '../../../packages/app-view-host/bundle.mjs';

const stage = process.env.CALENDAR_STAGE;
test('packaged Calendar view on desktop and phone', { skip: !stage }, async (t) => {
  const browser = await chromium.launch({
    executablePath: process.env.CHROME_BIN || '/usr/bin/google-chrome',
    args: ['--no-sandbox'],
  });
  t.after(() => browser.close());
  const html = readFileSync(stage + '/ui/index.html', 'utf8');
  const source = JSON.parse(Buffer.from(html.slice(SOURCE_PREFIX.length, -SOURCE_SUFFIX.length), 'base64'));
  for (const [width, height] of [
    [360, 760],
    [1280, 800],
  ])
    for (const deviceScaleFactor of [1, 2]) {
      const app = createCalendar({
        file: ':memory:',
        schedule: { set() {}, cancel() {} },
        notifications: { clear() {}, raise() {} },
      });
      const page = await browser.newPage({ viewport: { width, height }, deviceScaleFactor });
      const errors = [];
      page.on('pageerror', (err) => errors.push(err.message));
      page.setDefaultTimeout(2500);
      await page.exposeFunction('invoke', (name, input) => app.tools[name](input));
      await page.setContent('<div id="' + source.rootId + '"></div>');
      await page.addStyleTag({
        content:
          ':root{--chariox-paper:white;--chariox-ink:black;--chariox-muted:dimgray;--chariox-line:lightgray;--chariox-action-fill:black;--chariox-action-label:white;--chariox-panel:whitesmoke;--chariox-surface-selected:lightgray;--chariox-status-unread:steelblue;--chariox-danger:firebrick;--chariox-button-curve:10px;--chariox-pane-curve:16px;--chariox-ui-font:system-ui}' +
          source.style,
      });
      await page.evaluate(() => {
        window.chariox = { call: window.invoke };
      });
      await page.addScriptTag({ content: source.script });
      const click = (selector) => page.locator(selector).first().click();
      const capture = async (name) => {
        assert.ok(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth));
        if (process.env.CALENDAR_EVIDENCE)
          await page.screenshot({
            path: process.env.CALENDAR_EVIDENCE + '/' + width + '-' + deviceScaleFactor + '-' + name + '.png',
          });
      };
      await click('#back');
      await click('.mini');
      await click('.date:not(.outside)');
      await click('#today');
      await click('#add');
      await page.fill('#title', 'Planning');
      await capture('sheet');
      await click('#save');
      await click('.event');
      await click('#edit');
      await page.fill('#title', 'Next steps');
      await click('#save');
      await click('[data-mode=week]');
      await click('[data-mode=list]');
      await page.getByText('Next steps', { exact: false }).first().waitFor();
      await click(width === 360 ? '#back' : '[data-mode=month]');
      await page.locator('.date[aria-current]').waitFor();
      await capture('month');
      await click('#calendars');
      await click('#choices input');
      await click('#done');
      await page.locator('.event').first().waitFor({ state: 'detached' });
      await click('#calendars');
      await click('#choices input');
      await click('#done');
      await click('.event');
      await click('#edit');
      await click('#remove');
      await click('#remove');
      await page.locator('.event').first().waitFor({ state: 'detached' });
      await click('#undo');
      await page.locator('.event').first().waitFor();
      await click('#inbox');
      await page.getByText('No invitations').waitFor();
      assert.deepEqual(errors, []);
      await page.close();
      await app.lifecycle.shutdown();
    }
});
