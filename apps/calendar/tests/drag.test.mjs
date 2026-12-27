import { test } from 'node:test';
import assert from 'node:assert/strict';
import { chromium } from 'playwright-core';
import { readFileSync } from 'node:fs';
import { createCalendar } from '../runtime/calendar.mjs';
import { snap } from '../ui/drag.mjs';
import { SANDBOX } from '../../../packages/app-view-host/document.mjs';
import { SOURCE_PREFIX, SOURCE_SUFFIX } from '../../../packages/app-view-host/bundle.mjs';

const stage = process.env.CALENDAR_STAGE;
const minute = 60000;
const at = (h, m = 0, d = 2) => Date.UTC(2030, 0, d, h, m);

test(
  'times snap to the quarter hour of the wall clock',
  { skip: process.env.TZ !== 'UTC' && 'needs TZ=UTC' },
  () => {
    assert.equal(snap(at(10, 7)), at(10, 0));
    assert.equal(snap(at(10, 8)), at(10, 15));
    assert.equal(snap(at(10, 53)), at(11, 0));
  },
);

const remote = {
  async sync(store) {
    store.replace(
      { id: 'work', account: 'Work', name: 'Work', readOnly: false },
      {
        full: true,
        cursor: 'c1',
        events: [
          {
            id: 'meet-1',
            calendarId: 'work',
            remoteId: 'meet-1',
            revision: 'v1',
            title: 'Team Sync',
            startMs: at(15),
            endMs: at(16),
            location: '',
            notes: '',
            guests: ['lead@example.org'],
            reminderMinutes: -1,
          },
        ],
      },
    );
  },
};

async function open(browser, app, calls, viewport, { now = at(9), ...options } = {}) {
  const html = readFileSync(stage + '/ui/index.html', 'utf8');
  const source = JSON.parse(Buffer.from(html.slice(SOURCE_PREFIX.length, -SOURCE_SUFFIX.length), 'base64'));
  const context = await browser.newContext({
    timezoneId: 'UTC',
    locale: 'en-US',
    viewport,
    ...options,
  });
  const page = await context.newPage();
  await page.clock.setFixedTime(new Date(now));
  page.setDefaultTimeout(2500);
  await page.exposeFunction('invoke', async (name, input) => {
    calls.push({ name, input });
    // The person declines the meeting update in the confirmation card.
    if (name === 'calendar_update_meeting') throw Error('Declined');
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
    // The change feed answers when the test says another device changed something.
    let revision = 0;
    window.chariox = {
      call: (name, input) => window.invoke(name, input),
      changes: () => new Promise((resolve) => (window.changed = () => resolve({ latest: ++revision }))),
    };
  });
  await page.addScriptTag({ content: source.script });
  await page.locator('#grid.month').waitFor();
  return { context, page };
}

const row = (page, title) => page.locator('.slots .event', { hasText: title });
const events = async (app, title) =>
  (
    await app.tools.calendar_events({
      startMs: at(0, 0, 1),
      endMs: at(0, 0, 8),
    })
  ).events.filter((e) => e.title === title);

async function mouseDrag(page, locator, dx, dy, { handle = false } = {}) {
  // Keep the pointer away from the edges, where the day scrolls by itself.
  await locator.evaluate((row) => row.scrollIntoView({ block: 'center' }));
  const box = await locator.boundingBox();
  const x = box.x + box.width / 2;
  const y = handle ? box.y + box.height - 3 : box.y + Math.min(12, box.height / 2);
  await page.mouse.move(x, y);
  await page.mouse.down();
  for (let i = 1; i <= 5; i++) await page.mouse.move(x + (dx * i) / 5, y + (dy * i) / 5);
  await page.mouse.up();
}

test(
  'Day and Week drag moves, resizes and confirms meetings in the packaged view',
  { skip: !stage },
  async (t) => {
    const browser = await chromium.launch({
      executablePath: process.env.CHROME_BIN || '/usr/bin/google-chrome',
      args: ['--no-sandbox'],
    });
    t.after(() => browser.close());
    for (const deviceScaleFactor of [1, 2]) {
      const app = createCalendar({
        file: ':memory:',
        now: () => at(9),
        remote,
        schedule: { set() {}, cancel() {} },
        notifications: { clear() {}, raise() {} },
      });
      await app.tools.calendar_sync();
      await app.tools.calendar_create({
        calendarId: 'local',
        title: 'Focus Block',
        startMs: at(10),
        endMs: at(11),
      });
      await app.tools.calendar_create({
        calendarId: 'local',
        title: 'Daily Standup',
        startMs: at(12),
        endMs: at(12, 30),
        repeat: 'DAILY',
        until: '2030-01-03',
      });
      const calls = [];
      const { context, page } = await open(
        browser,
        app,
        calls,
        { width: 1280, height: 800 },
        { deviceScaleFactor },
      );
      await page.click('[data-mode=day]');
      await page.locator('#grid.day').waitFor();
      // A plain click still opens the event.
      await row(page, 'Focus Block').click();
      await page.locator('#detail[open]').waitFor();
      await page.keyboard.press('Escape');
      const hour = (await page.locator('.axis > div').first().boundingBox()).height;

      // Drag down by 1h20m: lands on 11:15 with the same one-hour length, and Undo appears.
      await mouseDrag(page, row(page, 'Focus Block'), 0, (hour * 80) / 60);
      await page.locator('#undo:not([hidden])').waitFor();
      let [focus] = await events(app, 'Focus Block');
      assert.deepEqual([focus.startMs, focus.endMs], [at(11, 15), at(12, 15)]);
      assert.equal(calls.filter((c) => c.name === 'calendar_edit').length, 1);
      // The release does not also open the event.
      assert.equal(await page.locator('#detail[open]').count(), 0);
      // Moving the end edge resizes; the start stays.
      await mouseDrag(page, row(page, 'Focus Block'), 0, hour / 2, {
        handle: true,
      });
      await page.waitForFunction(() =>
        document.querySelector('.slots .event small')?.textContent.includes('12:45'),
      );
      [focus] = await events(app, 'Focus Block');
      assert.deepEqual([focus.startMs, focus.endMs], [at(11, 15), at(12, 45)]);

      // A recurring event stays put and opens on click.
      assert.equal(await row(page, 'Daily Standup').locator('.resize').count(), 0);
      await mouseDrag(page, row(page, 'Daily Standup').first(), 0, hour);
      assert.deepEqual(
        (await events(app, 'Daily Standup')).map((e) => e.startMs),
        [at(12), at(12, 0, 3)],
      );
      await page.keyboard.press('Escape');

      // Week: drag one column right moves to the next day at the same time.
      await page.click('[data-mode=week]');
      await page.locator('#grid.week').waitFor();
      const columns = page.locator('.hours > .slots');
      const width = (await columns.nth(3).boundingBox()).x - (await columns.nth(2).boundingBox()).x;
      await mouseDrag(page, row(page, 'Focus Block'), width, 0);
      await page.waitForFunction(() =>
        document.querySelectorAll('.hours > .slots')[3].textContent.includes('Focus Block'),
      );
      [focus] = await events(app, 'Focus Block');
      assert.deepEqual([focus.startMs, focus.endMs], [at(11, 15, 3), at(12, 45, 3)]);

      // A meeting goes through the confirmed update; a declined card leaves it where it was.
      await mouseDrag(page, row(page, 'Team Sync'), 0, hour);
      await page.locator('#status', { hasText: 'Declined' }).waitFor();
      const meeting = calls.find((c) => c.name === 'calendar_update_meeting');
      assert.deepEqual(meeting.input, {
        id: 'meet-1',
        revision: 'v1',
        startMs: at(16),
        endMs: at(17),
      });
      assert.equal(calls.filter((c) => c.name === 'calendar_edit').length, 3);
      const [sync] = await events(app, 'Team Sync');
      assert.equal(sync.startMs, at(15));
      const box = await row(page, 'Team Sync').boundingBox();
      const slot = await page.locator('.hours > .slots').nth(2).boundingBox();
      assert.ok(Math.abs(box.y - slot.y - 15 * hour) < 2, 'declined meeting is drawn at its saved time');
      await context.close();
      await app.lifecycle.shutdown();
    }
  },
);

test('phone long press drags an event; a quick swipe still scrolls', { skip: !stage }, async (t) => {
  const browser = await chromium.launch({
    executablePath: process.env.CHROME_BIN || '/usr/bin/google-chrome',
    args: ['--no-sandbox'],
  });
  t.after(() => browser.close());
  for (const deviceScaleFactor of [1, 2]) {
    const app = createCalendar({
      file: ':memory:',
      now: () => at(9),
      schedule: { set() {}, cancel() {} },
      notifications: { clear() {}, raise() {} },
    });
    await app.tools.calendar_create({
      calendarId: 'local',
      title: 'Focus Block',
      startMs: at(10),
      endMs: at(11),
    });
    const calls = [];
    const { context, page } = await open(
      browser,
      app,
      calls,
      { width: 360, height: 780 },
      { deviceScaleFactor, hasTouch: true },
    );
    // The phone opens Day by tapping a date.
    await page.click('#grid [aria-current=date]');
    await page.locator('#grid.day').waitFor();
    const cdp = await context.newCDPSession(page);
    const touch = (type, x, y) =>
      cdp.send('Input.dispatchTouchEvent', {
        type,
        touchPoints: type === 'touchEnd' ? [] : [{ x, y }],
      });
    const hour = (await page.locator('.axis > div').first().boundingBox()).height;
    const box = await row(page, 'Focus Block').boundingBox();
    const x = box.x + box.width / 2,
      y = box.y + 10;

    // Quick swipe: the day scrolls and the event keeps its time.
    const before = await page.evaluate(() => document.querySelector('.hours').scrollTop);
    await touch('touchStart', x, y);
    for (let i = 1; i <= 6; i++) await touch('touchMove', x, y - i * 20);
    await touch('touchEnd');
    await page.waitForTimeout(300);
    assert.notEqual(await page.evaluate(() => document.querySelector('.hours').scrollTop), before);
    assert.equal((await events(app, 'Focus Block'))[0].startMs, at(10));

    // Long press once the swipe has come to rest, then drag down two hours.
    await page.waitForTimeout(1200);
    await row(page, 'Focus Block').evaluate((r) => r.scrollIntoView({ block: 'center' }));
    const held = await row(page, 'Focus Block').boundingBox();
    const hy = held.y + 10;
    await touch('touchStart', x, hy);
    await page.waitForTimeout(550);
    for (let i = 1; i <= 8; i++) await touch('touchMove', x, hy + (i * 2 * hour) / 8);
    await touch('touchEnd');
    await page.locator('#undo:not([hidden])').waitFor();
    const [focus] = await events(app, 'Focus Block');
    assert.deepEqual([focus.startMs, focus.endMs], [at(12), at(13)]);
    assert.equal(await page.locator('#detail[open]').count(), 0);
    assert.equal(await page.evaluate(() => document.documentElement.scrollWidth - window.innerWidth), 0);
    await context.close();
    await app.lifecycle.shutdown();
  }
});

test('a refresh from the change feed during a drag waits for the drop', { skip: !stage }, async (t) => {
  const browser = await chromium.launch({
    executablePath: process.env.CHROME_BIN || '/usr/bin/google-chrome',
    args: ['--no-sandbox'],
  });
  t.after(() => browser.close());
  const app = createCalendar({
    file: ':memory:',
    now: () => at(9),
    schedule: { set() {}, cancel() {} },
    notifications: { clear() {}, raise() {} },
  });
  t.after(() => app.lifecycle.shutdown());
  await app.tools.calendar_create({
    calendarId: 'local',
    title: 'Focus Block',
    startMs: at(10),
    endMs: at(11),
  });
  const { context, page } = await open(browser, app, [], { width: 1280, height: 800 });
  t.after(() => context.close());
  await page.click('[data-mode=day]');
  await page.locator('#grid.day').waitFor();
  const hour = (await page.locator('.axis > div').first().boundingBox()).height;
  await row(page, 'Focus Block').evaluate((r) => r.scrollIntoView({ block: 'center' }));
  const box = await row(page, 'Focus Block').boundingBox();
  const x = box.x + box.width / 2,
    y = box.y + 10;
  await page.mouse.move(x, y);
  await page.mouse.down();
  await page.mouse.move(x, y + hour / 2);
  // Another device changes something mid-drag: the view must not swap the row out from under the pointer.
  await page.evaluate(() => window.changed());
  await page.waitForTimeout(300);
  await page.mouse.move(x, y + hour);
  await page.mouse.up();
  await page.locator('#undo:not([hidden])').waitFor();
  const [focus] = await events(app, 'Focus Block');
  assert.deepEqual([focus.startMs, focus.endMs], [at(11), at(12)]);
});

test("Week drags go through each day's own hours across a clock change", { skip: !stage }, async (t) => {
  const browser = await chromium.launch({
    executablePath: process.env.CHROME_BIN || '/usr/bin/google-chrome',
    args: ['--no-sandbox'],
  });
  t.after(() => browser.close());
  // New York skips 02:00 on Sunday 2027-03-14; the other days of that Week keep their 02:00 row.
  const now = Date.UTC(2027, 2, 10, 14);
  const app = createCalendar({
    file: ':memory:',
    now: () => now,
    schedule: { set() {}, cancel() {} },
    notifications: { clear() {}, raise() {} },
  });
  t.after(() => app.lifecycle.shutdown());
  const est = (h, m = 0) => Date.UTC(2027, 2, 14, h + 5, m);
  const edt = (h, m = 0) => Date.UTC(2027, 2, 14, h + 4, m);
  await app.tools.calendar_create({
    calendarId: 'local',
    title: 'Night Shift',
    startMs: est(1),
    endMs: est(1, 30),
  });
  const saved = async () => {
    const { events } = await app.tools.calendar_events({ startMs: est(0), endMs: edt(12) });
    const [shift] = events.filter((e) => e.title === 'Night Shift');
    return [shift.startMs, shift.endMs];
  };
  const { context, page } = await open(
    browser,
    app,
    [],
    { width: 1280, height: 800 },
    { now, timezoneId: 'America/New_York' },
  );
  t.after(() => context.close());
  await page.click('[data-mode=week]');
  await page.locator('#grid.week').waitFor();
  const hour = (await page.locator('.axis > div').first().boundingBox()).height;

  // Two rows down from 01:00 is the 03:00 row: the gap row for the missing 02:00 adds no hour.
  await mouseDrag(page, row(page, 'Night Shift'), 0, 2 * hour);
  await page.waitForFunction(() =>
    document.querySelector('.slots .event small')?.textContent.includes('3:00'),
  );
  assert.deepEqual(await saved(), [edt(3), edt(3, 30)]);

  // Back up across the gap, then stretch the end over it: 01:00-01:30 becomes 01:00-03:30.
  await mouseDrag(page, row(page, 'Night Shift'), 0, -2 * hour);
  await page.waitForFunction(() =>
    document.querySelector('.slots .event small')?.textContent.includes('1:00'),
  );
  assert.deepEqual(await saved(), [est(1), est(1, 30)]);
  await mouseDrag(page, row(page, 'Night Shift'), 0, 2 * hour, { handle: true });
  await page.waitForFunction(() =>
    document.querySelector('.slots .event small')?.textContent.includes('3:30'),
  );
  assert.deepEqual(await saved(), [est(1), edt(3, 30)]);

  // An event ending at the change itself (01:00-03:00 is one hour) ends above the gap row: half a row up from that
  // edge is 01:30, not a position inside the missing 02:00.
  await app.tools.calendar_create({
    calendarId: 'local',
    title: 'Late Shift',
    startMs: est(1),
    endMs: edt(3),
  });
  const late = async () => {
    const { events } = await app.tools.calendar_events({ startMs: est(0), endMs: edt(12) });
    const [shift] = events.filter((e) => e.title === 'Late Shift');
    return [shift.startMs, shift.endMs];
  };
  await page.click('[data-mode=day]');
  await page.click('[data-mode=week]');
  await page.locator('#grid.week').waitFor();
  await mouseDrag(page, row(page, 'Late Shift'), 0, -hour / 2, { handle: true });
  for (let n = 0; n < 30 && (await late())[1] === edt(3); n++) await page.waitForTimeout(100);
  assert.deepEqual(await late(), [est(1), est(1, 30)]);
});

test('Week drags land on the second 01:00 when the clock falls back', { skip: !stage }, async (t) => {
  const browser = await chromium.launch({
    executablePath: process.env.CHROME_BIN || '/usr/bin/google-chrome',
    args: ['--no-sandbox'],
  });
  t.after(() => browser.close());
  // New York repeats 01:00 on Sunday 2027-11-07: 01:00 EDT is 05:00Z, the second 01:00 (EST) is 06:00Z.
  const now = Date.UTC(2027, 10, 3, 14);
  const app = createCalendar({
    file: ':memory:',
    now: () => now,
    schedule: { set() {}, cancel() {} },
    notifications: { clear() {}, raise() {} },
  });
  t.after(() => app.lifecycle.shutdown());
  const utc = (h, m = 0) => Date.UTC(2027, 10, 7, h, m);
  await app.tools.calendar_create({
    calendarId: 'local',
    title: 'Night Shift',
    startMs: utc(5),
    endMs: utc(5, 30),
  });
  const saved = async () => {
    const { events } = await app.tools.calendar_events({ startMs: utc(3), endMs: utc(12) });
    const [shift] = events.filter((e) => e.title === 'Night Shift');
    return [shift.startMs, shift.endMs];
  };
  const { context, page } = await open(
    browser,
    app,
    [],
    { width: 1280, height: 800 },
    { now, timezoneId: 'America/New_York' },
  );
  t.after(() => context.close());
  await page.click('[data-mode=week]');
  await page.locator('#grid.week').waitFor();
  const hour = (await page.locator('.axis > div').first().boundingBox()).height;

  // One row down is the repeated 01:00 (EST), not 01:00 EDT again or 02:00.
  await mouseDrag(page, row(page, 'Night Shift'), 0, hour);
  for (let n = 0; n < 30 && (await saved())[0] === utc(5); n++) await page.waitForTimeout(100);
  assert.deepEqual(await saved(), [utc(6), utc(6, 30)]);
  // The end stretched by three quarters lands at 02:15 EST, a quarter-hour of the wall clock.
  await mouseDrag(page, row(page, 'Night Shift'), 0, (hour * 45) / 60, { handle: true });
  for (let n = 0; n < 30 && (await saved())[1] === utc(6, 30); n++) await page.waitForTimeout(100);
  assert.deepEqual(await saved(), [utc(6), utc(7, 15)]);
});

test(
  'row 1447: finger drag shows the new time on the clock line in Day and Week, keeps quick swipe scrolling, and letting go outside changes nothing',
  { skip: !stage },
  async (t) => {
    const browser = await chromium.launch({
      executablePath: process.env.CHROME_BIN || '/usr/bin/google-chrome',
      args: ['--no-sandbox'],
    });
    t.after(() => browser.close());
    const app = createCalendar({
      file: ':memory:',
      now: () => at(9),
      schedule: { set() {}, cancel() {} },
      notifications: { clear() {}, raise() {} },
    });
    t.after(() => app.lifecycle.shutdown());
    await app.tools.calendar_create({
      calendarId: 'local',
      title: 'Focus Block',
      startMs: at(10),
      endMs: at(11),
    });
    const calls = [];
    const { context, page } = await open(
      browser,
      app,
      calls,
      { width: 390, height: 844 },
      { hasTouch: true },
    );
    t.after(() => context.close());
    const cdp = await context.newCDPSession(page);
    const touch = (type, x, y) =>
      cdp.send('Input.dispatchTouchEvent', {
        type,
        touchPoints: type === 'touchEnd' ? [] : [{ x, y }],
      });

    // Day view: quick swipe scrolls without arming drag or showing the clock line.
    await page.click('[data-mode=day]');
    await page.locator('#grid.day').waitFor();
    const hour = (await page.locator('.axis > div').first().boundingBox()).height;
    const box = await row(page, 'Focus Block').boundingBox();
    const sx = box.x + box.width / 2;
    const sy = box.y + 10;
    const beforeScroll = await page.evaluate(() => document.querySelector('.hours').scrollTop);
    await touch('touchStart', sx, sy);
    for (let i = 1; i <= 5; i++) await touch('touchMove', sx, sy - i * 20);
    await touch('touchEnd');
    await page.waitForTimeout(250);
    assert.notEqual(await page.evaluate(() => document.querySelector('.hours').scrollTop), beforeScroll);
    assert.equal(await page.locator('.drag-time:visible').count(), 0);
    assert.equal((await events(app, 'Focus Block'))[0].startMs, at(10));

    // Long-press drag down 1h15m shows 11:15 on the clock line; dragging outside .hours hides it and letting go changes nothing.
    await page.waitForTimeout(600);
    await row(page, 'Focus Block').evaluate((r) => r.scrollIntoView({ block: 'center' }));
    const held = await row(page, 'Focus Block').boundingBox();
    const hx = held.x + held.width / 2;
    const hy = held.y + 10;
    const hoursBox = await page.locator('.hours').boundingBox();
    await touch('touchStart', hx, hy);
    await page.waitForTimeout(550);
    await page.locator('.drag-time').waitFor({ state: 'visible' });
    for (let i = 1; i <= 5; i++) await touch('touchMove', hx, hy + (i * hour * 75) / 60 / 5);
    assert.match(await page.locator('.drag-time span').textContent(), /11:15/);
    // Move finger outside the timeline (above .hours header) and release: nothing changes.
    await touch('touchMove', hx, Math.max(4, hoursBox.y - 30));
    assert.equal(await page.locator('.drag-time:visible').count(), 0, 'clock line hides outside the timeline');
    await touch('touchEnd');
    await page.waitForTimeout(200);
    assert.equal(calls.filter((c) => c.name === 'calendar_edit').length, 0, 'dropping outside must not commit');
    assert.deepEqual(
      (await events(app, 'Focus Block')).map((e) => [e.startMs, e.endMs]),
      [[at(10), at(11)]],
    );

    // Week view: finger hold + drag down 1h30m shows 11:30 on the clock line even with event <small> hidden, and commits inside.
    await page.click('[data-mode=week]');
    await page.locator('#grid.week').waitFor();
    await row(page, 'Focus Block').evaluate((r) => r.scrollIntoView({ block: 'center' }));
    const wBox = await row(page, 'Focus Block').boundingBox();
    const wx = wBox.x + wBox.width / 2;
    const wy = wBox.y + 10;
    await touch('touchStart', wx, wy);
    await page.waitForTimeout(550);
    for (let i = 1; i <= 6; i++) await touch('touchMove', wx, wy + (i * hour * 90) / 60 / 6);
    await page.locator('.drag-time').waitFor({ state: 'visible' });
    assert.match(await page.locator('.drag-time span').textContent(), /11:30/);
    await touch('touchEnd');
    await page.locator('#undo:not([hidden])').waitFor();
    assert.equal(await page.locator('.drag-time:visible').count(), 0, 'clock line hides after drop');
    const [moved] = await events(app, 'Focus Block');
    assert.deepEqual([moved.startMs, moved.endMs], [at(11, 30), at(12, 30)]);
  },
);
