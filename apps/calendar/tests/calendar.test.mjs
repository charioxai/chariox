import { test } from 'node:test';
import assert from 'node:assert/strict';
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

test('calendar_people searches shared contacts and degrades cleanly without contacts', async (t) => {
  const manifest = JSON.parse(
    (await import('node:fs')).readFileSync(new URL('../app.json', import.meta.url), 'utf8'),
  );
  assert.equal(manifest.capabilities.contacts, 'read');
  assert.equal(groupOf('calendar_people'), 'people');

  const queries = [];
  const withContacts = createCalendar({
    file: ':memory:',
    now: () => startMs - 3600000,
    remote: { async sync() {} },
    schedule: { set() {}, cancel() {} },
    notifications: { raise() {}, clear() {} },
    contacts: {
      async search(query, limit) {
        queries.push({ query, limit });
        return [
          {
            id: 'c-1',
            name: 'Person A',
            emails: [{ address: 'person-a@example.test', label: 'work' }],
          },
          {
            id: 'c-2',
            name: 'Person Without Email',
            emails: [],
          },
          {
            id: 'c-3',
            name: 'Person B',
            emails: [
              { address: 'person-b@example.test', label: 'home' },
              { address: 'person-b-alt@example.test', label: 'work' },
            ],
          },
        ];
      },
    },
  });
  t.after(() => withContacts.lifecycle.shutdown());

  assert.ok(
    withContacts.tools.view_actions().some((action) => action.name === 'calendar_people'),
    'calendar_people must be exposed in ui-actions for invitee autocomplete',
  );
  const found = await withContacts.tools.calendar_people({ query: 'Person' });
  assert.deepEqual(queries, [{ query: 'Person', limit: 20 }]);
  assert.deepEqual(found, {
    people: [
      { name: 'Person A', address: 'person-a@example.test' },
      { name: 'Person B', address: 'person-b@example.test' },
      { name: 'Person B', address: 'person-b-alt@example.test' },
    ],
  });

  // Calendar keeps working cleanly when contacts is absent or throws.
  const withoutContacts = open(t);
  assert.deepEqual(await withoutContacts.tools.calendar_people({ query: 'Person' }), {
    people: [],
  });
  const failingContacts = createCalendar({
    file: ':memory:',
    now: () => startMs - 3600000,
    remote: { async sync() {} },
    schedule: { set() {}, cancel() {} },
    notifications: { raise() {}, clear() {} },
    contacts: {
      async search() {
        throw Object.assign(Error('address book unavailable'), { code: 'BOOK_MISSING' });
      },
    },
  });
  t.after(() => failingContacts.lifecycle.shutdown());
  assert.deepEqual(await failingContacts.tools.calendar_people({ query: 'Person' }), {
    people: [],
  });
});

test('row 1447: unbounded calendar_search prefers upcoming matches over older history', async (t) => {
  const { tools } = open(t);
  // Create 55 old matching events before now, plus 2 upcoming matches.
  for (let i = 1; i <= 55; i++) {
    const oldStart = startMs - (i + 1) * 86400000;
    await tools.calendar_create({
      calendarId: 'local',
      title: `Retro #${i}`,
      startMs: oldStart,
      endMs: oldStart + 3600000,
    });
  }
  await tools.calendar_create({
    calendarId: 'local',
    title: 'Retro Next Week',
    startMs: startMs + 7 * 86400000,
    endMs: startMs + 7 * 86400000 + 3600000,
  });
  await tools.calendar_create({
    calendarId: 'local',
    title: 'Retro Today',
    startMs,
    endMs,
  });
  const found = tools.calendar_search({ query: 'retro', limit: 50 }).events.map((e) => e.title);
  assert.equal(found[0], 'Retro Today', 'nearest upcoming match must appear first');
  assert.equal(found[1], 'Retro Next Week', 'later upcoming match must not be truncated by 50+ past matches');
  assert.equal(found.length, 50);
});

test('row 1447: repeating events support changing or deleting this event only vs this and future events', async (t) => {
  const { tools } = open(t);
  await tools.calendar_create({
    ...input,
    title: 'Weekly Sync',
    repeat: 'WEEKLY',
    until: '2030-04-26',
    timeZone: 'UTC',
  });
  const span = { startMs: startMs - 86400000, endMs: startMs + 30 * 86400000 };
  const initial = tools.calendar_events(span).events;
  assert.equal(initial.length, 4, '4 weekly occurrences created');

  // 1. Edit ONLY the 2nd occurrence (scope: "this"): detaches it without changing 1st, 3rd, or 4th.
  const second = initial[1];
  await tools.calendar_edit({
    id: second.id,
    revision: second.revision,
    title: 'Special Sync',
    scope: 'this',
  });
  const afterThisEdit = tools.calendar_events(span).events;
  assert.deepEqual(
    afterThisEdit.map((e) => e.title),
    ['Weekly Sync', 'Special Sync', 'Weekly Sync', 'Weekly Sync'],
  );

  // 2. Edit the 3rd occurrence for THIS AND FUTURE (scope: "future"): leaves 1st and 2nd untouched, updates 3rd and 4th.
  const third = afterThisEdit[2];
  await tools.calendar_edit({
    id: third.id,
    revision: third.revision,
    title: 'Renamed Sync',
    repeat: 'WEEKLY',
    until: '2030-04-26',
    scope: 'future',
  });
  const afterFutureEdit = tools.calendar_events(span).events;
  assert.deepEqual(
    afterFutureEdit.map((e) => e.title),
    ['Weekly Sync', 'Special Sync', 'Renamed Sync', 'Renamed Sync'],
  );

  // 3. Delete ONLY the 4th occurrence (scope: "this"): leaves 1st, 2nd, 3rd intact.
  const fourth = afterFutureEdit[3];
  await tools.calendar_delete({ id: fourth.id, revision: fourth.revision, scope: 'this' });
  assert.deepEqual(
    tools.calendar_events(span).events.map((e) => e.title),
    ['Weekly Sync', 'Special Sync', 'Renamed Sync'],
  );

  // 4. Delete THIS AND FUTURE from the 1st occurrence (scope: "future"): removes remaining occurrences of original series (1st), leaving detached 2nd and split 3rd.
  const remaining = tools.calendar_events(span).events;
  await tools.calendar_delete({ id: remaining[0].id, revision: remaining[0].revision, scope: 'future' });
  assert.deepEqual(
    tools.calendar_events(span).events.map((e) => e.title),
    ['Special Sync', 'Renamed Sync'],
  );
});

test('row 1447: rebuilding a surviving original series preserves detached occurrences, deletions, and future split truncation', async (t) => {
  const { tools } = open(t);
  await tools.calendar_create({
    calendarId: 'local',
    startMs,
    endMs,
    title: 'Weekly Sync',
    repeat: 'WEEKLY',
    until: '2030-05-03',
    timeZone: 'UTC',
  });
  const span = { startMs: startMs - 86400000, endMs: startMs + 40 * 86400000 };
  const initial = tools.calendar_events(span).events;
  assert.equal(initial.length, 5, '5 weekly occurrences created (Apr 5, 12, 19, 26, May 3)');

  // 1. Detach 2nd (Apr 12) with scope: this — must receive a new non-colliding ID.
  const originalSecondId = initial[1].id;
  const detached = await tools.calendar_edit({
    id: initial[1].id,
    revision: initial[1].revision,
    title: 'One-Off Sync',
    scope: 'this',
  });
  assert.notEqual(detached.id, originalSecondId, 'detached later occurrence must get a fresh non-deterministic ID');

  // 2. Delete 3rd (Apr 19) with scope: this.
  const afterDetach = tools.calendar_events(span).events;
  await tools.calendar_delete({ id: afterDetach[2].id, revision: afterDetach[2].revision, scope: 'this' });

  // 3. Split 4th (Apr 26 + May 3) with scope: future — must truncate the earlier series before Apr 26.
  const afterDelete = tools.calendar_events(span).events;
  assert.deepEqual(
    afterDelete.map((e) => e.title),
    ['Weekly Sync', 'One-Off Sync', 'Weekly Sync', 'Weekly Sync'],
  );
  await tools.calendar_edit({
    id: afterDelete[2].id,
    revision: afterDelete[2].revision,
    title: 'Split Tail',
    repeat: 'WEEKLY',
    until: '2030-05-03',
    scope: 'future',
  });

  // 4. Rename the surviving original root (Apr 5) with scope: future without changing its dates/until.
  const beforeRootEdit = tools.calendar_events(span).events;
  await tools.calendar_edit({
    id: beforeRootEdit[0].id,
    revision: beforeRootEdit[0].revision,
    title: 'Renamed Root',
    scope: 'future',
  });
  const afterRootFutureEdit = tools.calendar_events(span).events;
  assert.deepEqual(
    afterRootFutureEdit.map((e) => e.title),
    ['Renamed Root', 'One-Off Sync', 'Split Tail', 'Split Tail'],
    'rebuilding surviving root must preserve detached One-Off Sync, keep deleted Apr 19 absent, and not overlap Split Tail',
  );

  // 5. Also verify a second series where 1st + 2nd survive before a 3rd-occurrence split, then 1st is edited with scope: all.
  const start2 = Date.UTC(2030, 5, 3, 10);
  await tools.calendar_create({
    calendarId: 'local',
    startMs: start2,
    endMs: start2 + 3600000,
    title: 'Standup',
    repeat: 'WEEKLY',
    until: '2030-06-24',
    timeZone: 'UTC',
  });
  const span2 = { startMs: start2 - 86400000, endMs: start2 + 30 * 86400000 };
  const s2 = tools.calendar_events(span2).events;
  assert.equal(s2.length, 4);
  await tools.calendar_edit({
    id: s2[2].id,
    revision: s2[2].revision,
    title: 'Standup V2',
    repeat: 'WEEKLY',
    until: '2030-06-24',
    scope: 'future',
  });
  const s2BeforeRoot = tools.calendar_events(span2).events;
  await tools.calendar_edit({
    id: s2BeforeRoot[0].id,
    revision: s2BeforeRoot[0].revision,
    title: 'Standup V1',
    scope: 'all',
  });
  assert.deepEqual(
    tools.calendar_events(span2).events.map((e) => e.title),
    ['Standup V1', 'Standup V1', 'Standup V2', 'Standup V2'],
    'editing original root after a future split updates only the truncated pre-split occurrences without overlapping the split series',
  );

  // 6. Exact non-split case: 4 weekly events -> detach 2nd (this) -> delete 3rd (this) -> rename 1st (future):
  // 1st and 4th rename, detached 2nd keeps its one-off title, deleted 3rd stays absent.
  const start3 = Date.UTC(2030, 7, 5, 10);
  await tools.calendar_create({
    calendarId: 'local',
    startMs: start3,
    endMs: start3 + 3600000,
    title: 'Design Crit',
    repeat: 'WEEKLY',
    until: '2030-08-26',
    timeZone: 'UTC',
  });
  const span3 = { startMs: start3 - 86400000, endMs: start3 + 30 * 86400000 };
  const s3 = tools.calendar_events(span3).events;
  assert.equal(s3.length, 4);
  await tools.calendar_edit({ id: s3[1].id, revision: s3[1].revision, title: 'Guest Crit', scope: 'this' });
  const s3AfterDetach = tools.calendar_events(span3).events;
  await tools.calendar_delete({ id: s3AfterDetach[2].id, revision: s3AfterDetach[2].revision, scope: 'this' });
  const s3BeforeRoot = tools.calendar_events(span3).events;
  await tools.calendar_edit({ id: s3BeforeRoot[0].id, revision: s3BeforeRoot[0].revision, title: 'Updated Crit', scope: 'future' });
  assert.deepEqual(
    tools.calendar_events(span3).events.map((e) => e.title),
    ['Updated Crit', 'Guest Crit', 'Updated Crit'],
    'rebuilding surviving root without split preserves detached occurrence and keeps deleted occurrence absent',
  );

  // 7. Deleting remaining series after scoped deletion/detachment and calling Undo preserves exclusions
  //    without duplicating detached dates or restoring deleted dates, and keeps exdates internal.
  const beforeDeleteAll = tools.calendar_events(span3).events;
  const rootBeforeDelete = beforeDeleteAll[0];
  await tools.calendar_delete({ id: rootBeforeDelete.id, revision: rootBeforeDelete.revision, scope: 'all' });
  assert.deepEqual(
    tools.calendar_events(span3).events.map((e) => e.title),
    ['Guest Crit'],
    'deleting the remaining series leaves the detached occurrence intact',
  );
  const undoInfo = tools.calendar_list().undo;
  assert.ok(undoInfo?.changeId);
  const restored = await tools.calendar_undo({ changeId: undoInfo.changeId });
  assert.equal('exdates' in restored, false, 'public undo result must not expose internal exdates');
  const afterUndo = tools.calendar_events(span3).events;
  assert.deepEqual(
    afterUndo.map((e) => ({ title: e.title, day: new Date(e.startMs).toISOString().slice(0, 10) })),
    [
      { title: 'Updated Crit', day: '2030-08-05' },
      { title: 'Guest Crit', day: '2030-08-12' },
      { title: 'Updated Crit', day: '2030-08-26' },
    ],
    'undoing series delete preserves both the detached 2nd date exclusion and deleted 3rd date exclusion',
  );
});

test('row 1447: reminder notices and confirmation previews use screen-friendly local time without ISO Z', async (t) => {
  const raised = [];
  const baseNow = Date.parse('2026-12-29T09:20:00Z'); // 10:20 Europe/Paris
  const { tools, lifecycle, wake } = createCalendar({
    file: ':memory:',
    now: () => baseNow,
    remote: { async sync() {} },
    schedule: { set() {}, cancel() {} },
    notifications: {
      clear() {},
      raise(notice) {
        raised.push(notice);
      },
    },
  });
  t.after(() => lifecycle.shutdown());

  // 1. All-day event today with location -> "Today, all day · Main Hall" (never "2026-12-29T00:00:00.000Z")
  await tools.calendar_create({
    calendarId: 'local',
    title: 'All-Day Release',
    location: 'Main Hall',
    startMs: Date.parse('2026-12-29T00:00:00Z'),
    endMs: Date.parse('2026-12-30T00:00:00Z'),
    allDay: true,
    timeZone: 'Europe/Paris',
    reminderMinutes: 0,
  });

  // 2. Timed event today at 10:30 Europe/Paris (09:30Z) -> "Today 10:30" (no Z, no AM/PM)
  await tools.calendar_create({
    calendarId: 'local',
    title: 'Half-Hour Coffee',
    startMs: Date.parse('2026-12-29T09:30:00Z'),
    endMs: Date.parse('2026-12-29T10:30:00Z'),
    allDay: false,
    timeZone: 'Europe/Paris',
    reminderMinutes: 15,
  });

  // 3. Tomorrow timed event at 08:45 Europe/Paris (07:45Z) with 1-day alert -> "Tomorrow 08:45"
  await tools.calendar_create({
    calendarId: 'local',
    title: 'Morning Sync',
    startMs: Date.parse('2026-12-30T07:45:00Z'),
    endMs: Date.parse('2026-12-30T08:15:00Z'),
    allDay: false,
    timeZone: 'Europe/Paris',
    reminderMinutes: 1440,
  });

  await wake({ id: 'reminders' });
  assert.equal(raised.length, 3, 'all three due reminders fire');
  const allDayNotice = raised.find((n) => n.title === 'All-Day Release');
  const timedNotice = raised.find((n) => n.title === 'Half-Hour Coffee');
  const tomorrowNotice = raised.find((n) => n.title === 'Morning Sync');
  assert.equal(allDayNotice?.body, 'Today, all day · Main Hall');
  assert.equal(timedNotice?.body, 'Today 10:30');
  assert.equal(tomorrowNotice?.body, 'Tomorrow 08:45');
  for (const n of raised) {
    assert.doesNotMatch(n.body, /T\d{2}:\d{2}:\d{2}/, 'notice body must never contain raw ISO timestamp');
    assert.doesNotMatch(n.body, /\bZ\b|AM|PM/, 'notice body must never show Z or 12-hour AM/PM');
  }
});
