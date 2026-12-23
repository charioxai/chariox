// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The packed page in a real Chrome, wide and narrow, over the App's own program with a stand-in for the machine's sound.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { test } from 'node:test';
import { chromium } from 'playwright-core';
import { SANDBOX } from '../../../packages/app-view-host/document.mjs';
import { SOURCE_PREFIX, SOURCE_SUFFIX } from '../../../packages/app-view-host/bundle.mjs';
import { radio, setup } from './world.mjs';

const stage = process.env.MUSIC_STAGE;
const SONGS = Object.fromEntries(
  ['Anna Linden - Morning on the lake', 'Ben Berg - Rain on the roof', 'Dora Dahl - A long walk home through the old town after the last train', 'Emil Eck - <b>Seven steps']
    .map((name, i) => [`${name}.mp3`, 5_000 + i]),
);
const LIGHT = '--chariox-paper:#fdf6e8;--chariox-ink:#1f1b16;--chariox-muted:#6b6156;--chariox-line:#d3c7b4;--chariox-action-fill:#1f1b16;--chariox-action-label:#fdf6e8;--chariox-panel:#f7eddc;--chariox-surface-selected:#ece2d3;--chariox-surface-hover:#f3e9d8';
const DARK = '--chariox-paper:#1b1b29;--chariox-ink:#cdd6f4;--chariox-muted:#a6adc8;--chariox-line:#45475a;--chariox-action-fill:#cba6f7;--chariox-action-label:#1b1b29;--chariox-panel:#232334;--chariox-surface-selected:#34344a;--chariox-surface-hover:#2c2c40';

test('the packed Music page, wide and narrow', { skip: !stage }, async (t) => {
  const browser = await chromium.launch({ executablePath: process.env.CHROME_BIN || '/usr/bin/google-chrome', args: ['--no-sandbox'] });
  t.after(() => browser.close());
  const html = readFileSync(stage + '/ui/index.html', 'utf8');
  const source = JSON.parse(Buffer.from(html.slice(SOURCE_PREFIX.length, -SOURCE_SUFFIX.length), 'base64'));
  await Promise.all([[390, 660, DARK, 'dark'], [1066, 712, LIGHT, 'light']].map(async ([width, height, colours, theme]) => {
    const world = setup(t, { files: SONGS, stations: [radio('Jazz by the river'), radio('Night jazz')] });
    const { tools } = world.start();
    const page = await browser.newPage({ viewport: { width, height } });
    page.setDefaultTimeout(4_000);
    const errors = [];
    page.on('pageerror', ({ message }) => errors.push(message));
    await page.exposeFunction('invoke', async (name, input) => {
      if (name === 'view_changes') await world.hold;
      try { return { ok: await tools[name](input) }; } catch ({ message }) { return { message }; }
    });
    await page.route('https://music.test/', (route) => route.fulfill({
      contentType: 'text/html', headers: { 'Content-Security-Policy': 'sandbox ' + SANDBOX },
      body: `<!doctype html><html data-chariox-theme="${theme}"><div id="${source.rootId}"></div></html>`,
    }));
    await page.goto('https://music.test/');
    await page.addStyleTag({ content: `:root{${colours};--chariox-status-unread:steelblue;--chariox-button-curve:8px;--chariox-ui-font:system-ui}${source.style}` });
    await page.evaluate(() => {
      const call = async (name, input) => {
        const { ok, message } = await window.invoke(name, input);
        if (message) throw new Error(message);
        return ok;
      };
      window.chariox = { call, changes: async (since) => { while ((await call('view_changes', { since })).latest === since) await new Promise((r) => setTimeout(r, 50)); } };
    });
    await page.addScriptTag({ content: source.script });
    const button = (name) => page.getByRole('button', { name, exact: true });
    const picture = async (name) => {
      assert.ok(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth && document.documentElement.scrollHeight <= innerHeight), `${name} fits`);
      const small = await page.evaluate((least) => [...document.querySelectorAll('button')].filter((b) => b.offsetWidth && (b.offsetHeight < least || b.offsetWidth < least)).map((b) => b.id || b.className), width < 720 ? 44 : 32);
      assert.deepEqual(small, [], `${name}: room for a finger`);
      if (process.env.MUSIC_EVIDENCE) await page.screenshot({ path: `${process.env.MUSIC_EVIDENCE}/${width}-${name}.png` });
    };

    await page.getByRole('heading', { name: 'No music yet.' }).waitFor();
    await picture('empty');
    await button('Choose a folder').click();
    await page.getByText('Choose the folder in the question that just appeared.').waitFor();
    await new Promise((r) => setTimeout(r, 400));
    assert.match(await page.locator('#said').textContent(), /^Choose the folder/, 'it stays while the question is open');
    world.answer('granted');
    // The folder's songs come by themselves, and what a file is named is only text.
    await page.getByText('Rain on the roof').waitFor();
    await page.getByText('<b>Seven steps').waitFor();
    assert.equal(await page.locator('#said').textContent(), '');
    await page.getByText('Morning on the lake').click();
    await page.locator('.row[aria-current]').getByText('Morning on the lake').waitFor();
    world.sound.set({ positionMs: 78_000, durationMs: 222_000 });
    await page.getByText('3:42').waitFor();
    await page.waitForFunction(() => /^1:(19|2\d)$/.test(document.querySelector('#at').textContent));
    await picture('songs');
    // Example text has the muted colour of the look, not Chrome's own grey, which is too dark in the dark look.
    assert.deepEqual(await page.locator('#search').evaluate((field) => {
      const muted = Object.assign(document.createElement('i'), { style: 'color:var(--chariox-muted)' });
      document.body.append(muted);
      const [wanted, shown] = [getComputedStyle(muted).color, getComputedStyle(field, '::placeholder').color];
      muted.remove();
      return shown === wanted || { wanted, shown };
    }), true);
    await button('Next').click();
    await page.locator('#title').getByText('Rain on the roof').waitFor();
    await button('Pause').click();
    await button('Play').click();
    await button('Pause').waitFor();
    // An agent, or a call, changes it: the page follows.
    world.sound.set({ state: 'paused', reason: 'in_call', inCall: true });
    await page.getByText('“Rain on the roof” starts after the call.').waitFor();
    await button('Play').waitFor();
    world.sound.set({ state: 'playing', reason: null, inCall: false });
    await button('Pause').waitFor();
    await page.getByRole('searchbox').fill('dora');
    await page.waitForFunction(() => document.querySelectorAll('.row').length === 1);
    await page.getByRole('searchbox').fill('nobody');
    await page.getByRole('heading', { name: 'Nothing matches “nobody”.', exact: true }).waitFor();
    await picture('no-match');
    await button('Clear search').click();
    await page.getByText('Rain on the roof').first().waitFor();
    assert.equal(await page.getByRole('searchbox').inputValue(), '');
    assert.equal(await page.evaluate(() => document.activeElement.id), 'search');
    await button('Clear search').waitFor({ state: 'hidden' });

    await button('Radio').click();
    // What the page says of its own failure stays until the next press, also when the machine tells something new.
    world.online = false;
    await page.getByRole('searchbox').fill('blues');
    await page.getByText('Check the internet connection.').waitFor();
    world.sound.set({ positionMs: 80_000 });
    await new Promise((r) => setTimeout(r, 400));
    assert.match(await page.locator('#said').textContent(), /Check the internet connection/);
    world.online = true;
    await page.getByRole('searchbox').fill('');
    await page.waitForFunction(() => !document.querySelector('#said').textContent);
    await page.getByRole('heading', { name: 'No starred station yet.' }).waitFor();
    await page.getByRole('searchbox').fill('jazz');
    await button('Star Jazz by the river').click();
    await button('Take the star from Jazz by the river').waitFor();
    await page.getByText('Night jazz').click();
    await page.locator('#title').getByText('Night jazz').waitFor();
    await page.getByText('Live', { exact: true }).waitFor();
    await picture('radio');
    world.sound.set({ state: 'failed', reason: 'no_answer' });
    await page.getByText('“Night jazz” does not answer.').waitFor();
    await button('Try again').waitFor();
    await picture('failed');
    // A folder is asked for while a station is silent: first the question's line, then the station's again.
    const said = (text) => page.waitForFunction((text) => document.querySelector('#said').textContent.startsWith(text), text);
    await button('Songs').click();
    await button('Folder').click();
    await said('Choose the folder');
    await new Promise((r) => setTimeout(r, 400));
    assert.match(await page.locator('#said').textContent(), /^Choose the folder/);
    assert.equal(await button('Try again').isVisible(), false);
    world.files = { 'Fay Fuchs - The other folder.mp3': 7_000 };
    world.answer('granted');
    await said('“Night jazz” does not answer.');
    await button('Try again').waitFor();
    await page.getByText('The other folder').waitFor();
    // Answered before the page asks the next time: its line goes, and the new songs come.
    world.hold = new Promise((release) => (world.release = release));
    await button('Folder').click();
    await said('Choose the folder');
    world.files = { 'Gil Gold - The third folder.mp3': 8_000 };
    world.answer('granted');
    world.release();
    await said('“Night jazz” does not answer.');
    await page.getByText('The third folder').waitFor();
    await button('Radio').click();
    await button('Play Jazz by the river').click();
    await page.locator('#title').getByText('Jazz by the river').waitFor();
    await button('Try again').waitFor({ state: 'hidden' });
    world.sound.set({ state: 'failed', reason: 'connection_lost' });
    await button('Try again').click();
    await button('Pause').waitFor();
    assert.equal(world.sound.status.item.title, 'Jazz by the river');
    if (width > 720) {
      await page.getByRole('slider', { name: 'Volume' }).fill('15');
      await page.waitForFunction(() => document.querySelector('#volume').value === '15');
      assert.equal(world.sound.status.volume, 0.15);
    }
    assert.deepEqual(errors, []);
  }));
});
