import { test } from 'node:test';
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { createCalendar } from '../runtime/calendar.mjs';
import { groupOf } from './groups.mjs';

const startMs = Date.UTC(2030, 3, 5, 12);
const endMs = startMs + 3600000;
const input = { calendarId: 'local', title: 'Planning', startMs, endMs, reminderMinutes: 10 };
function open(t) {
  let now = startMs - 3600000;
  const notices = [],
    wakes = [];
  const app = createCalendar({
    file: ':memory:',
    now: () => now,
    remote: { async sync() {} },
    schedule: { set: (w) => wakes.push(w), cancel() {} },
    notifications: { raise: (item) => notices.push(item), clear() {} },
  });
  t.after(() => app.lifecycle.shutdown());
  return {
    ...app,
    notices,
    wakes,
    advance: (ms) => {
      now += ms;
    },
  };
}

test('person preview, create, overlap, move, stale conflict and delete', async (t) => {
  const { tools } = open(t);
  const actions = tools.view_actions();
  for (const name of ['create', 'edit', 'delete', 'undo']) {
    assert.equal(groupOf('calendar_' + name), 'change');
  }
  for (const name of ['invite', 'update_meeting', 'cancel_meeting', 'respond']) {
    const action = actions.find((a) => a.name === 'calendar_' + name);
    assert.equal(groupOf(action.name), 'invite');
    assert.equal(typeof tools[action.confirmationView], 'function');
  }

  const first = await tools.calendar_create(input);
  assert.deepEqual(tools.calendar_events({ startMs, endMs }).events, [first]);
  assert.deepEqual(tools.calendar_availability({ startMs: endMs, endMs: endMs + 1 }).busy, []);
  const moved = await tools.calendar_edit({
    ...input,
    id: first.id,
    revision: first.revision,
    startMs: endMs,
    endMs: endMs + 1,
  });
  await assert.rejects(tools.calendar_delete(first), /changed/);
  assert.equal(tools.calendar_events({ startMs, endMs }).events.length, 0);
  await tools.calendar_delete(moved);
  assert.equal(tools.view_changes({ since: 0 }).latest, 3);
});

test('reminders survive early wakes, deduplicate and respect cancellation', async (t) => {
  const { tools, advance, wakes, wake, notices } = open(t);
  await tools.calendar_create(input);
  const removed = await tools.calendar_create(input);
  await tools.calendar_delete(removed);
  assert.equal(wakes.at(-1).dueAtMs, startMs - 600000);
  await wake({ id: 'reminders' });
  assert.equal(notices.length, 0);
  advance(3000000);
  await wake({ id: 'reminders' });
  await wake({ id: 'reminders' });
  assert.equal(notices.length, 1);
});

test('invalid range and unsendable local invitation never create an event', async (t) => {
  const { tools } = open(t);
  await assert.rejects(tools.calendar_create({ ...input, endMs: startMs }), /end/i);
  await assert.rejects(tools.calendar_create({ ...input, guests: ['test@example.org'] }), /connected/i);
  assert.deepEqual(tools.calendar_events({ startMs, endMs }).events, []);
});

test('local weekly series keeps wall time across DST, clears future occurrences and both alerts', async (t) => {
  const { tools, advance, notices, wake } = open(t);
  const event = await tools.calendar_create({
    ...input,
    repeat: 'WEEKLY',
    until: '2030-04-20',
    timeZone: 'Europe/London',
    secondReminderMinutes: 30,
  });
  const span = { startMs, endMs: endMs + 20 * 86400000 };
  assert.equal(tools.calendar_events(span).events.length, 3);
  advance(1800000);
  await wake({ id: 'reminders' });
  assert.equal(notices.length, 1);
  advance(1200000);
  await wake({ id: 'reminders' });
  assert.equal(notices.length, 2);
  await tools.calendar_delete(event);
  assert.deepEqual(tools.calendar_events(span).events, []);
  const before = Date.parse('2030-03-24T11:00Z');
  await tools.calendar_create({
    ...input,
    startMs: before,
    endMs: before + 3600000,
    repeat: 'WEEKLY',
    until: '2030-03-31',
    timeZone: 'Europe/London',
  });
  const dates = tools.calendar_events({ startMs: before, endMs }).events;
  assert.equal(dates[1].startMs, Date.parse('2030-03-31T10:00Z'));
});

test('availability includes travel and omits free events', async (t) => {
  const { tools } = open(t);
  await tools.calendar_create({ ...input, travelMinutes: 30 });
  await tools.calendar_create({ ...input, free: true });
  assert.deepEqual(tools.calendar_availability({ startMs: startMs - 3600000, endMs: startMs }).busy, [
    { startMs: startMs - 1800000, endMs: startMs },
  ]);
  assert.equal(tools.calendar_availability({ startMs, endMs }).busy.length, 1);
});

test('restart keeps cached events and catches up a missed reminder only once', async (t) => {
  const { mkdtempSync, rmSync } = await import('node:fs');
  const { tmpdir } = await import('node:os');
  const { join } = await import('node:path');
  const folder = mkdtempSync(join(tmpdir(), 'calendar-'));
  t.after(() => rmSync(folder, { recursive: true, force: true }));
  let current = startMs - 3600000;
  const raised = [];
  const boot = () =>
    createCalendar({
      file: join(folder, 'data.sqlite'),
      now: () => current,
      schedule: { set() {}, cancel() {} },
      notifications: { raise: (card) => raised.push(card) },
    });
  const first = boot();
  await first.tools.calendar_create(input);
  await first.lifecycle.shutdown();
  current = startMs;
  for (let i = 0; i < 2; i++) {
    const app = boot();
    await app.lifecycle.startup();
    assert.equal(app.tools.calendar_events({ startMs, endMs }).events.length, 1);
    await app.lifecycle.shutdown();
  }
  assert.equal(raised.length, 1);
});

test('private changes can be undone without a card and undo cannot cross revisions', async (t) => {
  const { tools } = open(t);
  const a = await tools.calendar_create(input);
  const first = tools.calendar_list().undo;
  const b = await tools.calendar_edit({ id: a.id, revision: a.revision, title: 'Changed' });
  await assert.rejects(tools.calendar_undo(first), /changed/);
  await tools.calendar_undo(tools.calendar_list().undo);
  const [restored] = tools.calendar_events(input).events;
  assert.equal(restored.title, input.title);
  assert.notEqual(restored.revision, b.revision);
  await tools.calendar_delete(restored);
  await tools.calendar_undo(tools.calendar_list().undo);
  assert.equal(tools.calendar_events(input).events.length, 1);
  await tools.calendar_create(input);
  await tools.calendar_undo(tools.calendar_list().undo);
  assert.equal(tools.calendar_events(input).events.length, 1);
});

test('removing guests from an existing meeting still requires a confirmed action', async (t) => {
  const calendar = { id: 'remote', account: 'work', name: 'Work' };
  const meeting = {
    ...input,
    calendarId: 'remote',
    id: 'meeting',
    revision: '1',
    guests: ['guest@example.org'],
  };
  const app = createCalendar({
    file: ':memory:',
    schedule: { set() {}, cancel() {} },
    notifications: { clear() {}, raise() {} },
    now: () => startMs,
    remote: {
      sync(store) {
        store.replace(calendar, { events: [meeting], cursor: null, full: true });
      },
      mutate(c, action, event) {
        return { ...event, revision: '2' };
      },
    },
  });
  t.after(() => app.lifecycle.shutdown());
  const { tools } = app;
  await tools.calendar_sync();
  const identity = { id: meeting.id, revision: meeting.revision };
  const edit = { ...identity, guests: [], notes: 'one\ntwo' };
  await assert.rejects(tools.calendar_edit(edit), /confirm/i);
  await assert.rejects(tools.calendar_delete(identity), /confirm/i);
  await assert.rejects(
    tools.calendar_create({ ...input, calendarId: 'remote', guests: meeting.guests }),
    /confirm/i,
  );
  const { rows } = tools.calendar_update_meeting_preview(edit);
  assert.match(JSON.stringify(rows), /guest@example.org/);
  assert.equal(rows.find((r) => r.label === 'Notes').value, 'one two');
  assert.ok(rows.length <= 12);
  await tools.calendar_update_meeting(edit);
  assert.equal(tools.calendar_list().undo, null);
});

test('startup, sync and reminder wakes carry distinct broker revisions', async (t) => {
  const { lifecycle, wake, wakes, tools } = open(t);
  await lifecycle.startup();
  await wake(wakes[0]);
  await tools.calendar_create(input);
  assert.deepEqual(
    wakes.map((w) => w.id),
    ['sync', 'sync', 'reminders'],
  );
  for (const w of wakes) assert.ok(typeof w.revision === 'string' && w.revision.length);
  assert.equal(new Set(wakes.map((w) => w.revision)).size, wakes.length);
});

test('calendar visibility survives restart and sync without changing availability or Undo', async (t) => {
  const { mkdtempSync, rmSync } = await import('node:fs');
  const { tmpdir } = await import('node:os');
  const { join } = await import('node:path');
  const folder = mkdtempSync(join(tmpdir(), 'calendar-'));
  t.after(() => rmSync(folder, { recursive: true, force: true }));
  const boot = () =>
    createCalendar({
      file: join(folder, 'visibility.sqlite'),
      schedule: { set() {}, cancel() {} },
      notifications: { clear() {}, raise() {} },
      now: () => startMs - 3600000,
      remote: {
        sync(store) {
          for (const id of ['team', 'project']) {
            store.replace({ id, name: id, account: 'Work' }, { events: [], full: true, cursor: null });
          }
        },
      },
    });
  const first = boot();
  try {
    await first.tools.calendar_sync();
    await first.tools.calendar_create(input);
    const previous = first.tools.calendar_list();
    await assert.rejects(
      first.tools.calendar_set_visibility({ calendarIds: ['local', 'missing'], visible: false }),
      /calendar/i,
    );
    assert.deepEqual(first.tools.calendar_list(), previous);
    await first.tools.calendar_set_visibility({ calendarIds: ['local', 'team'], visible: false });
    assert.deepEqual(first.tools.calendar_list().undo, previous.undo);
  } finally {
    await first.lifecycle.shutdown();
  }
  const next = boot();
  t.after(() => next.lifecycle.shutdown());
  const { calendars } = await next.tools.calendar_sync();
  assert.deepEqual(
    calendars.filter((c) => c.hidden).map((c) => c.id),
    ['local', 'team'],
  );
  assert.equal(next.tools.calendar_availability(input).busy.length, 1);
  await next.tools.calendar_set_visibility({ calendarIds: ['team', 'project'], visible: true });
  assert.deepEqual(
    next.tools
      .calendar_list()
      .calendars.filter((c) => c.hidden)
      .map((c) => c.id),
    ['local'],
  );
});

test('first occurrence of a repeating meeting retains its chosen fall-back offset', async (t) => {
  const { tools } = open(t);
  const startMs = Date.parse('2026-11-01T01:15-05:00');
  const endMs = startMs + 1800000;
  await tools.calendar_create({
    ...input,
    startMs,
    endMs,
    timeZone: 'America/New_York',
    repeat: 'WEEKLY',
    until: '2026-11-08',
  });
  const span = { startMs: startMs - 3600000, endMs };
  assert.equal(tools.calendar_events(span).events[0].startMs, startMs);
});

test('calendar_search finds events by title, location, notes and guests with bounds and limit, and calendar_list reports pending invitations', async (t) => {
  const { tools } = open(t);
  await tools.calendar_create({
    calendarId: 'local',
    title: 'Dentist Checkup',
    location: 'Downtown Clinic',
    notes: 'Bring 100% insurance_card',
    startMs,
    endMs,
  });
  await tools.calendar_create({
    calendarId: 'local',
    title: 'Flight to Lisbon',
    location: 'Terminal 2',
    notes: 'Gate B4',
    startMs: startMs + 86400000 * 10,
    endMs: startMs + 86400000 * 10 + 7200000,
  });
  await tools.calendar_create({
    calendarId: 'local',
    title: 'Dentist Follow-up',
    startMs: startMs + 86400000 * 30,
    endMs: startMs + 86400000 * 30 + 3600000,
  });

  // Title, location, literal %/_ in notes (case-insensitive)
  assert.deepEqual(
    tools.calendar_search({ query: 'dentist' }).events.map((e) => e.title),
    ['Dentist Checkup', 'Dentist Follow-up'],
  );
  assert.deepEqual(
    tools.calendar_search({ query: 'terminal 2' }).events.map((e) => e.title),
    ['Flight to Lisbon'],
  );
  assert.deepEqual(
    tools.calendar_search({ query: '100% insurance_card' }).events.map((e) => e.title),
    ['Dentist Checkup'],
  );
  // Limit and date bounds
  assert.equal(tools.calendar_search({ query: 'dentist', limit: 1 }).events.length, 1);
  assert.deepEqual(
    tools
      .calendar_search({
        query: 'dentist',
        startMs: startMs + 86400000,
        endMs: startMs + 86400000 * 40,
      })
      .events.map((e) => e.title),
    ['Dentist Follow-up'],
  );
  // Rejects empty/whitespace query
  assert.throws(() => tools.calendar_search({ query: '   ' }), /Enter a search term/);
  // Hidden calendars are included by default for agents, excluded when includeHidden is false
  await tools.calendar_set_visibility({ calendarIds: ['local'], visible: false });
  assert.equal(tools.calendar_search({ query: 'dentist' }).events.length, 2);
  assert.equal(tools.calendar_search({ query: 'dentist', includeHidden: false }).events.length, 0);
  // Pending invitation count reported in calendar_list
  assert.equal(tools.calendar_list().pendingInvitations, 0);
});

test('reminder bodies show local day and hour in the reader language, never raw ISO UTC', () => {
  const run = (tz, locale, event) =>
    JSON.parse(
      execFileSync(
        process.execPath,
        [
          '--input-type=module',
          '-e',
          `
            const { createCalendar } = await import(${JSON.stringify(new URL('../runtime/calendar.mjs', import.meta.url).href)});
            const event = ${JSON.stringify(event)};
            let now = event.startMs - 15 * 60000;
            const notices = [];
            const app = createCalendar({
              file: ':memory:',
              now: () => now,
              remote: { async sync() {} },
              schedule: { set() {}, cancel() {} },
              notifications: { raise: (item) => notices.push(item), clear() {} },
            });
            await app.tools.calendar_create(event);
            now = event.startMs - 5 * 60000;
            await app.wake({ id: 'reminders' });
            await app.lifecycle.shutdown();
            process.stdout.write(JSON.stringify(notices[0]));
          `,
        ],
        { encoding: 'utf8', env: { ...process.env, TZ: tz, LC_ALL: locale } },
      ),
    );

  const dec29 = Date.UTC(2026, 11, 29, 8, 0, 0);
  const timed = {
    calendarId: 'local',
    title: 'Row 1447 Test Event',
    location: 'Room B',
    startMs: dec29,
    endMs: dec29 + 3600000,
    reminderMinutes: 10,
  };

  const madridEn = run('Europe/Madrid', 'en_US.UTF-8', timed);
  assert.doesNotMatch(madridEn.body, /T\d{2}:\d{2}|Z\b|\bUTC\b/);
  assert.equal(madridEn.body, 'Dec 29, 09:00 · Room B');
  assert.equal(madridEn.itemData.startMs, dec29);
  assert.equal(madridEn.itemData.allDay, false);
  assert.equal(madridEn.itemData.location, 'Room B');

  const madridDe = run('Europe/Madrid', 'de_DE.UTF-8', timed);
  assert.match(madridDe.body, /^29\. Dez\.?,? 09:00 · Room B$/);

  const nyEn = run('America/New_York', 'en_US.UTF-8', timed);
  assert.equal(nyEn.body, 'Dec 29, 03:00 · Room B');

  const allDay = {
    calendarId: 'local',
    title: 'Holiday',
    startMs: Date.UTC(2026, 11, 29),
    endMs: Date.UTC(2026, 11, 30),
    allDay: true,
    reminderMinutes: 10,
  };
  const allDayNy = run('America/New_York', 'en_US.UTF-8', allDay);
  assert.equal(allDayNy.body, 'Dec 29');
  assert.equal(allDayNy.itemData.allDay, true);
});
