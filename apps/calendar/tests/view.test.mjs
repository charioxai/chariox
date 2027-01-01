// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { chromium } from 'playwright-core';
import { readFileSync } from 'node:fs';
import { createCalendar } from '../runtime/calendar.mjs';
import { remoteCalendars } from '../runtime/sync.mjs';
import { SANDBOX } from '../../../packages/app-view-host/document.mjs';
import { SOURCE_PREFIX, SOURCE_SUFFIX } from '../../../packages/app-view-host/bundle.mjs';

const stage = process.env.CALENDAR_STAGE;
async function fillWhen(page, name, value) {
  const [datePart, timePart] = value.split('T');
  await page.fill('#' + name + 'Date', datePart);
  if (timePart) await page.fill('#' + name + 'Time', timePart);
}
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
      const members = ['team', 'project'];
      let pending;
      const app = createCalendar({
        file: ':memory:',
        now: () => Date.UTC(2030, 0, 2, 10),
        remote: {
          sync(store) {
            const invitation = {
              id: 'incoming',
              revision: '1',
              calendarId: 'team',
              title: 'Review session',
              invited: true,
              organizer: 'host@example.org',
              guests: ['me@example.org'],
              startMs: Date.UTC(2030, 0, 2, 13),
              endMs: Date.UTC(2030, 0, 2, 14),
            };
            for (const id of members) {
              store.replace(
                { id, name: id, account: 'Work' },
                { events: id === 'team' ? [invitation] : [], full: true, cursor: null },
              );
            }
          },
          mutate(_, action, event) {
            assert.equal(action, 'respond');
            return { ...event, revision: '2' };
          },
        },
        schedule: { set() {}, cancel() {} },
        notifications: { clear() {}, raise() {} },
      });
      const page = await browser.newPage({
        viewport: { width, height },
        deviceScaleFactor,
        timezoneId: 'UTC',
      });
      await page.clock.setFixedTime(new Date('2030-01-02T10:00:00Z'));
      const errors = [];
      page.on('pageerror', (err) => errors.push(err.message));
      page.setDefaultTimeout(2500);
      await page.exposeFunction('invoke', async (name, input) => {
        if (pending && name === 'calendar_set_visibility') await pending.promise;
        return app.tools[name](input);
      });
      async function deliver() {
        await page.evaluate((feed) => {
          const notify = window.notifyChange;
          window.notifyChange = null;
          notify(feed);
        }, app.tools.view_changes());
        await page.waitForFunction(() => Boolean(window.notifyChange));
      }
      // App windows allow scripts but do not grant native form submission.
      await page.route('https://calendar.test/', (route) =>
        route.fulfill({
          contentType: 'text/html',
          headers: { 'Content-Security-Policy': 'sandbox ' + SANDBOX },
          body: '<!doctype html><div id="' + source.rootId + '"></div>',
        }),
      );
      await page.goto('https://calendar.test/');
      await page.addStyleTag({
        content:
          ':root{--chariox-paper:white;--chariox-ink:black;--chariox-muted:dimgray;--chariox-line:lightgray;--chariox-action-fill:black;--chariox-action-label:white;--chariox-panel:whitesmoke;--chariox-surface-selected:lightgray;--chariox-status-unread:steelblue;--chariox-danger:firebrick;--chariox-button-curve:10px;--chariox-pane-curve:16px;--chariox-ui-font:system-ui}' +
          source.style,
      });
      await page.evaluate(() => {
        window.chariox = {
          call: window.invoke,
          changes: () =>
            new Promise((resolve) => {
              window.notifyChange = resolve;
            }),
        };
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
      async function swipe(dx) {
        const before = await page.locator('#period').innerText();
        await page.locator('.dates').evaluate((area, dx) => {
          for (const [type, x] of [
            ['touchstart', 180],
            ['touchend', 180 + dx],
          ]) {
            const touch = new Touch({ identifier: 1, target: area, clientX: x, clientY: 210 });
            area.dispatchEvent(new TouchEvent(type, { touches: [touch], changedTouches: [touch] }));
          }
        }, dx);
        await page.waitForFunction(
          (previous) => document.querySelector('#period').innerText !== previous,
          before,
        );
      }
      await click('#back');
      await click('.mini');
      await page.locator('#grid.month').waitFor();
      await swipe(-120);
      await swipe(120);
      await click('.date:not(.outside)');
      await page.locator('#grid.day').waitFor();
      const expectDay = (label) =>
        page.getByRole('heading', { name: label, exact: true, level: 1 }).waitFor();
      await expectDay('Tuesday, Jan 1');
      await swipe(120);
      await expectDay('Monday, Dec 31');
      await click('#previous');
      await expectDay('Sunday, Dec 30');
      await swipe(-120);
      await expectDay('Monday, Dec 31');
      await click('#next');
      await expectDay('Tuesday, Jan 1');
      await click('#today');
      await expectDay('Wednesday, Jan 2');
      await click('#add');
      await click('#save');
      assert.ok(await page.locator('#title:invalid').isVisible());
      await page.fill('#title', 'Planning');
      await capture('sheet');
      await click('#save');
      await page.locator('.event').first().waitFor();
      const span = { startMs: 0, endMs: Date.UTC(2030, 0, 5) };
      const [original] = app.tools.calendar_events(span).events;
      await app.tools.calendar_edit({
        id: original.id,
        revision: original.revision,
        title: 'Moved by agent',
        startMs: original.startMs - 600000,
        endMs: original.endMs - 600000,
      });
      await deliver();
      await page.getByText('Moved by agent', { exact: false }).first().waitFor();
      await click('#undo');
      await page.getByText('Planning', { exact: false }).first().waitFor();
      assert.equal(app.tools.calendar_events(span).events[0].startMs, original.startMs);
      await click('.event');
      await click('#edit');
      await page.fill('#title', 'Next steps');
      await page.press('#title', 'Enter');
      await page.getByText('Next steps', { exact: false }).first().waitFor();
      await capture('day');
      await click('[data-mode=week]');
      await page.locator('#grid.week').waitFor();
      assert.equal(await page.locator('#grid .date').count(), 7);
      assert.equal(await page.locator('#grid .slot').count(), 168);
      assert.equal(await page.locator('#grid .event').count(), 1);
      await capture('week');
      await click('#next');
      await page.locator('#grid .date[aria-pressed=true][aria-label="Wednesday, Jan 9"]').waitFor();
      await click('#previous');
      await page.locator('#grid .date[aria-pressed=true][aria-label="Wednesday, Jan 2"]').waitFor();
      await click('#grid .slots:nth-child(2) .slot:nth-child(9)');
      assert.equal(await page.inputValue('#start'), '2029-12-31T08:00');
      await click('#cancel');
      await click('#grid .date[aria-current]');
      await page.locator('#grid.day').waitFor();
      assert.equal(await page.locator('#grid .date').count(), 7);
      assert.equal(await page.locator('#grid .slot').count(), 24);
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
      await click('#calendars');
      await click('#sync');
      const hideAll = page.getByRole('button', { name: 'Hide all Work' });
      const showAll = page.getByRole('button', { name: 'Show all Work' });
      await hideAll.waitFor();
      await app.tools.calendar_set_visibility({ calendarIds: members, visible: false });
      members.push('travel');
      await app.tools.calendar_sync();
      await deliver();
      const checks = () => page.locator('#choices input').evaluateAll((boxes) => boxes.map((b) => b.checked));
      assert.deepEqual(await checks(), [true, false, false, true]);
      await showAll.click();
      await hideAll.waitFor();
      assert.deepEqual(await checks(), [true, true, true, true]);
      pending = Promise.withResolvers();
      await hideAll.click();
      await app.tools.calendar_sync();
      await deliver();
      assert.ok(await hideAll.isDisabled());
      pending.resolve();
      pending = null;
      await page.getByRole('button', { name: 'Show all Work' }).waitFor();
      await capture('calendars');
      await click('#done');
      assert.deepEqual(
        app.tools
          .calendar_list()
          .calendars.filter((c) => c.hidden)
          .map((c) => c.id),
        ['team', 'project', 'travel'],
      );
      await click('#calendars');
      await page.getByRole('button', { name: 'Show all Work' }).click();
      await page.getByRole('button', { name: 'Hide all Work' }).waitFor();
      await click('#done');
      await click('#inbox');
      await page.locator('#choices .event').waitFor();
      await app.tools.calendar_set_visibility({ calendarIds: ['project'], visible: false });
      await deliver();
      assert.equal(await page.locator('#choices input').count(), 0);
      await click('#choices .event');
      await page.getByText('Organizer · host@example.org').waitFor();
      await capture('invitation');
      await click('[data-response=accepted]');
      await page.locator('#detail').waitFor({ state: 'hidden' });
      await click('#inbox');
      await page.getByText('No invitations').waitFor();
      assert.deepEqual(errors, []);
      await page.close();
      await app.lifecycle.shutdown();
    }
});

test('all-day dates stay on the selected day east and west of UTC', { skip: !stage }, async (t) => {
  const browser = await chromium.launch({
    executablePath: process.env.CHROME_BIN || '/usr/bin/google-chrome',
    args: ['--no-sandbox'],
  });
  t.after(() => browser.close());
  const html = readFileSync(stage + '/ui/index.html', 'utf8');
  const source = JSON.parse(Buffer.from(html.slice(SOURCE_PREFIX.length, -SOURCE_SUFFIX.length), 'base64'));
  for (const timezoneId of ['America/Los_Angeles', 'Pacific/Auckland']) {
    const page = await browser.newPage({ timezoneId, viewport: { width: 1280, height: 800 } });
    await page.clock.setFixedTime(new Date('2030-01-01T10:00:00Z'));
    const app = createCalendar({
      file: ':memory:',
      schedule: { set() {}, cancel() {} },
      notifications: { clear() {}, raise() {} },
    });
    const ranges = [];
    await page.exposeFunction('invoke', (name, input) => {
      if (name === 'calendar_events') ranges.push(input);
      return app.tools[name](input);
    });
    await page.setContent('<div id="' + source.rootId + '"></div>');
    await page.addStyleTag({ content: source.style });
    await page.evaluate(() => {
      window.chariox = { call: window.invoke };
    });
    await page.addScriptTag({ content: source.script });
    await page.locator('.date[aria-current]').click();
    await page.locator('#grid.day').waitFor();
    assert.ok(ranges.at(-1).startMs <= Date.UTC(2030, 0, 1));
    assert.ok(ranges.at(-1).endMs >= Date.UTC(2030, 0, 9));
    await page.click('#add');
    await page.fill('#title', 'Day off');
    await page.check('#allDay');
    await fillWhen(page, 'start', '2030-01-01');
    await fillWhen(page, 'end', '2030-01-02');
    await page.click('#save');
    await page.locator('#undo').waitFor({ timeout: 2000 });
    assert.match(await page.locator('#period').innerText(), /Jan 1$/);
    await page.locator('#grid .all-day .event').waitFor();
    await page.click('[data-mode=month]');
    await page.locator('#grid.month').waitFor();
    assert.deepEqual(await page.locator('.date:has-text("Day off") b').allTextContents(), ['1']);
    await app.lifecycle.shutdown();
    await page.close();
  }
});

test(
  'Day and Week skip the missing hour and preserve the second occurrence on edit',
  { skip: !stage },
  async (t) => {
    const browser = await chromium.launch({
      executablePath: process.env.CHROME_BIN || '/usr/bin/google-chrome',
      args: ['--no-sandbox'],
    });
    t.after(() => browser.close());
    const html = readFileSync(stage + '/ui/index.html', 'utf8');
    const source = JSON.parse(Buffer.from(html.slice(SOURCE_PREFIX.length, -SOURCE_SUFFIX.length), 'base64'));
    for (const date of ['2026-03-08', '2026-11-01']) {
      const fall = date.endsWith('11-01');
      const page = await browser.newPage({
        timezoneId: 'America/New_York',
        locale: 'en-US',
        viewport: { width: 360, height: 760 },
      });
      page.setDefaultTimeout(2500);
      await page.clock.setFixedTime(new Date(date + 'T12:00Z'));
      const app = createCalendar({
        file: ':memory:',
        schedule: { set() {}, cancel() {} },
        notifications: { clear() {}, raise() {} },
      });
      t.after(() => app.lifecycle.shutdown());
      await page.exposeFunction('invoke', (name, input) => app.tools[name](input));
      await page.setContent('<div id="' + source.rootId + '"></div>');
      await page.addStyleTag({ content: source.style });
      await page.evaluate(() => {
        window.chariox = { call: window.invoke };
      });
      await page.addScriptTag({ content: source.script });
      await page.locator('.date[aria-current]').click();
      for (const mode of ['day', 'week']) {
        if (mode === 'week') await page.click('[data-mode=week]');
        const column = page.locator('#grid.' + mode + ' .slots').last();
        await column.waitFor();
        assert.equal(await column.locator('.slot:enabled').count(), fall ? 25 : 23);
        if (fall) {
          const repeated = column.locator('.slot[aria-label*="01:00"]');
          assert.equal(await repeated.count(), 2);
          assert.notEqual(
            await repeated.first().getAttribute('aria-label'),
            await repeated.last().getAttribute('aria-label'),
          );
          await repeated.last().click();
          assert.equal(await page.inputValue('#start'), date + 'T01:00');
          assert.equal(await page.inputValue('#end'), date + 'T02:00');
          if (mode === 'day') await page.click('#cancel');
        } else {
          assert.equal(await column.locator('.slot:enabled[aria-label*="02:00"]').count(), 0);
        }
      }
      if (fall) {
        await page.fill('#title', 'Late hour');
        await fillWhen(page, 'start', date + 'T01:15');
        await page.click('#save');
        await page.click('#grid .event');
        await page.click('#edit');
        await page.fill('#title', 'Updated');
        await page.click('#save');
        await page.locator('#editor').waitFor({ state: 'hidden' });
        const [saved] = app.tools.calendar_events({
          startMs: Date.parse(date + 'T00:00Z'),
          endMs: Date.parse(date + 'T12:00Z'),
        }).events;
        assert.equal(saved.title, 'Updated');
        assert.equal(saved.startMs, Date.parse(date + 'T01:15-05:00'));
        assert.equal(saved.endMs, Date.parse(date + 'T02:15-05:00'));
      }
      await page.close();
    }
  },
);

test('lost response warns in packaged view and retries without duplicate', { skip: !stage }, async (t) => {
  const browser = await chromium.launch({
    executablePath: process.env.CHROME_BIN || '/usr/bin/google-chrome',
    args: ['--no-sandbox'],
  });
  t.after(() => browser.close());
  const html = readFileSync(stage + '/ui/index.html', 'utf8');
  const source = JSON.parse(Buffer.from(html.slice(SOURCE_PREFIX.length, -SOURCE_SUFFIX.length), 'base64'));
  const items = new Map();
  const writes = [];
  let loss = false;
  const remote = remoteCalendars(
    async () => [{ account: 'Work', bindingId: 'work', authKind: 'oauth2', host: 'www.googleapis.com' }],
    async (_, url, { method, body }) => {
      const json = (value) => ({ text: JSON.stringify(value) });
      if (url.endsWith('calendarList'))
        return json({ items: [{ id: 'one', summary: 'Work', accessRole: 'owner' }] });
      if (method === 'GET') return json({ items: [...items.values()], nextSyncToken: 'cursor' });
      const data = JSON.parse(body);
      const id = data.id || String(writes.length);
      writes.push(method);
      items.set(id, { ...data, id, etag: 'v' + writes.length });
      if (loss) {
        loss = false;
        throw Error('Response lost');
      }
      return json(items.get(id));
    },
  );
  const app = createCalendar({
    file: ':memory:',
    now: () => Date.UTC(2030, 0, 2, 10),
    remote,
    schedule: { set() {}, cancel() {} },
    notifications: { clear() {}, raise() {} },
  });
  t.after(() => app.lifecycle.shutdown());
  await app.tools.calendar_sync();
  const remoteCal = app.tools.calendar_list().calendars.find((c) => c.account === 'Work');
  const page = await browser.newPage({
    viewport: { width: 360, height: 760 },
    deviceScaleFactor: 2,
    timezoneId: 'UTC',
  });
  await page.clock.setFixedTime(new Date('2030-01-02T10:00:00Z'));
  page.setDefaultTimeout(2500);
  await page.exposeFunction('invoke', (name, input) => app.tools[name](input));
  await page.route('https://calendar.test/', (route) =>
    route.fulfill({
      contentType: 'text/html',
      headers: { 'Content-Security-Policy': 'sandbox ' + SANDBOX },
      body: '<!doctype html><div id="' + source.rootId + '"></div>',
    }),
  );
  await page.goto('https://calendar.test/');
  await page.addStyleTag({ content: source.style });
  await page.evaluate(() => {
    window.chariox = {
      call: window.invoke,
      changes: () =>
        new Promise((resolve) => {
          window.notifyChange = resolve;
        }),
    };
  });
  await page.addScriptTag({ content: source.script });
  await page.waitForFunction(() => Boolean(window.notifyChange));
  await page.click('#add');
  await page.selectOption('#calendar', remoteCal.id);
  await page.fill('#title', 'Standup');
  loss = true;
  await page.click('#save');
  await page.locator('#editor [role=alert]').getByText('Sync Calendars', { exact: false }).waitFor();
  await page.evaluate((feed) => {
    const notify = window.notifyChange;
    window.notifyChange = null;
    notify(feed);
  }, app.tools.view_changes());
  await page.locator('#status').getByText('A change is unconfirmed. Sync Calendars before retrying.').waitFor();
  await page.click('#save');
  await page.locator('#editor').waitFor({ state: 'hidden' });
  assert.equal(writes.length, 1);
  assert.equal(items.size, 1);
  assert.equal(await page.locator('#status').innerText(), '');
  assert.equal(await page.locator('#agenda .event', { hasText: 'Standup' }).count(), 1);
  await page.close();
});

test('navigating past one year loads remote events on demand and survives Sync', { skip: !stage }, async (t) => {
  const browser = await chromium.launch({
    executablePath: process.env.CHROME_BIN || '/usr/bin/google-chrome',
    args: ['--no-sandbox'],
  });
  t.after(() => browser.close());
  const html = readFileSync(stage + '/ui/index.html', 'utf8');
  const source = JSON.parse(Buffer.from(html.slice(SOURCE_PREFIX.length, -SOURCE_SUFFIX.length), 'base64'));
  const fixedNow = Date.UTC(2030, 0, 2, 10);
  const items = new Map([
    [
      'far1',
      {
        id: 'far1',
        '@odata.etag': 'v1',
        subject: 'Summer 2031 Summit',
        start: { dateTime: '2031-07-15T14:00:00.000Z' },
        end: { dateTime: '2031-07-15T15:00:00.000Z' },
        isOrganizer: true,
      },
    ],
  ]);
  let epoch = 1;
  const remote = remoteCalendars(
    async () => [{ account: 'Work', bindingId: 'ms', authKind: 'oauth2', host: 'graph.microsoft.com' }],
    async (_, url, { method = 'GET', body } = {}) => {
      const u = new URL(url);
      if (method === 'GET' && u.pathname.endsWith('/calendars')) {
        return {
          text: JSON.stringify({
            value: [{ id: 'sec', name: 'Secondary', canEdit: true, isDefaultCalendar: false }],
          }),
        };
      }
      if (method === 'GET') {
        const s = Date.parse(u.searchParams.get('startDateTime'));
        const e = Date.parse(u.searchParams.get('endDateTime'));
        const value = [...items.values()].filter(
          (it) => Date.parse(it.start.dateTime) < e && Date.parse(it.end.dateTime) > s,
        );
        return { text: JSON.stringify({ value }) };
      }
      epoch++;
      const data = JSON.parse(body);
      const saved = { ...data, id: 'created-' + epoch, '@odata.etag': 'v' + epoch, isOrganizer: true };
      items.set(saved.id, saved);
      return { text: JSON.stringify(saved) };
    },
    () => fixedNow,
  );
  const app = createCalendar({
    file: ':memory:',
    now: () => fixedNow,
    remote,
    schedule: { set() {}, cancel() {} },
    notifications: { clear() {}, raise() {} },
  });
  t.after(() => app.lifecycle.shutdown());
  await app.tools.calendar_sync();
  const secCal = app.tools.calendar_list().calendars.find((c) => c.account === 'Work');

  const page = await browser.newPage({
    viewport: { width: 1280, height: 800 },
    timezoneId: 'UTC',
  });
  await page.clock.setFixedTime(new Date(fixedNow));
  page.setDefaultTimeout(2500);
  await page.exposeFunction('invoke', (name, input) => app.tools[name](input));
  await page.route('https://calendar.test/', (route) =>
    route.fulfill({
      contentType: 'text/html',
      headers: { 'Content-Security-Policy': 'sandbox ' + SANDBOX },
      body: '<!doctype html><div id="' + source.rootId + '"></div>',
    }),
  );
  await page.goto('https://calendar.test/');
  await page.addStyleTag({ content: source.style });
  await page.evaluate(() => {
    window.chariox = { call: window.invoke };
  });
  await page.addScriptTag({ content: source.script });
  await page.locator('#grid.month').waitFor();
  // Navigate to Year -> 2031 -> July (18 months ahead)
  await page.click('#back');
  await page.locator('#grid.year').waitFor();
  await page.click('#next');
  await page.getByRole('heading', { name: '2031', exact: true }).waitFor();
  await page.locator('.mini', { hasText: 'July' }).click();
  await page.locator('#grid.month').waitFor();
  await page.getByText('Summer 2031 Summit', { exact: false }).first().waitFor();
  // Click July 15 to select in Month view, then again to drill into Day view, and create another event on the secondary calendar
  const july15 = page.locator('.date:not(.outside)', { hasText: 'Summer 2031 Summit' });
  await july15.click();
  await page.locator('.date[aria-pressed="true"]', { hasText: 'Summer 2031 Summit' }).click();
  await page.locator('#grid.day').waitFor();
  await page.click('#add');
  await page.selectOption('#calendar', secCal.id);
  await page.fill('#title', 'Booked Far Ahead');
  await page.click('#save');
  await page.locator('#editor').waitFor({ state: 'hidden' });
  await page.getByText('Booked Far Ahead', { exact: false }).first().waitFor();
  await page.click('#calendars');
  await page.click('#sync');
  await page.locator('#sync:enabled').waitFor();
  await page.click('#done');
  await page.getByText('Summer 2031 Summit', { exact: false }).first().waitFor();
  await page.getByText('Booked Far Ahead', { exact: false }).first().waitFor();
  await page.close();
});

test('packaged view supports Search navigation, Day/Week current-time line, and Inbox count badge', { skip: !stage }, async (t) => {
  const browser = await chromium.launch({
    executablePath: process.env.CHROME_BIN || '/usr/bin/google-chrome',
    args: ['--no-sandbox'],
  });
  t.after(() => browser.close());
  const html = readFileSync(stage + '/ui/index.html', 'utf8');
  const source = JSON.parse(Buffer.from(html.slice(SOURCE_PREFIX.length, -SOURCE_SUFFIX.length), 'base64'));
  const fixedNow = Date.UTC(2030, 0, 2, 10, 30);
  const remote = {
    async sync(store) {
      store.replace(
        { id: 'work', account: 'Work', name: 'Work', readOnly: false },
        {
          full: true,
          cursor: 'c1',
          events: [
            {
              id: 'inv-1',
              calendarId: 'work',
              remoteId: 'inv-1',
              revision: 'v1',
              title: 'Design Review Invite',
              startMs: Date.UTC(2030, 0, 15, 14, 0),
              endMs: Date.UTC(2030, 0, 15, 15, 0),
              location: 'Room 4B',
              notes: '',
              guests: ['lead@example.org'],
              organizer: 'lead@example.org',
              invited: true,
              response: 'needsAction',
              reminderMinutes: -1,
            },
          ],
        },
      );
    },
  };
  const app = createCalendar({
    file: ':memory:',
    now: () => fixedNow,
    remote,
    schedule: { set() {}, cancel() {} },
    notifications: { clear() {}, raise() {} },
  });
  t.after(() => app.lifecycle.shutdown());
  await app.tools.calendar_sync();
  await app.tools.calendar_create({
    calendarId: 'local',
    title: 'Annual Eye Exam',
    location: 'Optometry Center',
    startMs: Date.UTC(2030, 2, 18, 9, 0),
    endMs: Date.UTC(2030, 2, 18, 10, 0),
  });

  const page = await browser.newPage({
    timezoneId: 'UTC',
    locale: 'en-US',
    viewport: { width: 360, height: 760 },
  });
  await page.clock.setFixedTime(new Date(fixedNow));
  page.setDefaultTimeout(2500);
  await page.exposeFunction('invoke', (name, input) => app.tools[name](input));
  await page.route('https://calendar.test/', (route) =>
    route.fulfill({
      contentType: 'text/html',
      headers: { 'Content-Security-Policy': 'sandbox ' + SANDBOX },
      body: '<!doctype html><div id="' + source.rootId + '"></div>',
    }),
  );
  await page.goto('https://calendar.test/');
  await page.addStyleTag({ content: source.style });
  await page.evaluate(() => {
    window.chariox = { call: window.invoke };
  });
  await page.addScriptTag({ content: source.script });
  await page.locator('#grid.month').waitFor();

  // Inbox badge shows 1 pending invitation
  assert.equal(await page.locator('#inboxCount').innerText(), '1');
  assert.equal(await page.locator('#inboxCount').isVisible(), true);

  // Day view on Today renders current-time indicator line and fits 360px with Undo visible
  await page.locator('.date[aria-current]').click();
  await page.locator('#grid.day').waitFor();
  await page.locator('#grid.day .now-line').waitFor();
  await page.locator('#undo').waitFor({ state: 'visible' });
  const overflow = await page.evaluate(() => document.documentElement.scrollWidth - window.innerWidth);
  assert.equal(overflow, 0);

  // Search finds March event by location and jumps to its day + opens detail sheet
  await page.click('#search');
  await page.fill('#searchInput', 'Optometry');
  await page.locator('#searchResults .event', { hasText: 'Annual Eye Exam' }).click();
  await page.locator('#detail').waitFor({ state: 'visible' });
  assert.match(await page.locator('#summary').innerText(), /Annual Eye Exam/);
  assert.match(await page.locator('#period').innerText(), /Mar 18/);
  await page.close();
});

test('packaged view color-codes calendars and supports desktop keyboard shortcuts', { skip: !stage }, async (t) => {
  const browser = await chromium.launch({
    executablePath: process.env.CHROME_BIN || '/usr/bin/google-chrome',
    args: ['--no-sandbox'],
  });
  t.after(() => browser.close());
  const html = readFileSync(stage + '/ui/index.html', 'utf8');
  const source = JSON.parse(Buffer.from(html.slice(SOURCE_PREFIX.length, -SOURCE_SUFFIX.length), 'base64'));
  const fixedNow = Date.UTC(2030, 0, 2, 10, 0);
  const remote = {
    async sync(store) {
      store.replace(
        { id: 'work', account: 'Work', name: 'Work', readOnly: false },
        {
          full: true,
          cursor: 'c1',
          events: [
            {
              id: 'work-1',
              calendarId: 'work',
              remoteId: 'work-1',
              revision: 'v1',
              title: 'Work Standup',
              startMs: Date.UTC(2030, 0, 2, 11, 0),
              endMs: Date.UTC(2030, 0, 2, 11, 30),
              location: '',
              notes: '',
              guests: [],
              reminderMinutes: -1,
            },
          ],
        },
      );
    },
  };
  const app = createCalendar({
    file: ':memory:',
    now: () => fixedNow,
    remote,
    schedule: { set() {}, cancel() {} },
    notifications: { clear() {}, raise() {} },
  });
  t.after(() => app.lifecycle.shutdown());
  await app.tools.calendar_sync();
  await app.tools.calendar_create({
    calendarId: 'local',
    title: 'Personal Errand',
    startMs: Date.UTC(2030, 0, 2, 13, 0),
    endMs: Date.UTC(2030, 0, 2, 14, 0),
  });

  const page = await browser.newPage({
    timezoneId: 'UTC',
    locale: 'en-US',
    viewport: { width: 1280, height: 800 },
  });
  await page.clock.setFixedTime(new Date(fixedNow));
  page.setDefaultTimeout(2500);
  await page.exposeFunction('invoke', (name, input) => app.tools[name](input));
  await page.route('https://calendar.test/', (route) =>
    route.fulfill({
      contentType: 'text/html',
      headers: { 'Content-Security-Policy': 'sandbox ' + SANDBOX },
      body: '<!doctype html><div id="' + source.rootId + '"></div>',
    }),
  );
  await page.goto('https://calendar.test/');
  await page.addStyleTag({ content: source.style });
  await page.evaluate(() => {
    window.chariox = { call: window.invoke };
  });
  await page.addScriptTag({ content: source.script });
  await page.locator('#grid.month').waitFor();

  // Distinct calendar colors on Personal vs Work events in Agenda
  const personalColor = await page
    .locator('#agenda .event', { hasText: 'Personal Errand' })
    .evaluate((el) => getComputedStyle(el).borderLeftColor);
  const workColor = await page
    .locator('#agenda .event', { hasText: 'Work Standup' })
    .evaluate((el) => getComputedStyle(el).borderLeftColor);
  assert.notEqual(personalColor, workColor);

  // Calendar swatches appear in the Calendars drawer
  await page.click('#calendars');
  assert.equal(await page.locator('#choices .swatch').count(), 2);
  await page.click('#done');

  // Keyboard shortcuts: 4 -> Day, 3 -> Week, ArrowRight -> next week, t -> Today, / -> Search
  await page.keyboard.press('4');
  await page.locator('#grid.day').waitFor();
  await page.keyboard.press('3');
  await page.locator('#grid.week').waitFor();
  await page.keyboard.press('ArrowRight');
  await page.keyboard.press('t');
  await page.keyboard.press('2');
  await page.locator('#grid.month').waitFor();
  await page.keyboard.press('/');
  await page.locator('#searchDialog').waitFor({ state: 'visible' });
  await page.keyboard.type('Standup');
  await page.locator('#searchResults .event', { hasText: 'Work Standup' }).waitFor();
  await page.click('#searchClose');

  // Keyboard 'n' opens New Event editor; typing 't' in title does NOT trigger Today shortcut
  await page.keyboard.press('n');
  await page.locator('#editor').waitFor({ state: 'visible' });
  await page.keyboard.type('Tea');
  assert.equal(await page.inputValue('#title'), 'Tea');
  await page.click('#cancel');

  // Ctrl+Z triggers Undo when visible
  await page.locator('#undo').waitFor({ state: 'visible' });
  await page.keyboard.press('Control+z');
  await page.locator('#undo').waitFor({ state: 'hidden' });
  assert.equal(await page.locator('#agenda .event', { hasText: 'Personal Errand' }).count(), 0);
  await page.close();
});

test('editor preserves event duration when moving Start, detail sheet renders safe URLs/alerts/travel, and later recurring occurrence hides Edit', { skip: !stage }, async (t) => {
  const browser = await chromium.launch({
    executablePath: process.env.CHROME_BIN || '/usr/bin/google-chrome',
    args: ['--no-sandbox'],
  });
  t.after(() => browser.close());
  const html = readFileSync(stage + '/ui/index.html', 'utf8');
  const source = JSON.parse(Buffer.from(html.slice(SOURCE_PREFIX.length, -SOURCE_SUFFIX.length), 'base64'));
  const fixedNow = Date.UTC(2030, 0, 2, 8, 0);
  const remote = {
    async sync(store) {
      store.replace(
        { id: 'dav', account: 'DAV', name: 'DAV', readOnly: false },
        {
          full: true,
          cursor: 'c1',
          events: [
            {
              id: 'dav-series#20300103',
              calendarId: 'dav',
              remoteId: 'dav-series',
              seriesId: 'dav-series',
              revision: 'v1',
              title: 'Remote Recurring',
              startMs: Date.UTC(2030, 0, 3, 10, 0),
              endMs: Date.UTC(2030, 0, 3, 11, 0),
              location: '',
              notes: '',
              guests: [],
              readOnly: true,
              reminderMinutes: -1,
            },
          ],
        },
      );
    },
  };
  const app = createCalendar({
    file: ':memory:',
    now: () => fixedNow,
    remote,
    schedule: { set() {}, cancel() {} },
    notifications: { clear() {}, raise() {} },
  });
  t.after(() => app.lifecycle.shutdown());
  await app.tools.calendar_sync();

  // 1. Event with travel time, two alerts, free status, and https URL
  await app.tools.calendar_create({
    calendarId: 'local',
    title: 'Client Sync',
    startMs: Date.UTC(2030, 0, 2, 9, 0),
    endMs: Date.UTC(2030, 0, 2, 9, 45),
    travelMinutes: 30,
    reminderMinutes: 15,
    secondReminderMinutes: 60,
    free: true,
    url: 'https://meet.example.org/sync',
  });
  // 2. Local weekly recurring series (two occurrences: Jan 2 and Jan 9)
  await app.tools.calendar_create({
    calendarId: 'local',
    title: 'Weekly Checkin',
    startMs: Date.UTC(2030, 0, 2, 11, 0),
    endMs: Date.UTC(2030, 0, 2, 12, 0),
    repeat: 'WEEKLY',
    until: '2030-01-09',
    url: 'javascript:alert(1)',
  });

  const page = await browser.newPage({
    timezoneId: 'UTC',
    locale: 'en-US',
    viewport: { width: 1280, height: 800 },
  });
  await page.clock.setFixedTime(new Date(fixedNow));
  page.setDefaultTimeout(2500);
  await page.exposeFunction('invoke', (name, input) => app.tools[name](input));
  await page.route('https://calendar.test/', (route) =>
    route.fulfill({
      contentType: 'text/html',
      headers: { 'Content-Security-Policy': 'sandbox ' + SANDBOX },
      body: '<!doctype html><div id="' + source.rootId + '"></div>',
    }),
  );
  await page.goto('https://calendar.test/');
  await page.addStyleTag({ content: source.style });
  await page.evaluate(() => {
    window.chariox = { call: window.invoke };
  });
  await page.addScriptTag({ content: source.script });
  await page.locator('#grid.month').waitFor();

  // Detail sheet shows travel time, alerts, Free, and plain selectable URL (no blocked anchor inside allow-scripts sandbox)
  await page.locator('#agenda .event', { hasText: 'Client Sync' }).click();
  await page.locator('#detail').waitFor({ state: 'visible' });
  const summaryText = await page.locator('#summary').innerText();
  assert.match(summaryText, /30 min travel/);
  assert.match(summaryText, /15 minutes before/);
  assert.match(summaryText, /1 hour before/);
  assert.match(summaryText, /Free/);
  assert.match(summaryText, /https:\/\/meet\.example\.org\/sync/);
  assert.equal(await page.locator('#summary a').count(), 0);

  // Edit Client Sync (45 min): changing Start from 09:00 to 14:00 auto-shifts End to 14:45
  await page.click('#edit');
  await page.locator('#editor').waitFor({ state: 'visible' });
  await fillWhen(page, 'start', '2030-01-02T14:00');
  assert.equal(await page.inputValue('#end'), '2030-01-02T14:45');
  await page.click('#save');
  await page.locator('#editor').waitFor({ state: 'hidden' });
  const [moved] = app.tools.calendar_events({
    startMs: Date.UTC(2030, 0, 2, 13, 0),
    endMs: Date.UTC(2030, 0, 2, 16, 0),
  }).events;
  assert.equal(moved.startMs, Date.UTC(2030, 0, 2, 14, 0));
  assert.equal(moved.endMs, Date.UTC(2030, 0, 2, 14, 45));

  // New timed draft: moving Start earlier (09:00-10:00 -> 08:00) preserves 1-hour duration (-> 09:00)
  await page.click('#add');
  await page.fill('#title', 'Early Standup');
  await fillWhen(page, 'start', '2030-01-10T09:00');
  await fillWhen(page, 'end', '2030-01-10T10:00');
  await fillWhen(page, 'start', '2030-01-10T08:00');
  assert.equal(await page.inputValue('#end'), '2030-01-10T09:00');

  // All-day draft duration preservation: moving earlier AND later preserves 2-day span
  await page.check('#allDay');
  await fillWhen(page, 'start', '2030-01-10');
  await fillWhen(page, 'end', '2030-01-12');
  await fillWhen(page, 'start', '2030-01-08');
  assert.equal(await page.inputValue('#end'), '2030-01-10');
  await fillWhen(page, 'start', '2030-01-13');
  assert.equal(await page.inputValue('#end'), '2030-01-15');
  await page.click('#cancel');

  // Second occurrence of local Weekly Checkin (Jan 9) allows Edit (this event only vs future events)
  await page.locator('.date:not(.outside)', { hasText: /^9/ }).click();
  await page.locator('.date[aria-pressed="true"]', { hasText: /^9/ }).click();
  await page.locator('#grid.day').waitFor();
  await page.locator('#grid .event', { hasText: 'Weekly Checkin' }).click();
  await page.locator('#detail').waitFor({ state: 'visible' });
  assert.equal(await page.locator('#edit').isVisible(), true);
  assert.doesNotMatch(await page.locator('#summary').innerText(), /Edit the first event to change this series/);
  assert.equal(await page.locator('#summary a').count(), 0);
  await page.click('#close');

  // Remote read-only recurring occurrence shows ONLY source-calendar guidance (not local-series guidance)
  await page.click('#back');
  await page.locator('#grid.month').waitFor();
  await page.getByRole('button', { name: 'Thursday, Jan 3', exact: true }).click();
  await page.locator('.date[aria-pressed="true"][aria-label="Thursday, Jan 3"]').click();
  await page.locator('#grid.day').waitFor();
  await page.locator('#grid .event', { hasText: 'Remote Recurring' }).click();
  await page.locator('#detail').waitFor({ state: 'visible' });
  const remoteSummary = await page.locator('#summary').innerText();
  assert.equal(await page.locator('#edit').isHidden(), true);
  assert.match(remoteSummary, /Change this recurring event in its source calendar/);
  assert.doesNotMatch(remoteSummary, /Edit the first event to change this series/);
  await page.click('#close');
  await page.close();
});

test('Week view renders multi-day all-day span bars, side-by-side timed overlaps with gutters, and quick Month/Year toggle at 360x780 and 1280x800 DPR 1/2', { skip: !stage }, async (t) => {
  const browser = await chromium.launch({
    executablePath: process.env.CHROME_BIN || '/usr/bin/google-chrome',
    args: ['--no-sandbox'],
  });
  t.after(() => browser.close());
  const html = readFileSync(stage + '/ui/index.html', 'utf8');
  const source = JSON.parse(Buffer.from(html.slice(SOURCE_PREFIX.length, -SOURCE_SUFFIX.length), 'base64'));
  // 2030-01-02 is Wednesday; week is Mon Dec 31 2029 .. Sun Jan 6 2030
  const fixedNow = Date.UTC(2030, 0, 2, 9, 0);
  const app = createCalendar({
    file: ':memory:',
    now: () => fixedNow,
    schedule: { set() {}, cancel() {} },
    notifications: { clear() {}, raise() {} },
  });
  t.after(() => app.lifecycle.shutdown());

  // Multi-day all-day events: 3-day Conference (Mon-Wed) + overlapping 2-day Offsite (Tue-Wed) + Thu-Fri Sprint
  await app.tools.calendar_create({
    calendarId: 'local',
    title: 'Winter Conference',
    allDay: true,
    startMs: Date.UTC(2029, 11, 31),
    endMs: Date.UTC(2030, 0, 3),
  });
  await app.tools.calendar_create({
    calendarId: 'local',
    title: 'Design Offsite',
    allDay: true,
    startMs: Date.UTC(2030, 0, 1),
    endMs: Date.UTC(2030, 0, 3),
  });
  await app.tools.calendar_create({
    calendarId: 'local',
    title: 'Release Sprint',
    allDay: true,
    startMs: Date.UTC(2030, 0, 3),
    endMs: Date.UTC(2030, 0, 5),
  });
  // Overlapping timed events on Wednesday Jan 2 (10:00-11:30 & 10:30-12:00)
  await app.tools.calendar_create({
    calendarId: 'local',
    title: 'Overlap Alpha',
    startMs: Date.UTC(2030, 0, 2, 10, 0),
    endMs: Date.UTC(2030, 0, 2, 11, 30),
  });
  await app.tools.calendar_create({
    calendarId: 'local',
    title: 'Overlap Beta',
    startMs: Date.UTC(2030, 0, 2, 10, 30),
    endMs: Date.UTC(2030, 0, 2, 12, 0),
  });

  for (const [width, height, deviceScaleFactor] of [
    [360, 780, 1],
    [360, 780, 2],
    [1280, 800, 1],
    [1280, 800, 2],
  ]) {
    const context = await browser.newContext({
      timezoneId: 'UTC',
      locale: 'en-US',
      viewport: { width, height },
      deviceScaleFactor,
    });
    const page = await context.newPage();
    await page.clock.setFixedTime(new Date(fixedNow));
    page.setDefaultTimeout(2500);
    await page.exposeFunction('invoke', (name, input) => app.tools[name](input));
    await page.route('https://calendar.test/', (route) =>
      route.fulfill({
        contentType: 'text/html',
        headers: { 'Content-Security-Policy': 'sandbox ' + SANDBOX },
        body: '<!doctype html><div id="' + source.rootId + '"></div>',
      }),
    );
    await page.goto('https://calendar.test/');
    await page.addStyleTag({ content: source.style });
    await page.evaluate(() => {
      window.chariox = { call: window.invoke };
    });
    await page.addScriptTag({ content: source.script });
    await page.locator('#grid.month').waitFor();

    // Quick Month <-> Year toggle via clicking #period
    await page.click('#period');
    await page.locator('#grid.year').waitFor();
    await page.click('#period');
    await page.locator('#grid.month').waitFor();

    // Switch to Week view: each multi-day all-day event renders once as a span bar
    await page.click('[data-mode=week]');
    await page.locator('#grid.week').waitFor();
    assert.equal(await page.locator('.all-day .event', { hasText: 'Winter Conference' }).count(), 1);
    assert.equal(await page.locator('.all-day .event', { hasText: 'Winter Conference' }).getAttribute('data-span'), '3');
    assert.equal(await page.locator('.all-day .event', { hasText: 'Design Offsite' }).count(), 1);
    assert.equal(await page.locator('.all-day .event', { hasText: 'Design Offsite' }).getAttribute('data-span'), '2');
    assert.equal(await page.locator('.all-day .event', { hasText: 'Release Sprint' }).count(), 1);
    assert.equal(await page.locator('.all-day .event', { hasText: 'Release Sprint' }).getAttribute('data-span'), '2');

    // Overlapping timed events render side-by-side without horizontal collision
    const alphaBox = await page.locator('.slots .event', { hasText: 'Overlap Alpha' }).boundingBox();
    const betaBox = await page.locator('.slots .event', { hasText: 'Overlap Beta' }).boundingBox();
    assert.ok(alphaBox && betaBox);
    assert.ok(alphaBox.x + alphaBox.width <= betaBox.x + 1, 'overlapping columns must not overlap horizontally');
    // Zero horizontal document overflow
    const overflow = await page.evaluate(() => document.documentElement.scrollWidth - window.innerWidth);
    assert.equal(overflow, 0);
    await context.close();
  }
});

test('Year view highlights selected month, Agenda jumps to date with empty-state CTA, and dialogs restore focus at 360x780 and 1280x800 DPR 1/2', { skip: !stage }, async (t) => {
  const browser = await chromium.launch({
    executablePath: process.env.CHROME_BIN || '/usr/bin/google-chrome',
    args: ['--no-sandbox'],
  });
  t.after(() => browser.close());
  const html = readFileSync(stage + '/ui/index.html', 'utf8');
  const source = JSON.parse(Buffer.from(html.slice(SOURCE_PREFIX.length, -SOURCE_SUFFIX.length), 'base64'));
  const fixedNow = Date.UTC(2030, 0, 2, 9, 0);
  const app = createCalendar({
    file: ':memory:',
    now: () => fixedNow,
    schedule: { set() {}, cancel() {} },
    notifications: { clear() {}, raise() {} },
  });
  t.after(() => app.lifecycle.shutdown());

  // Leave Jan 2 empty (triggers empty-state CTA in Agenda), put an event on Jan 5
  await app.tools.calendar_create({
    calendarId: 'local',
    title: 'Weekend Brunch',
    startMs: Date.UTC(2030, 0, 5, 11, 0),
    endMs: Date.UTC(2030, 0, 5, 12, 30),
  });

  for (const [width, height, deviceScaleFactor] of [
    [360, 780, 1],
    [360, 780, 2],
    [1280, 800, 1],
    [1280, 800, 2],
  ]) {
    const context = await browser.newContext({
      timezoneId: 'UTC',
      locale: 'en-US',
      viewport: { width, height },
      deviceScaleFactor,
    });
    const page = await context.newPage();
    await page.clock.setFixedTime(new Date(fixedNow));
    page.setDefaultTimeout(2500);
    await page.exposeFunction('invoke', (name, input) => app.tools[name](input));
    await page.route('https://calendar.test/', (route) =>
      route.fulfill({
        contentType: 'text/html',
        headers: { 'Content-Security-Policy': 'sandbox ' + SANDBOX },
        body: '<!doctype html><div id="' + source.rootId + '"></div>',
      }),
    );
    await page.goto('https://calendar.test/');
    await page.addStyleTag({ content: source.style });
    await page.evaluate(() => {
      window.chariox = { call: window.invoke };
    });
    await page.addScriptTag({ content: source.script });
    await page.locator('#grid.month').waitFor();

    // Agenda empty state for Jan 2 offers quick New Event button
    await page.locator('#agenda .empty-add').click();
    await page.locator('#editor').waitFor({ state: 'visible' });
    await page.click('#cancel');
    await page.locator('#editor').waitFor({ state: 'hidden' });

    // Clicking Jan 5 heading button in Agenda jumps directly to Jan 5 Day timeline
    await page.locator('#agenda .agenda-day', { hasText: /Jan 5/ }).click();
    await page.locator('#grid.day').waitFor();
    assert.match(await page.locator('#period').innerText(), /Jan 5/);
    await page.locator('#grid.day .event', { hasText: 'Weekend Brunch' }).waitFor();

    // Year view marks January as the selected month (aria-pressed="true") and jumps cleanly to March
    await page.click('#period');
    await page.locator('#grid.year').waitFor();
    assert.equal(
      await page.locator('#grid.year .mini[aria-pressed="true"] strong').innerText(),
      'January',
    );
    await page.locator('#grid.year .mini[aria-label="March 2030"]').click();
    await page.locator('#grid.month').waitFor();
    assert.match(await page.locator('#period').innerText(), /March 2030/);

    // Opening and closing Search restores focus to #search
    await page.click('#search');
    await page.locator('#searchDialog').waitFor({ state: 'visible' });
    await page.click('#searchClose');
    await page.locator('#searchDialog').waitFor({ state: 'hidden' });
    assert.equal(await page.evaluate(() => document.activeElement?.id), 'search');

    // Zero horizontal document overflow
    const overflow = await page.evaluate(() => document.documentElement.scrollWidth - window.innerWidth);
    assert.equal(overflow, 0);
    await context.close();
  }
});

test('a short timed entry shows its title and time on one line, never half a line', { skip: !stage }, async (t) => {
  const browser = await chromium.launch({
    executablePath: process.env.CHROME_BIN || '/usr/bin/google-chrome',
    args: ['--no-sandbox'],
  });
  t.after(() => browser.close());
  const html = readFileSync(stage + '/ui/index.html', 'utf8');
  const source = JSON.parse(Buffer.from(html.slice(SOURCE_PREFIX.length, -SOURCE_SUFFIX.length), 'base64'));
  const fixedNow = Date.UTC(2030, 0, 2, 9, 0);
  const app = createCalendar({
    file: ':memory:',
    now: () => fixedNow,
    schedule: { set() {}, cancel() {} },
    notifications: { clear() {}, raise() {} },
  });
  t.after(() => app.lifecycle.shutdown());
  const lengths = [10, 25, 30, 35, 40, 45, 50, 60, 90];
  for (const [index, length] of lengths.entries()) {
    const startMs = Date.UTC(2030, 0, 2, 2 + index * 2);
    await app.tools.calendar_create({ calendarId: 'local', title: 'Entry ' + length, startMs, endMs: startMs + length * 60000 });
  }
  for (const [width, height] of [
    [390, 844],
    [1440, 900],
  ]) {
    const page = await browser.newPage({ timezoneId: 'UTC', locale: 'en-US', viewport: { width, height } });
    await page.clock.setFixedTime(new Date(fixedNow));
    page.setDefaultTimeout(2500);
    await page.exposeFunction('invoke', (name, input) => app.tools[name](input));
    await page.route('https://calendar.test/', (route) =>
      route.fulfill({ contentType: 'text/html', body: '<!doctype html><meta name=viewport content="width=device-width"><div id="' + source.rootId + '"></div>' }),
    );
    await page.goto('https://calendar.test/');
    await page.addStyleTag({ content: source.style });
    await page.evaluate(() => {
      window.chariox = { call: window.invoke };
    });
    await page.addScriptTag({ content: source.script });
    await page.locator('#grid.month').waitFor();
    await page.click(width < 700 ? '.date[aria-current]' : '[data-mode=day]');
    await page.locator('#grid.day .slots .event').first().waitFor();
    const entries = await page.locator('#grid.day .slots .event').evaluateAll((rows) =>
      rows.map((row) => {
        const range = document.createRange();
        range.selectNodeContents(row.firstChild);
        const box = row.getBoundingClientRect();
        const title = range.getBoundingClientRect();
        range.selectNodeContents(row.querySelector('small'));
        const time = range.getBoundingClientRect();
        return {
          name: row.firstChild.textContent,
          titleFits: title.top >= box.top - 1 && title.bottom <= box.bottom + 1,
          timeFits: time.height > 0 && time.top >= box.top - 1 && time.bottom <= box.bottom + 1 && time.right <= box.right,
          oneLine: Math.abs(time.bottom - title.bottom) <= 3,
        };
      }),
    );
    const expected = lengths.map((length) => ({
      name: 'Entry ' + length,
      titleFits: true,
      timeFits: true,
      oneLine: length < 45,
    }));
    assert.deepEqual(entries, expected, width + ' wide');
    // The narrow columns of the week keep the title alone.
    await page.click('[data-mode=week]');
    await page.locator('#grid.week .slots .event').first().waitFor();
    assert.equal(await page.locator('#grid.week .slots .event small:visible').count(), 0, width + ' wide, week');
    await page.close();
  }
});

test('Row 2225: initial load failure shows what happened with Try again and recovers on click', { skip: !stage }, async (t) => {
  const browser = await chromium.launch({
    executablePath: process.env.CHROME_BIN || '/usr/bin/google-chrome',
    args: ['--no-sandbox'],
  });
  t.after(() => browser.close());
  const html = readFileSync(stage + '/ui/index.html', 'utf8');
  const source = JSON.parse(Buffer.from(html.slice(SOURCE_PREFIX.length, -SOURCE_SUFFIX.length), 'base64'));
  const app = createCalendar({
    file: ':memory:',
    now: () => Date.UTC(2030, 0, 2, 10, 0),
    schedule: { set() {}, cancel() {} },
    notifications: { clear() {}, raise() {} },
  });
  t.after(() => app.lifecycle.shutdown());
  let failBoot = true;
  const page = await browser.newPage({ timezoneId: 'UTC', locale: 'en-US', viewport: { width: 1280, height: 800 } });
  page.setDefaultTimeout(2500);
  await page.exposeFunction('invoke', (name, input) => {
    if (failBoot) {
      throw new Error('Not enough free memory to start the App right now. Close another App or try again.');
    }
    return app.tools[name](input);
  });
  await page.route('https://calendar.test/', (route) =>
    route.fulfill({
      contentType: 'text/html',
      headers: { 'Content-Security-Policy': 'sandbox ' + SANDBOX },
      body: '<!doctype html><div id="' + source.rootId + '"></div>',
    }),
  );
  await page.goto('https://calendar.test/');
  await page.addStyleTag({ content: source.style });
  await page.evaluate(() => {
    window.chariox = { call: window.invoke };
  });
  await page.addScriptTag({ content: source.script });

  await page.locator('#status').getByText('Not enough free memory to start the App right now.').waitFor();
  await page.locator('#retry').waitFor({ state: 'visible' });
  // Clicking a view button while still unloaded must keep Try again visible.
  await page.click('[data-mode=week]');
  await page.locator('#retry').waitFor({ state: 'visible' });
  failBoot = false;
  await page.locator('#retry').click();
  await page.locator('#grid.week').waitFor();
  await page.locator('#retry').waitFor({ state: 'hidden' });
  assert.equal(await page.locator('#status').innerText(), '');
  await page.close();
});

test('row 2517: phone shows all 5 view tabs with zero overflow, CalDAV editor exposes rich fields, and Add account starts standalone OAuth', { skip: !stage }, async (t) => {
  const browser = await chromium.launch({
    executablePath: process.env.CHROME_BIN || '/usr/bin/google-chrome',
    args: ['--no-sandbox'],
  });
  t.after(() => browser.close());
  const html = readFileSync(stage + '/ui/index.html', 'utf8');
  const source = JSON.parse(Buffer.from(html.slice(SOURCE_PREFIX.length, -SOURCE_SUFFIX.length), 'base64'));
  const fixedNow = Date.UTC(2030, 0, 2, 9, 0);
  const oauthCalls = [];
  let oauthPolls = 0;
  let syncCalls = 0;
  const app = createCalendar({
    file: ':memory:',
    now: () => fixedNow,
    remote: {
      sync(store) {
        syncCalls += 1;
        store.replace(
          { id: 'dav-work', name: 'Work DAV', account: 'work-dav', authKind: 'secret' },
          { events: [], full: true, cursor: null },
        );
        store.replace(
          { id: 'google-main', name: 'Google Main', account: 'work-google', authKind: 'oauth2' },
          { events: [], full: true, cursor: null },
        );
      },
      mutate(_cal, _action, event) {
        return { ...event, id: event.id || 'dav-ev-1', revision: 'v1' };
      },
    },
    schedule: { set() {}, cancel() {} },
    notifications: { clear() {}, raise() {} },
  });
  t.after(() => app.lifecycle.shutdown());
  await app.tools.calendar_sync();

  for (const [width, height] of [
    [360, 760],
    [390, 844],
  ]) {
    const context = await browser.newContext({
      timezoneId: 'UTC',
      locale: 'en-US',
      viewport: { width, height },
    });
    const page = await context.newPage();
    await page.clock.setFixedTime(new Date(fixedNow));
    page.setDefaultTimeout(3000);
    await page.exposeFunction('invoke', async (name, input) => {
      if (name === 'chariox.oauth.start') {
        oauthCalls.push({ method: name, input });
        return { flow_id: 'flow-2517', status: 'pending' };
      }
      if (name === 'chariox.oauth.status') {
        oauthPolls += 1;
        return { flow_id: 'flow-2517', status: 'completed', binding_status: 'bound' };
      }
      if (name === 'chariox.oauth.cancel') {
        oauthCalls.push({ method: name, input });
        return { ok: true };
      }
      return app.tools[name](input);
    });
    await page.route('https://calendar.test/', (route) =>
      route.fulfill({
        contentType: 'text/html',
        headers: { 'Content-Security-Policy': 'sandbox ' + SANDBOX },
        body: '<!doctype html><div id="' + source.rootId + '"></div>',
      }),
    );
    await page.goto('https://calendar.test/');
    await page.addStyleTag({ content: source.style });
    await page.evaluate(() => {
      window.chariox = { call: window.invoke };
    });
    await page.addScriptTag({ content: source.script });
    await page.locator('#grid.month').waitFor();

    // 1. All 5 view buttons (Year, Month, Week, Day, List) are visible & clickable with zero horizontal overflow.
    for (const mode of ['year', 'month', 'week', 'day', 'list']) {
      const btn = page.locator(`nav [data-mode="${mode}"]`);
      assert.ok(await btn.isVisible(), `${mode} tab must be visible at ${width}px`);
      await btn.click();
      await page.locator(`#grid.${mode}`).waitFor();
      const overflow = await page.evaluate(() => document.documentElement.scrollWidth - window.innerWidth);
      assert.equal(overflow, 0, `zero horizontal overflow in ${mode} at ${width}px`);
    }

    // 2. Event editor exposes repeat, travel, second alert, and URL for CalDAV (and hides them for Google REST).
    await page.click('#add');
    await page.locator('#editor').waitFor({ state: 'visible' });
    await page.selectOption('#calendar', 'dav-work');
    for (const id of ['repeat', 'travel', 'second', 'url']) {
      assert.ok(await page.locator(`#${id}`).isVisible(), `#${id} must be visible for CalDAV`);
    }
    await page.selectOption('#calendar', 'google-main');
    for (const id of ['repeat', 'travel', 'second', 'url']) {
      assert.ok(await page.locator(`#${id}`).isHidden(), `#${id} must stay hidden for OAuth REST`);
    }
    await page.click('#cancel');
    await page.locator('#editor').waitFor({ state: 'hidden' });

    // 3. Standalone Add account dialog in Calendars panel starts Google OAuth and syncs on completion.
    if (width === 390) {
      const syncsBefore = syncCalls;
      await page.click('#calendars');
      await page.locator('#addAccount').waitFor({ state: 'visible' });
      await page.click('#addAccount');
      await page.locator('#connectDialog').waitFor({ state: 'visible' });
      await page.fill('#connectEmail', 'alice@example.com');
      await page.click('#connectSubmit');
      await page.locator('#connectDialog').waitFor({ state: 'hidden', timeout: 5000 });
      assert.ok(oauthCalls.some((c) => c.method === 'chariox.oauth.start' && c.input.sign_in === 'google'));
      assert.ok(oauthPolls >= 1);
      assert.ok(syncCalls > syncsBefore, 'completed standalone OAuth must trigger calendar_sync');
    }
    await context.close();
  }
});

test('row 1447: Month view selects a tapped day in place for the split agenda, drills into Day on second tap, and shows +N more over 2 events', { skip: !stage }, async (t) => {
  const browser = await chromium.launch({
    executablePath: process.env.CHROME_BIN || '/usr/bin/google-chrome',
    args: ['--no-sandbox'],
  });
  t.after(() => browser.close());
  const html = readFileSync(stage + '/ui/index.html', 'utf8');
  const source = JSON.parse(Buffer.from(html.slice(SOURCE_PREFIX.length, -SOURCE_SUFFIX.length), 'base64'));
  const fixedNow = '2030-01-02T10:00:00Z';
  const app = createCalendar({
    file: ':memory:',
    now: () => Date.parse(fixedNow),
    schedule: { set() {}, cancel() {} },
    notifications: { clear() {}, raise() {} },
  });
  t.after(() => app.lifecycle.shutdown());
  const at = (iso) => Date.parse(iso);
  app.tools.calendar_create({
    calendarId: 'local',
    title: 'Today Coffee',
    startMs: at('2030-01-02T09:00:00Z'),
    endMs: at('2030-01-02T10:00:00Z'),
    timeZone: 'UTC',
  });
  for (const [index, title] of ['First', 'Second', 'Third', 'Fourth'].entries()) {
    const startHour = String(8 + index).padStart(2, '0');
    const endHour = String(9 + index).padStart(2, '0');
    app.tools.calendar_create({
      calendarId: 'local',
      title,
      startMs: at(`2030-01-15T${startHour}:00:00Z`),
      endMs: at(`2030-01-15T${endHour}:00:00Z`),
      timeZone: 'UTC',
    });
  }

  for (const [width, height] of [
    [1280, 800],
    [390, 844],
  ]) {
    const context = await browser.newContext({
      timezoneId: 'UTC',
      locale: 'en-US',
      viewport: { width, height },
    });
    const page = await context.newPage();
    await page.clock.setFixedTime(new Date(fixedNow));
    page.setDefaultTimeout(3000);
    await page.exposeFunction('invoke', (name, input) => app.tools[name](input));
    await page.route('https://calendar.test/', (route) =>
      route.fulfill({
        contentType: 'text/html',
        headers: { 'Content-Security-Policy': 'sandbox ' + SANDBOX },
        body: '<!doctype html><div id="' + source.rootId + '"></div>',
      }),
    );
    await page.goto('https://calendar.test/');
    await page.addStyleTag({ content: source.style });
    await page.evaluate(() => {
      window.chariox = { call: window.invoke };
    });
    await page.addScriptTag({ content: source.script });
    await page.locator('#grid.month').waitFor();

    const jan15 = page.locator('#grid.month .date:not(.outside)', { hasText: /^15/ });
    const more = jan15.locator('.more');
    assert.equal(await more.textContent(), '+2 more');
    if (width > 720) assert.ok(await more.isVisible(), 'desktop Month cell shows +2 more overflow count');
    else assert.ok(await more.isHidden(), 'phone Month cell keeps compact dot without +N text');

    // First tap selects Jan 15 in place inside Month view and updates the split agenda.
    await jan15.click();
    await page.locator('#grid.month .date[aria-pressed="true"]', { hasText: /^15/ }).waitFor();
    await page.locator('#agenda .event', { hasText: 'Fourth' }).waitFor();

    // Second tap on the already-selected day drills into Day view.
    await page.locator('#grid.month .date[aria-pressed="true"]', { hasText: /^15/ }).click();
    await page.locator('#grid.day').waitFor();
    await page.getByRole('heading', { name: 'Tuesday, Jan 15', exact: true, level: 1 }).waitFor();
    await context.close();
  }
});

test('row 1447: tapping an empty time in Day and Week creates at :00 or :30, and tapping the empty All-day strip creates an all-day event', { skip: !stage }, async (t) => {
  const browser = await chromium.launch({
    executablePath: process.env.CHROME_BIN || '/usr/bin/google-chrome',
    args: ['--no-sandbox'],
  });
  t.after(() => browser.close());
  const html = readFileSync(stage + '/ui/index.html', 'utf8');
  const source = JSON.parse(Buffer.from(html.slice(SOURCE_PREFIX.length, -SOURCE_SUFFIX.length), 'base64'));
  const fixedNow = '2030-01-02T09:00:00Z';
  const app = createCalendar({
    file: ':memory:',
    now: () => Date.parse(fixedNow),
    schedule: { set() {}, cancel() {} },
    notifications: { clear() {}, raise() {} },
  });
  t.after(() => app.lifecycle.shutdown());
  const context = await browser.newContext({
    timezoneId: 'UTC',
    locale: 'en-US',
    viewport: { width: 390, height: 844 },
  });
  t.after(() => context.close());
  const page = await context.newPage();
  await page.clock.setFixedTime(new Date(fixedNow));
  page.setDefaultTimeout(3000);
  await page.exposeFunction('invoke', (name, input) => app.tools[name](input));
  await page.route('https://calendar.test/', (route) =>
    route.fulfill({
      contentType: 'text/html',
      headers: { 'Content-Security-Policy': 'sandbox ' + SANDBOX },
      body: '<!doctype html><div id="' + source.rootId + '"></div>',
    }),
  );
  await page.goto('https://calendar.test/');
  await page.addStyleTag({ content: source.style });
  await page.evaluate(() => {
    window.chariox = { call: window.invoke };
  });
  await page.addScriptTag({ content: source.script });
  await page.locator('#grid.month').waitFor();

  for (const mode of ['day', 'week']) {
    await page.click(`[data-mode="${mode}"]`);
    await page.locator(`#grid.${mode}`).waitFor();

    // Tapping the upper half of 10:00 opens at 10:00-11:00; lower half opens at 10:30-11:30.
    const slot10 = page.locator(`#grid.${mode} .slot[aria-label*="Jan 2"][aria-label*="10:00"]`);
    await slot10.scrollIntoViewIfNeeded();
    const box = await slot10.boundingBox();
    await slot10.click({ position: { x: Math.max(4, box.width / 2), y: Math.round(box.height * 0.25) } });
    await page.locator('#editor[open]').waitFor();
    assert.equal(await page.inputValue('#start'), '2030-01-02T10:00', `${mode} upper half starts at :00`);
    assert.equal(await page.inputValue('#end'), '2030-01-02T11:00');
    await page.click('#cancel');
    await page.locator('#editor').waitFor({ state: 'hidden' });

    await slot10.click({ position: { x: Math.max(4, box.width / 2), y: Math.round(box.height * 0.75) } });
    await page.locator('#editor[open]').waitFor();
    assert.equal(await page.inputValue('#start'), '2030-01-02T10:30', `${mode} lower half starts at :30`);
    assert.equal(await page.inputValue('#end'), '2030-01-02T11:30');
    await page.click('#cancel');
    await page.locator('#editor').waitFor({ state: 'hidden' });

    // Even with zero all-day events, the All-day strip stays tappable and opens an All-day editor for that day.
    const allDaySlot = page.locator(`#grid.${mode} .all-day-slot[aria-label*="Jan 2"]`);
    await allDaySlot.waitFor({ state: 'visible' });
    await allDaySlot.click();
    await page.locator('#editor[open]').waitFor();
    assert.equal(await page.isChecked('#allDay'), true, `${mode} All-day strip opens editor with All-day checked`);
    assert.equal(await page.inputValue('#start'), '2030-01-02');
    assert.equal(await page.inputValue('#end'), '2030-01-03');
    await page.click('#cancel');
    await page.locator('#editor').waitFor({ state: 'hidden' });
  }
});

test('row 1447: Search shows status while typing, empty result, date-grouped results jumping back to the day, and List spans 90 days; repeating editor offers this-only vs future scope', { skip: !stage }, async (t) => {
  const browser = await chromium.launch({
    executablePath: process.env.CHROME_BIN || '/usr/bin/google-chrome',
    args: ['--no-sandbox'],
  });
  t.after(() => browser.close());
  const html = readFileSync(stage + '/ui/index.html', 'utf8');
  const source = JSON.parse(Buffer.from(html.slice(SOURCE_PREFIX.length, -SOURCE_SUFFIX.length), 'base64'));
  const fixedNow = '2030-01-02T09:00:00Z';
  const app = createCalendar({
    file: ':memory:',
    now: () => Date.parse(fixedNow),
    schedule: { set() {}, cancel() {} },
    notifications: { clear() {}, raise() {} },
  });
  t.after(() => app.lifecycle.shutdown());
  app.tools.calendar_create({
    calendarId: 'local',
    title: 'Spring Review',
    startMs: Date.parse('2030-03-01T14:00:00Z'),
    endMs: Date.parse('2030-03-01T15:00:00Z'),
    timeZone: 'UTC',
  });
  app.tools.calendar_create({
    calendarId: 'local',
    title: 'Weekly Standup',
    startMs: Date.parse('2030-01-02T10:00:00Z'),
    endMs: Date.parse('2030-01-02T10:30:00Z'),
    repeat: 'WEEKLY',
    until: '2030-01-23',
    timeZone: 'UTC',
  });

  const context = await browser.newContext({
    timezoneId: 'UTC',
    locale: 'en-US',
    viewport: { width: 390, height: 844 },
  });
  t.after(() => context.close());
  const page = await context.newPage();
  await page.clock.setFixedTime(new Date(fixedNow));
  page.setDefaultTimeout(3000);
  let holdSearch = null;
  await page.exposeFunction('invoke', async (name, input) => {
    if (name === 'calendar_search' && input.query === 'spring') {
      await new Promise((resolve) => { holdSearch = resolve; });
    }
    return app.tools[name](input);
  });
  await page.route('https://calendar.test/', (route) =>
    route.fulfill({
      contentType: 'text/html',
      headers: { 'Content-Security-Policy': 'sandbox ' + SANDBOX },
      body: '<!doctype html><div id="' + source.rootId + '"></div>',
    }),
  );
  await page.goto('https://calendar.test/');
  await page.addStyleTag({ content: source.style });
  await page.evaluate(() => {
    window.chariox = { call: window.invoke };
  });
  await page.addScriptTag({ content: source.script });
  await page.locator('#grid.month').waitFor();

  // 1. List view shows events up to 90 days ahead (including March 1, 58 days out).
  await page.click('[data-mode="list"]');
  await page.locator('#grid.list').waitFor();
  await page.locator('#grid.list .event', { hasText: 'Spring Review' }).waitFor();

  // 2. Search shows "Searching…" while in flight, groups results by date heading, jumps back to the day, and reports empty result.
  await page.click('#search');
  await page.locator('#searchDialog[open]').waitFor();
  await page.fill('#searchInput', 'spring');
  await page.locator('#searchStatus', { hasText: 'Searching…' }).waitFor();
  holdSearch();
  await page.locator('#searchResults h2 .agenda-day', { hasText: /Mar 1/ }).waitFor();
  await page.locator('#searchResults .event', { hasText: 'Spring Review' }).click();
  await page.locator('#detail[open]').waitFor();
  await page.click('#close');
  await page.locator('#grid.day').waitFor();
  await page.getByRole('heading', { name: 'Friday, Mar 1', exact: true, level: 1 }).waitFor();

  await page.click('#search');
  await page.fill('#searchInput', 'zzz-nonexistent');
  await page.locator('#searchStatus', { hasText: 'No matching events' }).waitFor();
  await page.click('#searchClose');

  // 3. Repeating event: opening 2nd occurrence (Jan 9) offers Edit and lets the user choose "This event only".
  await page.click('#today');
  await page.click('[data-mode="month"]');
  await page.locator('#grid.month').waitFor();
  await page.locator('.date:not(.outside)', { hasText: /^9/ }).click();
  await page.locator('.date[aria-pressed="true"]', { hasText: /^9/ }).click();
  await page.locator('#grid.day').waitFor();
  await page.locator('#grid.day .event', { hasText: 'Weekly Standup' }).click();
  await page.locator('#detail[open]').waitFor();
  await page.locator('#edit').waitFor({ state: 'visible' });
  await page.click('#edit');
  await page.locator('#editor[open]').waitFor();
  await page.fill('#title', 'One-off Standup');
  await page.click('#save');
  await page.locator('#repeatScope').waitFor({ state: 'visible' });
  await page.click('#scopeThis');
  await page.locator('#editor').waitFor({ state: 'hidden' });
  await page.locator('#grid.day .event', { hasText: 'One-off Standup' }).waitFor();
  // Jan 16 still has original "Weekly Standup".
  const eventsJan = app.tools.calendar_events({
    startMs: Date.parse('2030-01-01T00:00:00Z'),
    endMs: Date.parse('2030-01-25T00:00:00Z'),
  }).events;
  assert.deepEqual(
    eventsJan.map((e) => e.title),
    ['Weekly Standup', 'One-off Standup', 'Weekly Standup', 'Weekly Standup'],
  );
});

test('row 1447: Month view clearly marks today with an iOS-style circular badge both with and without shell theme tokens', async (t) => {
  const fixedNow = '2026-12-28T10:00:00Z';
  const app = createCalendar({
    file: ':memory:',
    now: () => Date.parse(fixedNow),
    schedule: { set() {}, cancel() {} },
    notifications: { clear() {}, raise() {} },
  });
  t.after(() => app.lifecycle.shutdown());
  const uiDir = new URL('../ui/', import.meta.url);
  const stagedSource = stage
    ? (() => {
        const html = readFileSync(stage + '/ui/index.html', 'utf8');
        return JSON.parse(Buffer.from(html.slice(SOURCE_PREFIX.length, -SOURCE_SUFFIX.length), 'base64'));
      })()
    : null;
  const browser = await chromium.launch({
    executablePath: process.env.CHROME_BIN || '/usr/bin/google-chrome',
    args: ['--no-sandbox', '--disable-dev-shm-usage'],
  });
  t.after(() => browser.close());

  for (const withTokens of [false, true]) {
    const context = await browser.newContext({ timezoneId: 'UTC', locale: 'en-US', viewport: { width: 1280, height: 800 } });
    const page = await context.newPage();
    await page.clock.setFixedTime(new Date(fixedNow));
    page.setDefaultTimeout(3000);
    await page.exposeFunction('invoke', async (name, input) => app.tools[name](input));
    const themeCss = withTokens
      ? ':root{--chariox-paper:white;--chariox-ink:black;--chariox-muted:dimgray;--chariox-line:lightgray;--chariox-action-fill:black;--chariox-action-label:white;--chariox-panel:whitesmoke;--chariox-surface-selected:lightgray;--chariox-status-unread:steelblue;--chariox-danger:firebrick;--chariox-button-curve:10px;--chariox-pane-curve:16px;--chariox-ui-font:system-ui}'
      : '';
    if (stagedSource) {
      await page.route('https://calendar.test/', (route) =>
        route.fulfill({
          contentType: 'text/html',
          headers: { 'Content-Security-Policy': 'sandbox ' + SANDBOX },
          body: '<!doctype html><div id="' + stagedSource.rootId + '"></div>',
        }),
      );
      await page.goto('https://calendar.test/');
      await page.addStyleTag({ content: themeCss + stagedSource.style });
      await page.evaluate(() => {
        window.chariox = { call: window.invoke };
      });
      await page.addScriptTag({ content: stagedSource.script });
    } else {
      await page.route('https://calendar.test/**', (route) => {
        const pathname = new URL(route.request().url()).pathname;
        const file = pathname === '/' ? 'index.html' : pathname.slice(1);
        const contentType = file.endsWith('.css')
          ? 'text/css; charset=utf-8'
          : file.endsWith('.mjs')
            ? 'text/javascript; charset=utf-8'
            : 'text/html; charset=utf-8';
        return route.fulfill({ contentType, body: readFileSync(new URL(file, uiDir), 'utf8') });
      });
      await page.addInitScript(() => {
        window.chariox = { call: (...args) => window.invoke(...args) };
      });
      await page.goto('https://calendar.test/');
      if (themeCss) await page.addStyleTag({ content: themeCss });
    }
    await page.locator('#grid.month').waitFor();

    // 1. Initial load selects today (Dec 28): today's badge must be a visible filled circle distinct from ordinary days.
    const initial = await page.evaluate(() => {
      const todayBadge = document.querySelector('.date[aria-current="date"] b');
      const otherBadge = document.querySelector('.date:not([aria-current]):not(.outside) b');
      const ts = getComputedStyle(todayBadge);
      const os = getComputedStyle(otherBadge);
      return {
        todayBg: ts.backgroundColor,
        todayColor: ts.color,
        todayRadius: parseFloat(ts.borderTopLeftRadius),
        todayWeight: parseInt(ts.fontWeight, 10),
        otherBg: os.backgroundColor,
        otherColor: os.color,
      };
    });
    assert.notEqual(
      initial.todayBg,
      'rgba(0, 0, 0, 0)',
      `today badge must have a visible filled background (withTokens=${withTokens})`,
    );
    assert.notEqual(initial.todayBg, initial.otherBg, `today must stand out from ordinary days (withTokens=${withTokens})`);
    assert.ok(initial.todayRadius >= 16, `today badge must be circular (>=16px radius), got ${initial.todayRadius} (withTokens=${withTokens})`);
    assert.ok(initial.todayWeight >= 600, `today badge must be bold, got ${initial.todayWeight} (withTokens=${withTokens})`);

    // 2. Selecting another day (Dec 15) keeps today visibly marked with accent colour/ring and distinct from both selected and ordinary days.
    await page.locator('.date:not(.outside)', { hasText: /^15$/ }).click();
    const afterSelect = await page.evaluate(() => {
      const todayBadge = document.querySelector('.date[aria-current="date"] b');
      const selectedBadge = document.querySelector('.date[aria-pressed="true"] b');
      const otherBadge = document.querySelector('.date:not([aria-current]):not([aria-pressed="true"]):not(.outside) b');
      const ts = getComputedStyle(todayBadge);
      const ss = getComputedStyle(selectedBadge);
      const os = getComputedStyle(otherBadge);
      return {
        todayColor: ts.color,
        todayShadow: ts.boxShadow,
        todayRadius: parseFloat(ts.borderTopLeftRadius),
        todayWeight: parseInt(ts.fontWeight, 10),
        selectedBg: ss.backgroundColor,
        otherColor: os.color,
      };
    });
    assert.notEqual(afterSelect.todayColor, afterSelect.otherColor, `unselected today must keep distinct accent colour (withTokens=${withTokens})`);
    assert.notEqual(afterSelect.todayShadow, 'none', `unselected today must keep a visible circular ring (withTokens=${withTokens})`);
    assert.ok(afterSelect.todayRadius >= 16, `unselected today ring must be circular (withTokens=${withTokens})`);
    assert.notEqual(afterSelect.selectedBg, 'rgba(0, 0, 0, 0)', `selected other day must have a visible badge fill (withTokens=${withTokens})`);
    if (withTokens) {
      assert.notEqual(
        initial.todayBg,
        afterSelect.selectedBg,
        'selected today fill (--chariox-status-unread) must be distinct from another selected day (--chariox-action-fill)',
      );
    }
    await context.close();
  }
});

test('row 1447: Month view fits 5 and 6 weeks without cutoff, switches to dots at small heights, and editor uses 24-hour time', async (t) => {
  const fixedNow = '2026-12-29T09:20:00Z';
  const app = createCalendar({
    file: ':memory:',
    now: () => Date.parse(fixedNow),
    schedule: { set() {}, cancel() {} },
    notifications: { clear() {}, raise() {} },
  });
  t.after(() => app.lifecycle.shutdown());
  await app.tools.calendar_create({
    calendarId: 'local',
    title: 'All-Day Release',
    startMs: Date.parse('2026-12-29T00:00:00Z'),
    endMs: Date.parse('2026-12-30T00:00:00Z'),
    allDay: true,
    timeZone: 'UTC',
  });
  await app.tools.calendar_create({
    calendarId: 'local',
    title: 'Half-Hour Coffee',
    startMs: Date.parse('2026-12-29T10:30:00Z'),
    endMs: Date.parse('2026-12-29T11:30:00Z'),
    timeZone: 'UTC',
  });
  await app.tools.calendar_create({
    calendarId: 'local',
    title: 'Six-Week August Event',
    startMs: Date.parse('2026-08-31T10:00:00Z'),
    endMs: Date.parse('2026-08-31T11:00:00Z'),
    timeZone: 'UTC',
  });

  const uiDir = new URL('../ui/', import.meta.url);
  const browser = await chromium.launch({
    executablePath: process.env.CHROME_BIN || '/usr/bin/google-chrome',
    args: ['--no-sandbox', '--disable-dev-shm-usage'],
  });
  t.after(() => browser.close());

  const openCal = async (width, height) => {
    const context = await browser.newContext({ timezoneId: 'UTC', locale: 'en-US', viewport: { width, height } });
    const page = await context.newPage();
    await page.clock.setFixedTime(new Date(fixedNow));
    page.setDefaultTimeout(3000);
    await page.exposeFunction('invoke', async (name, input) => app.tools[name](input));
    await page.route('https://calendar.test/**', (route) => {
      const pathname = new URL(route.request().url()).pathname;
      const file = pathname === '/' ? 'index.html' : pathname.slice(1);
      const contentType = file.endsWith('.css')
        ? 'text/css; charset=utf-8'
        : file.endsWith('.mjs')
          ? 'text/javascript; charset=utf-8'
          : 'text/html; charset=utf-8';
      return route.fulfill({ contentType, body: readFileSync(new URL(file, uiDir), 'utf8') });
    });
    await page.addInitScript(() => {
      window.chariox = { call: (...args) => window.invoke(...args) };
    });
    await page.goto('https://calendar.test/');
    await page.locator('#grid.month').waitFor();
    return { context, page };
  };

  // 1. Desktop Calendar window inside 1440x900 (~1060x660): 5-week Dec 2026 fits completely without scroll or clipping today.
  const { context, page } = await openCal(1060, 660);
  const decMetrics = await page.evaluate(() => {
    const dates = document.querySelector('.dates');
    const cells = [...document.querySelectorAll('#grid.month .date')];
    const last = cells.at(-1).getBoundingClientRect();
    const today = document.querySelector('.date[aria-current="date"]').getBoundingClientRect();
    const datesRect = dates.getBoundingClientRect();
    return {
      cellCount: cells.length,
      scrollOverflowY: dates.scrollHeight - dates.clientHeight,
      lastBottom: last.bottom,
      todayBottom: today.bottom,
      datesBottom: datesRect.bottom,
    };
  });
  assert.equal(decMetrics.cellCount, 35, '5-week month (Dec 2026) renders 5 rows (35 cells), not 6');
  assert.ok(decMetrics.scrollOverflowY <= 1, `5-week month must not scroll (overflow=${decMetrics.scrollOverflowY})`);
  assert.ok(decMetrics.todayBottom <= decMetrics.datesBottom + 1, 'today cell in last week must not be cut at bottom');
  assert.ok(decMetrics.lastBottom <= decMetrics.datesBottom + 1, 'last week row must fit completely inside .dates');

  // 2. 6-week month (August 2026: Sat Aug 1 .. Mon Aug 31 spans 6 Mon-Sun weeks) also fits at 1060x660 without scroll or cutoff.
  for (let i = 0; i < 4; i++) await page.click('#previous');
  await page.getByRole('heading', { name: 'August 2026' }).waitFor();
  const augMetrics = await page.evaluate(() => {
    const dates = document.querySelector('.dates');
    const cells = [...document.querySelectorAll('#grid.month .date')];
    const last = cells.at(-1).getBoundingClientRect();
    const datesRect = dates.getBoundingClientRect();
    return {
      cellCount: cells.length,
      scrollOverflowY: dates.scrollHeight - dates.clientHeight,
      lastBottom: last.bottom,
      datesBottom: datesRect.bottom,
    };
  });
  assert.equal(augMetrics.cellCount, 42, '6-week month (Aug 2026) renders 6 rows (42 cells)');
  assert.ok(augMetrics.scrollOverflowY <= 1, `6-week month must not scroll at 1060x660 (overflow=${augMetrics.scrollOverflowY})`);
  assert.ok(augMetrics.lastBottom <= augMetrics.datesBottom + 1, '6th week row must fit completely inside .dates');

  // 3. Editor form displays 24-hour time inputs (never datetime-local AM/PM in en-US locale).
  await page.click('#today');
  await page.locator('.event', { hasText: 'Half-Hour Coffee' }).first().click();
  await page.click('#edit');
  await page.locator('#editor[open]').waitFor();
  const editorInfo = await page.evaluate(() => ({
    startType: document.getElementById('start')?.type,
    endType: document.getElementById('end')?.type,
    startTimeVisible: !document.getElementById('startTime')?.hidden,
    startTimeValue: document.getElementById('startTime')?.value,
    endTimeValue: document.getElementById('endTime')?.value,
    startDateValue: document.getElementById('startDate')?.value,
    startDateIso: document.getElementById('startDate')?.dataset.iso,
    hiddenStartValue: document.getElementById('start')?.value,
  }));
  assert.notEqual(editorInfo.startType, 'datetime-local', 'editor must not use browser-locale datetime-local AM/PM input');
  assert.notEqual(editorInfo.endType, 'datetime-local', 'editor must not use browser-locale datetime-local AM/PM input');
  assert.equal(editorInfo.startTimeVisible, true);
  assert.equal(editorInfo.startDateValue, '12/29/2026');
  assert.equal(editorInfo.startDateIso, '2026-12-29');
  assert.equal(editorInfo.startTimeValue, '10:30');
  assert.equal(editorInfo.endTimeValue, '11:30');
  assert.equal(editorInfo.hiddenStartValue, '2026-12-29T10:30');
  await context.close();

  // 4. Small desktop window height (1060x460): switches month event chips to compact dots and still fits without scroll.
  const small = await openCal(1060, 460);
  const dotMetrics = await small.page.evaluate(() => {
    const dates = document.querySelector('.dates');
    const chip = document.querySelector('.date span');
    const cs = chip ? getComputedStyle(chip) : null;
    return {
      scrollOverflowY: dates.scrollHeight - dates.clientHeight,
      chipFontSize: cs ? parseFloat(cs.fontSize) : null,
      chipWidth: cs ? parseFloat(cs.width) : null,
      chipHeight: cs ? parseFloat(cs.height) : null,
    };
  });
  assert.ok(dotMetrics.scrollOverflowY <= 1, `short window month must not scroll (overflow=${dotMetrics.scrollOverflowY})`);
  assert.equal(dotMetrics.chipFontSize, 0, 'short window switches month chips to dots (font-size: 0)');
  assert.ok(dotMetrics.chipWidth <= 8 && dotMetrics.chipHeight <= 8, 'short window renders compact event dots');
  await small.context.close();
});

test('row 1447: /calendar/new navigation pre-fills the chosen day on both cold open and warm open', async (t) => {
  const fixedNow = '2026-12-29T10:00:00Z';
  const app = createCalendar({
    file: ':memory:',
    now: () => Date.parse(fixedNow),
    schedule: { set() {}, cancel() {} },
    notifications: { clear() {}, raise() {} },
  });
  t.after(() => app.lifecycle.shutdown());

  const uiDir = new URL('../ui/', import.meta.url);
  const browser = await chromium.launch({
    executablePath: process.env.CHROME_BIN || '/usr/bin/google-chrome',
    args: ['--no-sandbox', '--disable-dev-shm-usage'],
  });
  t.after(() => browser.close());

  const context = await browser.newContext({ timezoneId: 'UTC', locale: 'en-US', viewport: { width: 1060, height: 660 } });
  const page = await context.newPage();
  await page.clock.setFixedTime(new Date(fixedNow));
  page.setDefaultTimeout(3000);
  const errors = [];
  page.on('pageerror', (err) => errors.push(err.message));
  await page.exposeFunction('invoke', async (name, input) => app.tools[name](input));
  await page.route('https://calendar.test/**', (route) => {
    const pathname = new URL(route.request().url()).pathname;
    const file = pathname === '/' ? 'index.html' : pathname.slice(1);
    const contentType = file.endsWith('.css')
      ? 'text/css; charset=utf-8'
      : file.endsWith('.mjs')
        ? 'text/javascript; charset=utf-8'
        : 'text/html; charset=utf-8';
    return route.fulfill({ contentType, body: readFileSync(new URL(file, uiDir), 'utf8') });
  });
  // Cold open: buffered /calendar/new navigation fires as soon as onNavigate registers (before calendars load).
  await page.addInitScript(() => {
    let listener = null;
    window.__dispatchNav = (nav) => listener?.(nav);
    window.chariox = {
      call: (...args) => window.invoke(...args),
      onNavigate: (fn) => {
        listener = fn;
        fn({ route: '/calendar/new', params: { startMs: '2026-12-15T00:00:00', create: '1' } });
      },
    };
  });
  await page.goto('https://calendar.test/');
  await page.locator('#editor[open]').waitFor();
  assert.equal(await page.inputValue('#startDate'), '12/15/2026');
  assert.equal(await page.inputValue('#endDate'), '12/15/2026');
  assert.equal(await page.locator('#startDate').getAttribute('data-iso'), '2026-12-15');
  assert.ok((await page.locator('#calendar option').count()) >= 1, 'writable calendar must be loaded on cold open');

  // Warm open while #editor is STILL open: switches day cleanly to 2026-12-22 without InvalidStateError.
  await page.evaluate(() => {
    window.__dispatchNav({ route: '/calendar/new', params: { startMs: '2026-12-22T00:00:00', create: '1' } });
  });
  await page.waitForFunction(() => document.getElementById('startDate')?.dataset.iso === '2026-12-22');
  assert.equal(await page.inputValue('#startDate'), '12/22/2026');
  assert.equal(await page.inputValue('#endDate'), '12/22/2026');
  await page.fill('#title', 'Booked from popover');
  await page.click('#save');
  await page.locator('#editor[open]').waitFor({ state: 'detached' });
  await page.getByText('Booked from popover', { exact: false }).first().waitFor();
  assert.deepEqual(errors, []);
  await context.close();
});

test('row 1447: English interface with Spain region renders English month/weekday names with Monday-first weeks and DD/MM/YYYY editor dates', async (t) => {
  const fixedNow = '2026-12-31T19:04:00Z';
  const app = createCalendar({
    file: ':memory:',
    now: () => Date.parse(fixedNow),
    schedule: { set() {}, cancel() {} },
    notifications: { clear() {}, raise() {} },
  });
  t.after(() => app.lifecycle.shutdown());

  const uiDir = new URL('../ui/', import.meta.url);
  const browser = await chromium.launch({
    executablePath: process.env.CHROME_BIN || '/usr/bin/google-chrome',
    args: ['--no-sandbox', '--disable-dev-shm-usage'],
  });
  t.after(() => browser.close());

  const context = await browser.newContext({ timezoneId: 'Europe/Madrid', locale: 'es-ES', viewport: { width: 1060, height: 660 } });
  const page = await context.newPage();
  await page.clock.setFixedTime(new Date(fixedNow));
  page.setDefaultTimeout(3000);
  const errors = [];
  page.on('pageerror', (err) => errors.push(err.message));
  await page.exposeFunction('invoke', async (name, input) => app.tools[name](input));
  await page.route('https://calendar.test/**', (route) => {
    const pathname = new URL(route.request().url()).pathname;
    const file = pathname === '/' ? 'index.html' : pathname.slice(1);
    const contentType = file.endsWith('.css')
      ? 'text/css; charset=utf-8'
      : file.endsWith('.mjs')
        ? 'text/javascript; charset=utf-8'
        : 'text/html; charset=utf-8';
    return route.fulfill({ contentType, body: readFileSync(new URL(file, uiDir), 'utf8') });
  });
  await page.addInitScript(() => {
    let listener = null;
    window.__dispatchNav = (nav) => listener?.(nav);
    window.chariox = {
      call: (...args) => window.invoke(...args),
      onNavigate: (fn) => { listener = fn; },
    };
  });
  await page.goto('https://calendar.test/');
  await page.locator('#grid.month').waitFor();

  assert.equal(await page.locator('#period').textContent(), 'December 2026');
  const weekdays = await page.locator('#grid .weekday').allTextContents();
  assert.deepEqual(weekdays, ['Mon', 'Tue', 'Wed', 'Thu', 'Fri', 'Sat', 'Sun']);

  await page.locator('.date:not(.outside)', { hasText: /^15$/ }).click();
  await page.waitForFunction(() => document.querySelector('#agenda .agenda-day')?.textContent?.includes('15'));
  const agendaHeading = await page.locator('#agenda .agenda-day').first().textContent();
  assert.equal(agendaHeading, 'Tuesday, 15 Dec');
  const fullBodyText = await page.locator('main').innerText();
  assert.doesNotMatch(fullBodyText, /diciembre|martes|jueves|lunes|dic\b/i);

  // Open new-event editor for Dec 15: shows DD/MM/YYYY (15/12/2026) beside 09:00, never MM/DD/YYYY (12/15/2026).
  await page.evaluate(() => {
    window.__dispatchNav({ route: '/calendar/new', params: { startMs: '2026-12-15T00:00:00', create: '1' } });
  });
  await page.locator('#editor[open]').waitFor();
  assert.equal(await page.inputValue('#startDate'), '15/12/2026');
  assert.equal(await page.inputValue('#endDate'), '15/12/2026');
  assert.equal(await page.inputValue('#startTime'), '09:00');
  assert.equal(await page.inputValue('#start'), '2026-12-15T09:00');

  // Typing a regional Spain date shifts the end date and saves on that day.
  await page.fill('#title', 'Madrid review');
  await page.fill('#startDate', '18/12/2026');
  await page.locator('#startDate').dispatchEvent('change');
  assert.equal(await page.inputValue('#endDate'), '18/12/2026');
  assert.equal(await page.inputValue('#start'), '2026-12-18T09:00');
  await page.click('#save');
  await page.locator('#editor[open]').waitFor({ state: 'detached' });
  await page.getByText('Madrid review', { exact: false }).first().waitFor();
  assert.equal(await page.locator('#agenda .agenda-day').first().textContent(), 'Friday, 18 Dec');
  assert.deepEqual(errors, []);
  await context.close();
});

test('row 1447: editor small month picker works on Starts, Ends, and End repeat by mouse, keyboard, and phone, supports digit-only typing, and preserves main validation', async (t) => {
  const fixedNow = '2026-12-31T19:04:00Z';
  const app = createCalendar({
    file: ':memory:',
    now: () => Date.parse(fixedNow),
    schedule: { set() {}, cancel() {} },
    notifications: { clear() {}, raise() {} },
  });
  t.after(() => app.lifecycle.shutdown());

  const uiDir = new URL('../ui/', import.meta.url);
  const browser = await chromium.launch({
    executablePath: process.env.CHROME_BIN || '/usr/bin/google-chrome',
    args: ['--no-sandbox', '--disable-dev-shm-usage'],
  });
  t.after(() => browser.close());

  const openEditorPage = async ({ locale, timezoneId, width, height, mobile = false }) => {
    const context = await browser.newContext({
      timezoneId,
      locale,
      viewport: { width, height },
      ...(mobile ? { isMobile: true, hasTouch: true } : {}),
    });
    const page = await context.newPage();
    await page.clock.setFixedTime(new Date(fixedNow));
    page.setDefaultTimeout(3000);
    const errors = [];
    page.on('pageerror', (err) => errors.push(err.message));
    await page.exposeFunction('invoke', async (name, input) => app.tools[name](input));
    await page.route('https://calendar.test/**', (route) => {
      const pathname = new URL(route.request().url()).pathname;
      const file = pathname === '/' ? 'index.html' : pathname.slice(1);
      const contentType = file.endsWith('.css')
        ? 'text/css; charset=utf-8'
        : file.endsWith('.mjs')
          ? 'text/javascript; charset=utf-8'
          : 'text/html; charset=utf-8';
      return route.fulfill({ contentType, body: readFileSync(new URL(file, uiDir), 'utf8') });
    });
    await page.addInitScript(() => {
      window.chariox = {
        call: (...args) => window.invoke(...args),
        onNavigate: (fn) => {
          fn({ route: '/calendar/new', params: { startMs: '2026-12-15T00:00:00', create: '1' } });
        },
      };
    });
    await page.goto('https://calendar.test/');
    await page.locator('#editor[open]').waitFor();
    return { context, page, errors };
  };

  // 1) Spain (es-ES) desktop: all 3 pickers, keyboard nav + Escape, digit-only typing, and main validation parity.
  {
    const { context, page, errors } = await openEditorPage({ locale: 'es-ES', timezoneId: 'Europe/Madrid', width: 1060, height: 660 });
    await page.click('[data-date-pick="startDate"]');
    await page.locator('#datePicker:not([hidden])').waitFor();
    assert.equal(await page.locator('#datePicker .dp-title').textContent(), 'December 2026');
    assert.deepEqual(await page.locator('#datePicker .dp-weekday').allTextContents(), ['Mon', 'Tue', 'Wed', 'Thu', 'Fri', 'Sat', 'Sun']);
    assert.equal(await page.locator('#datePicker [aria-current="date"]').textContent(), '31');
    assert.equal(await page.locator('#datePicker [aria-pressed="true"]').textContent(), '15');

    // Pick day 20 in Starts: shifts Ends to 20/12/2026 and closes picker.
    await page.locator('#datePicker .dp-day', { hasText: /^20$/ }).click();
    await page.locator('#datePicker[hidden]').waitFor({ state: 'attached' });
    assert.equal(await page.inputValue('#startDate'), '20/12/2026');
    assert.equal(await page.inputValue('#endDate'), '20/12/2026');

    // Pick day 21 in Ends.
    await page.click('[data-date-pick="endDate"]');
    await page.locator('#datePicker:not([hidden])').waitFor();
    await page.locator('#datePicker .dp-day', { hasText: /^21$/ }).click();
    assert.equal(await page.inputValue('#endDate'), '21/12/2026');

    // Enable Repeat -> End repeat picker works and empty End repeat blocks submit.
    await page.selectOption('#repeat', 'WEEKLY');
    await page.fill('#title', 'Validation check');
    await page.click('#save');
    assert.equal(await page.locator('#editor[open]').count(), 1, 'empty required End repeat must block submit');
    assert.equal(await page.evaluate(() => document.getElementById('until').checkValidity()), false);
    await page.click('[data-date-pick="until"]');
    await page.locator('#datePicker:not([hidden])').waitFor();
    await page.locator('#datePicker .dp-day', { hasText: /^29$/ }).click();
    assert.equal(await page.inputValue('#until'), '29/12/2026');
    await page.selectOption('#repeat', '');

    // Keyboard: ArrowDown on #startDate opens picker; ArrowRight moves focus to 21; Enter picks it; Escape closes only picker.
    await page.focus('#startDate');
    await page.keyboard.press('ArrowDown');
    await page.locator('#datePicker:not([hidden])').waitFor();
    await page.keyboard.press('ArrowRight');
    await page.keyboard.press('Enter');
    await page.locator('#datePicker[hidden]').waitFor({ state: 'attached' });
    assert.equal(await page.inputValue('#startDate'), '21/12/2026');

    await page.click('[data-date-pick="startDate"]');
    await page.locator('#datePicker:not([hidden])').waitFor();
    await page.keyboard.press('Escape');
    await page.locator('#datePicker[hidden]').waitFor({ state: 'attached' });
    assert.equal(await page.locator('#editor[open]').count(), 1, 'Escape closes only the date picker, not the editor');

    // Month-step buttons keep focus inside the picker across re-renders so repeated Enter keeps stepping and Escape closes only the picker.
    await page.click('[data-date-pick="startDate"]');
    await page.locator('#datePicker:not([hidden])').waitFor();
    await page.locator('#datePicker [aria-label="Next month"]').focus();
    await page.keyboard.press('Enter');
    assert.equal(await page.locator('#datePicker .dp-title').textContent(), 'January 2027');
    assert.equal(
      await page.evaluate(() => document.getElementById('datePicker')?.contains(document.activeElement) && document.activeElement?.getAttribute('aria-label')),
      'Next month',
      'Next month button must keep focus after stepping forward',
    );
    await page.keyboard.press('Enter');
    assert.equal(await page.locator('#datePicker .dp-title').textContent(), 'February 2027');
    await page.click('#datePicker [aria-label="Previous month"]');
    assert.equal(await page.locator('#datePicker .dp-title').textContent(), 'January 2027');
    assert.equal(
      await page.evaluate(() => document.getElementById('datePicker')?.contains(document.activeElement) && document.activeElement?.getAttribute('aria-label')),
      'Previous month',
      'Previous month button must keep focus after clicking back',
    );
    await page.keyboard.press('Escape');
    await page.locator('#datePicker[hidden]').waitFor({ state: 'attached' });
    assert.equal(await page.locator('#editor[open]').count(), 1, 'Escape after stepping months must close only the picker, not the editor');

    // Digit-only typing (iPhone numeric keyboard): 15122026 -> 15/12/2026.
    await page.fill('#startDate', '15122026');
    await page.locator('#startDate').dispatchEvent('change');
    assert.equal(await page.inputValue('#startDate'), '15/12/2026');
    assert.equal(await page.inputValue('#start'), '2026-12-15T09:00');

    // Invalid date 31/02/2026 blocks submit like main.
    await page.fill('#startDate', '31/02/2026');
    await page.locator('#startDate').dispatchEvent('change');
    assert.equal(await page.evaluate(() => document.getElementById('startDate').checkValidity()), false);
    await page.click('#save');
    assert.equal(await page.locator('#editor[open]').count(), 1, '31/02/2026 must block submit');

    // Start after End shows main's alert and stays open.
    await page.fill('#startDate', '15/12/2026');
    await page.locator('#startDate').dispatchEvent('change');
    await page.fill('#startTime', '11:00');
    await page.locator('#startTime').dispatchEvent('change');
    await page.fill('#endDate', '15/12/2026');
    await page.locator('#endDate').dispatchEvent('change');
    await page.fill('#endTime', '09:00');
    await page.locator('#endTime').dispatchEvent('change');
    await page.click('#save');
    await page.waitForFunction(() => document.querySelector('#editor [role=alert]')?.textContent?.includes('End must be after start'));
    assert.equal(await page.locator('#editor[open]').count(), 1);
    assert.deepEqual(errors, []);
    await context.close();
  }

  // 2) US (en-US) desktop: Sunday-first week in picker and 12152026 -> 12/15/2026.
  {
    const { context, page, errors } = await openEditorPage({ locale: 'en-US', timezoneId: 'America/New_York', width: 1060, height: 660 });
    await page.click('[data-date-pick="startDate"]');
    await page.locator('#datePicker:not([hidden])').waitFor();
    assert.equal(await page.locator('#datePicker .dp-title').textContent(), 'December 2026');
    assert.deepEqual(await page.locator('#datePicker .dp-weekday').allTextContents(), ['Sun', 'Mon', 'Tue', 'Wed', 'Thu', 'Fri', 'Sat']);
    await page.locator('#datePicker .dp-day', { hasText: /^18$/ }).click();
    assert.equal(await page.inputValue('#startDate'), '12/18/2026');
    await page.fill('#startDate', '12152026');
    await page.locator('#startDate').dispatchEvent('change');
    assert.equal(await page.inputValue('#startDate'), '12/15/2026');
    assert.equal(await page.inputValue('#start'), '2026-12-15T09:00');
    assert.deepEqual(errors, []);
    await context.close();
  }

  // 3) Phone 390x844 (es-ES): picker fits inside viewport with zero horizontal overflow and picks a day cleanly.
  {
    const { context, page, errors } = await openEditorPage({ locale: 'es-ES', timezoneId: 'Europe/Madrid', width: 390, height: 844, mobile: true });
    await page.click('[data-date-pick="startDate"]');
    await page.locator('#datePicker:not([hidden])').waitFor();
    const fit = await page.evaluate(() => {
      const box = document.getElementById('datePicker').getBoundingClientRect();
      return { left: box.left, right: box.right, width: box.width, innerWidth: window.innerWidth, overflowX: document.documentElement.scrollWidth - window.innerWidth };
    });
    assert.ok(fit.left >= 0 && fit.right <= fit.innerWidth + 1, `picker must fit within 390px viewport: ${JSON.stringify(fit)}`);
    assert.equal(fit.overflowX, 0);
    await page.locator('#datePicker .dp-day', { hasText: /^22$/ }).click();
    assert.equal(await page.inputValue('#startDate'), '22/12/2026');
    assert.deepEqual(errors, []);
    await context.close();
  }
});

test('row 1447: hiding End repeat (Repeat Never, calendar without repeat support, or new sheet) clears invalid End repeat validity so Save succeeds', async (t) => {
  const fixedNow = '2026-12-31T19:04:00Z';
  const app = createCalendar({
    file: ':memory:',
    now: () => Date.parse(fixedNow),
    schedule: { set() {}, cancel() {} },
    notifications: { clear() {}, raise() {} },
  });
  t.after(() => app.lifecycle.shutdown());

  const uiDir = new URL('../ui/', import.meta.url);
  const browser = await chromium.launch({
    executablePath: process.env.CHROME_BIN || '/usr/bin/google-chrome',
    args: ['--no-sandbox', '--disable-dev-shm-usage'],
  });
  t.after(() => browser.close());

  const context = await browser.newContext({
    timezoneId: 'Europe/Madrid',
    locale: 'es-ES',
    viewport: { width: 1060, height: 660 },
  });
  const page = await context.newPage();
  await page.clock.setFixedTime(new Date(fixedNow));
  page.setDefaultTimeout(3000);
  const errors = [];
  page.on('pageerror', (err) => errors.push(err.message));

  const created = [];
  await page.exposeFunction('invoke', async (name, input) => {
    if (name === 'calendar_list') {
      const base = app.tools.calendar_list(input);
      return {
        ...base,
        calendars: [
          ...base.calendars,
          { id: 'remote-basic', name: 'Basic Remote', account: 'work@example.com', color: '#4285f4', readOnly: false, hidden: false, supportsOptions: false },
        ],
      };
    }
    if (name === 'calendar_create') {
      created.push(input);
      if (input.calendarId === 'remote-basic') {
        return { event: { id: 'remote-evt-' + created.length, revision: '1', ...input } };
      }
    }
    return app.tools[name](input);
  });
  await page.route('https://calendar.test/**', (route) => {
    const pathname = new URL(route.request().url()).pathname;
    const file = pathname === '/' ? 'index.html' : pathname.slice(1);
    const contentType = file.endsWith('.css')
      ? 'text/css; charset=utf-8'
      : file.endsWith('.mjs')
        ? 'text/javascript; charset=utf-8'
        : 'text/html; charset=utf-8';
    return route.fulfill({ contentType, body: readFileSync(new URL(file, uiDir), 'utf8') });
  });
  await page.addInitScript(() => {
    window.chariox = {
      call: (...args) => window.invoke(...args),
      onNavigate: () => {},
    };
  });
  await page.goto('https://calendar.test/');
  await page.locator('#add').waitFor();

  // 1) Enter invalid End repeat date (31/02/2026), switch Repeat -> Never, and Save must succeed.
  await page.click('#add');
  await page.locator('#editor[open]').waitFor();
  await page.fill('#title', 'Repeat turned off');
  await page.selectOption('#repeat', 'WEEKLY');
  await page.fill('#until', '31/02/2026');
  assert.equal(await page.evaluate(() => document.getElementById('until').checkValidity()), false);
  await page.selectOption('#repeat', '');
  assert.equal(await page.locator('#untilRow').isHidden(), true);
  await page.click('#save');
  await page.locator('#editor[open]').waitFor({ state: 'detached' });
  assert.equal(created.at(-1)?.title, 'Repeat turned off');
  assert.equal(created.at(-1)?.repeat, '');
  assert.equal(created.at(-1)?.until, '');

  // 2) Enter invalid End repeat date, open End repeat picker, switch to calendar without repeat support -> picker closes and Save succeeds.
  await page.click('#add');
  await page.locator('#editor[open]').waitFor();
  await page.fill('#title', 'Basic calendar event');
  await page.selectOption('#repeat', 'DAILY');
  await page.fill('#until', '31/02/2026');
  await page.click('[data-date-pick="until"]');
  await page.locator('#datePicker:not([hidden])').waitFor();
  await page.selectOption('#calendar', 'remote-basic');
  assert.equal(await page.locator('#untilRow').isHidden(), true);
  await page.locator('#datePicker[hidden]').waitFor({ state: 'attached' });
  await page.click('#save');
  await page.locator('#editor[open]').waitFor({ state: 'detached' });
  assert.equal(created.at(-1)?.title, 'Basic calendar event');
  assert.equal(created.at(-1)?.calendarId, 'remote-basic');
  assert.equal('repeat' in created.at(-1), false);
  assert.equal('until' in created.at(-1), false);

  // 3) Invalid End repeat date left behind -> cancel -> open a fresh new sheet -> Save succeeds cleanly.
  await page.click('#add');
  await page.locator('#editor[open]').waitFor();
  await page.selectOption('#repeat', 'WEEKLY');
  await page.fill('#until', '31/02/2026');
  await page.click('#cancel');
  await page.locator('#editor[open]').waitFor({ state: 'detached' });
  await page.click('#add');
  await page.locator('#editor[open]').waitFor();
  await page.fill('#title', 'Fresh sheet save');
  await page.click('#save');
  await page.locator('#editor[open]').waitFor({ state: 'detached' });
  assert.equal(created.at(-1)?.title, 'Fresh sheet save');

  assert.deepEqual(errors, []);
  await context.close();
});

test('row 1447: New entry counts once across reload after save, cancel, open with typed words, second page, and repeated presses in light and dark', async (t) => {
  const fixedNow = '2026-12-31T19:04:00Z';
  const app = createCalendar({
    file: ':memory:',
    now: () => Date.parse(fixedNow),
    schedule: { set() {}, cancel() {} },
    notifications: { clear() {}, raise() {} },
  });
  t.after(() => app.lifecycle.shutdown());

  const uiDir = new URL('../ui/', import.meta.url);
  const browser = await chromium.launch({
    executablePath: process.env.CHROME_BIN || '/usr/bin/google-chrome',
    args: ['--no-sandbox', '--disable-dev-shm-usage'],
  });
  t.after(() => browser.close());

  for (const colorScheme of ['light', 'dark']) {
    const context = await browser.newContext({
      timezoneId: 'Europe/Madrid',
      locale: 'es-ES',
      colorScheme,
      viewport: { width: 1060, height: 660 },
    });
    const errors = [];
    let pendingOneTime = null;
    let persistedNav = null;
    const triggerNewEntry = (startMs) => {
      pendingOneTime = { route: '/calendar/new', params: { startMs, create: '1' } };
      persistedNav = { route: '/calendar/day', params: { startMs } };
    };
    const nextNavForLoad = () => {
      if (pendingOneTime) {
        const nav = pendingOneTime;
        pendingOneTime = null;
        return nav;
      }
      return persistedNav;
    };

    const mountPage = async () => {
      const page = await context.newPage();
      await page.clock.setFixedTime(new Date(fixedNow));
      page.setDefaultTimeout(3000);
      page.on('pageerror', (err) => errors.push(err.message));
      await page.exposeFunction('invoke', async (name, input) => app.tools[name](input));
      await page.exposeFunction('takeInitialNav', () => nextNavForLoad());
      await page.route('https://calendar.test/**', (route) => {
        const pathname = new URL(route.request().url()).pathname;
        const file = pathname === '/' ? 'index.html' : pathname.slice(1);
        const contentType = file.endsWith('.css')
          ? 'text/css; charset=utf-8'
          : file.endsWith('.mjs')
            ? 'text/javascript; charset=utf-8'
            : 'text/html; charset=utf-8';
        return route.fulfill({ contentType, body: readFileSync(new URL(file, uiDir), 'utf8') });
      });
      await page.addInitScript(() => {
        let listener = null;
        window.__dispatchNav = (nav) => listener?.(nav);
        window.chariox = {
          call: (...args) => window.invoke(...args),
          onNavigate: (fn) => {
            listener = fn;
            void window.takeInitialNav().then((nav) => { if (nav) fn(nav); });
          },
        };
      });
      await page.goto('https://calendar.test/');
      return page;
    };

    const dayIso = colorScheme === 'light' ? '2026-12-15T00:00:00' : '2026-12-16T00:00:00';
    const titleSaved = `Saved once (${colorScheme})`;

    // 1. Open via New entry -> save -> reload: stays on that day, dialog does NOT reopen.
    triggerNewEntry(dayIso);
    const page1 = await mountPage();
    await page1.locator('#editor[open]').waitFor();
    await page1.fill('#title', titleSaved);
    await page1.click('#save');
    await page1.locator('#editor[open]').waitFor({ state: 'detached' });
    await page1.reload();
    await page1.getByText(titleSaved, { exact: false }).first().waitFor();
    assert.equal(await page1.locator('#editor[open]').count(), 0, `${colorScheme}: reload after save must not reopen New entry`);

    // 2. Press New entry again for the exact same day -> cancel -> reload: dialog does NOT reopen.
    triggerNewEntry(dayIso);
    await page1.evaluate((nav) => window.__dispatchNav(nav), nextNavForLoad());
    await page1.locator('#editor[open]').waitFor();
    await page1.click('#cancel');
    await page1.locator('#editor[open]').waitFor({ state: 'detached' });
    await page1.reload();
    await page1.getByText(titleSaved, { exact: false }).first().waitFor();
    assert.equal(await page1.locator('#editor[open]').count(), 0, `${colorScheme}: reload after cancel must not reopen New entry`);

    // 3. Press New entry again for the same day -> type unsaved words -> reload:
    // matches main (dialog closes, unsaved words are discarded, Calendar stays on that day).
    triggerNewEntry(dayIso);
    await page1.evaluate((nav) => window.__dispatchNav(nav), nextNavForLoad());
    await page1.locator('#editor[open]').waitFor();
    await page1.fill('#title', 'Unsaved draft words');
    await page1.reload();
    await page1.getByText(titleSaved, { exact: false }).first().waitFor();
    assert.equal(await page1.locator('#editor[open]').count(), 0, `${colorScheme}: reload with typed words closes dialog like main`);

    // 4. Second open page sees the persisted Calendar tab on that day with NO New entry dialog.
    const page2 = await mountPage();
    await page2.getByText(titleSaved, { exact: false }).first().waitFor();
    assert.equal(await page2.locator('#editor[open]').count(), 0, `${colorScheme}: second open page must not open New entry`);

    assert.deepEqual(errors, []);
    await context.close();
  }
});

test('row 1447: slow save (succeed and fail) isolates editor openings, shows Saving…, and New entry keeps an open draft or in-flight save in front', async (t) => {
  const fixedNow = '2026-12-31T19:04:00Z';
  const app = createCalendar({
    file: ':memory:',
    now: () => Date.parse(fixedNow),
    schedule: { set() {}, cancel() {} },
    notifications: { clear() {}, raise() {} },
  });
  t.after(() => app.lifecycle.shutdown());

  const uiDir = new URL('../ui/', import.meta.url);
  const browser = await chromium.launch({
    executablePath: process.env.CHROME_BIN || '/usr/bin/google-chrome',
    args: ['--no-sandbox', '--disable-dev-shm-usage'],
  });
  t.after(() => browser.close());

  const context = await browser.newContext({
    timezoneId: 'Europe/Madrid',
    locale: 'es-ES',
    colorScheme: 'light',
    viewport: { width: 1060, height: 660 },
  });
  t.after(() => context.close());

  const errors = [];
  const heldCreates = [];
  let holdNextCreate = false;
  const createdTitles = [];

  const page = await context.newPage();
  await page.clock.setFixedTime(new Date(fixedNow));
  page.setDefaultTimeout(4000);
  page.on('pageerror', (err) => errors.push(err.message));
  await page.exposeFunction('invoke', async (name, input) => {
    if (name === 'calendar_create' && holdNextCreate) {
      holdNextCreate = false;
      return await new Promise((resolve, reject) => {
        heldCreates.push({
          input,
          succeed: async () => {
            const res = await app.tools[name](input);
            createdTitles.push(input.title);
            resolve(res);
          },
          fail: (msg) => reject(new Error(msg)),
        });
      });
    }
    const res = await app.tools[name](input);
    if (name === 'calendar_create') createdTitles.push(input.title);
    return res;
  });
  await page.route('https://calendar.test/**', (route) => {
    const pathname = new URL(route.request().url()).pathname;
    const file = pathname === '/' ? 'index.html' : pathname.slice(1);
    const contentType = file.endsWith('.css')
      ? 'text/css; charset=utf-8'
      : file.endsWith('.mjs')
        ? 'text/javascript; charset=utf-8'
        : 'text/html; charset=utf-8';
    return route.fulfill({ contentType, body: readFileSync(new URL(file, uiDir), 'utf8') });
  });
  await page.addInitScript(() => {
    let listener = null;
    window.__dispatchNav = (nav) => listener?.(nav);
    window.chariox = {
      call: (...args) => window.invoke(...args),
      onNavigate: (fn) => { listener = fn; },
    };
  });
  await page.goto('https://calendar.test/');
  await page.locator('#add').waitFor();

  // 1. Half-typed event: pressing New entry at the clock must NOT throw away the typed draft (no question box).
  await page.evaluate(() => window.__dispatchNav({ route: '/calendar/new', params: { startMs: '2026-12-15T00:00:00', create: '1' } }));
  await page.locator('#editor[open]').waitFor();
  await page.fill('#title', 'Half-typed dentist');
  await page.fill('#notes', 'Bring X-rays');
  await page.evaluate(() => window.__dispatchNav({ route: '/calendar/new', params: { startMs: '2026-12-16T00:00:00', create: '1' } }));
  assert.equal(await page.locator('#editor[open]').count(), 1, 'editor stays open in front');
  assert.equal(await page.inputValue('#title'), 'Half-typed dentist', 'half-typed title must not be thrown away by New entry');
  assert.equal(await page.inputValue('#notes'), 'Bring X-rays', 'half-typed notes must not be thrown away by New entry');

  // Untouched blank editor DOES switch cleanly when New entry is pressed for another day.
  await page.click('#cancel');
  await page.locator('#editor[open]').waitFor({ state: 'detached' });
  await page.evaluate(() => window.__dispatchNav({ route: '/calendar/new', params: { startMs: '2026-12-15T00:00:00', create: '1' } }));
  await page.locator('#editor[open]').waitFor();
  await page.evaluate(() => window.__dispatchNav({ route: '/calendar/new', params: { startMs: '2026-12-16T00:00:00', create: '1' } }));
  assert.equal(await page.inputValue('#startDate'), '16/12/2026', 'untouched blank editor switches cleanly to the new day');

  // 2. Slow save that succeeds: Add shows Saving… and disables; New entry keeps it in front;
  //    if dismissed and a newer editor opens, the older save completing never closes or blocks the newer editor.
  holdNextCreate = true;
  await page.fill('#title', 'Slow first event');
  await page.click('#save');
  await page.waitForFunction(() => document.getElementById('save')?.textContent === 'Saving…');
  assert.equal(await page.locator('#save').isDisabled(), true, 'Add disables while saving');
  assert.equal(heldCreates.length, 1);

  // Pressing New entry while saving keeps the in-flight editor in front with its text.
  await page.evaluate(() => window.__dispatchNav({ route: '/calendar/new', params: { startMs: '2026-12-17T00:00:00', create: '1' } }));
  assert.equal(await page.inputValue('#title'), 'Slow first event', 'New entry while saving must not wipe in-flight editor');
  assert.equal(await page.locator('#save').textContent(), 'Saving…');

  // User dismisses Editor #1 and opens Editor #2 while Save #1 is still in flight.
  await page.click('#cancel');
  await page.locator('#editor[open]').waitFor({ state: 'detached' });
  await page.click('#add');
  await page.locator('#editor[open]').waitFor();
  assert.equal(await page.locator('#save').isDisabled(), false, 'new editor Add button must be enabled');
  assert.equal(await page.locator('#save').textContent(), 'Add', 'new editor button says Add');
  await page.fill('#title', 'Second event while first saves');

  // Older Save #1 finishes now -> must NOT close Editor #2 or lose its typed text!
  await heldCreates.shift().succeed();
  await page.waitForTimeout(80);
  assert.equal(await page.locator('#editor[open]').count(), 1, 'older save completing must not close newer editor');
  assert.equal(await page.inputValue('#title'), 'Second event while first saves', 'newer editor text stays intact');

  // Saving Editor #2 succeeds cleanly so both events exist.
  await page.click('#save');
  await page.locator('#editor[open]').waitFor({ state: 'detached' });
  assert.deepEqual(createdTitles, ['Slow first event', 'Second event while first saves']);

  // 3a. Slow save that fails while open (including after New entry at clock): error appears in the same editor,
  //     typed text is NOT lost, and Add re-enables to retry cleanly.
  await page.click('#add');
  await page.locator('#editor[open]').waitFor();
  holdNextCreate = true;
  await page.fill('#title', 'Slow failing event');
  await page.fill('#notes', 'Keep these notes');
  await page.click('#save');
  await page.waitForFunction(() => document.getElementById('save')?.textContent === 'Saving…');
  await page.evaluate(() => window.__dispatchNav({ route: '/calendar/new', params: { startMs: '2026-12-18T00:00:00', create: '1' } }));
  heldCreates.shift().fail('Remote calendar timed out');
  await page.waitForFunction(() => document.querySelector('#editor [role=alert]')?.textContent?.includes('Remote calendar timed out'));
  assert.equal(await page.inputValue('#title'), 'Slow failing event', 'failed slow save must keep title');
  assert.equal(await page.inputValue('#notes'), 'Keep these notes', 'failed slow save must keep notes');
  assert.equal(await page.locator('#save').isDisabled(), false, 'Add re-enables after failed save');
  assert.equal(await page.locator('#save').textContent(), 'Add');
  await page.click('#save');
  await page.locator('#editor[open]').waitFor({ state: 'detached' });
  assert.equal(createdTitles.at(-1), 'Slow failing event');

  // 3b. Slow save that fails AFTER user dismissed Editor #1 and opened Editor #2:
  //     older error must NEVER appear in Editor #2!
  await page.click('#add');
  await page.locator('#editor[open]').waitFor();
  holdNextCreate = true;
  await page.fill('#title', 'Dismissed failing event');
  await page.click('#save');
  await page.waitForFunction(() => document.getElementById('save')?.textContent === 'Saving…');
  await page.click('#cancel');
  await page.locator('#editor[open]').waitFor({ state: 'detached' });
  await page.click('#add');
  await page.locator('#editor[open]').waitFor();
  await page.fill('#title', 'Clean newer event');
  heldCreates.shift().fail('Stale failure from dismissed editor');
  await page.waitForTimeout(80);
  assert.equal(await page.locator('#editor [role=alert]').textContent(), '', 'older failure must never write into newer editor');
  assert.equal(await page.inputValue('#title'), 'Clean newer event');
  await page.click('#save');
  await page.locator('#editor[open]').waitFor({ state: 'detached' });
  assert.equal(createdTitles.at(-1), 'Clean newer event');

  assert.deepEqual(errors, []);
});
