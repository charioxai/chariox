import { readFileSync } from 'node:fs';
import test from 'node:test';
import assert from 'node:assert/strict';
import { createCalendar } from '../runtime/calendar.mjs';
import { remoteCalendars } from '../runtime/sync.mjs';
import { groupOf } from './groups.mjs';

const startMs = Date.UTC(2030, 3, 5, 12);
const endMs = startMs + 3600000;
const identity = ({ id, revision }) => ({ id, revision });

async function connected(t, invitation = false) {
  const account = { host: 'www.googleapis.com', bindingId: 'fixture', account: 'Work' };
  const writes = [];
  let item = {
    id: 'one',
    etag: 'initial',
    summary: 'Planning',
    start: { dateTime: new Date(startMs).toISOString() },
    end: { dateTime: new Date(endMs).toISOString() },
    ...(invitation && {
      organizer: { email: 'host@example.org' },
      attendees: [
        { email: 'me@example.org', self: true, responseStatus: 'needsAction' },
        { email: 'another@example.org', responseStatus: 'accepted' },
      ],
    }),
  };
  const remote = remoteCalendars(
    async () => [account],
    async (_, url, options) => {
      if (url.endsWith('calendarList'))
        return { text: JSON.stringify({ items: [{ id: 'work', accessRole: 'owner' }] }) };
      if (options.method === 'GET') return { text: JSON.stringify({ items: [item], nextSyncToken: 'next' }) };
      writes.push({ ...options, url });
      if (options.method === 'DELETE') return { text: '' };
      item = { ...item, ...JSON.parse(options.body), etag: String(writes.length) };
      return { text: JSON.stringify(item) };
    },
  );
  const app = createCalendar({
    file: ':memory:',
    remote,
    now: () => startMs - 1,
    schedule: { set() {}, cancel() {} },
    notifications: { clear() {}, raise() {} },
  });
  t.after(() => app.lifecycle.shutdown());
  const { tools } = app;
  await tools.calendar_sync();
  const [event] = (await tools.calendar_events({ startMs, endMs })).events;
  function preview(name, input) {
    const action = tools.view_actions().find((a) => a.name === name);
    assert.equal(groupOf(name), 'invite');
    const before = writes.length;
    const { rows } = tools[action.confirmationView](input);
    assert.equal(writes.length, before);
    assert.ok(rows.length <= 12 && rows.every(({ value }) => value.length <= 400));
    return rows;
  }
  return { tools, event, writes, preview };
}

test('agent move and delete can each be undone without reusing a deleted version', async (t) => {
  const { tools, event, writes } = await connected(t);
  await tools.calendar_edit({ ...identity(event), startMs: endMs, endMs: endMs + 3600000 });
  assert.equal((await tools.calendar_events({ startMs, endMs })).events.length, 0);
  const restored = await tools.calendar_undo(tools.view_state().undo);
  assert.equal(restored.startMs, startMs);
  assert.equal(restored.endMs, endMs);
  await tools.calendar_delete(identity(restored));
  await tools.calendar_undo(tools.view_state().undo);
  assert.deepEqual(
    writes.map((w) => [w.method, w.headers['If-Match']]),
    [
      ['PATCH', 'initial'],
      ['PATCH', '1'],
      ['DELETE', '2'],
      ['POST', undefined],
    ],
  );
});

test('meeting cards preview complete guest addresses before changes and cancellation', async (t) => {
  const { tools, event, writes, preview } = await connected(t);
  const guests = Array.from({ length: 32 }, (_, i) => 'person-' + i + '@example.org');
  const input = { calendarId: event.calendarId, title: 'Review', startMs, endMs, guests };
  const rows = preview('calendar_invite', input);
  assert.deepEqual(
    rows.filter((r) => r.label === 'Guests').flatMap((r) => r.value.split(', ')),
    guests,
  );
  const update = { ...identity(event), guests };
  await assert.rejects(tools.calendar_edit(update), /confirmed/);
  preview('calendar_update_meeting', update);
  assert.equal(writes.length, 0);
  const meeting = await tools.calendar_update_meeting(update);
  await assert.rejects(tools.calendar_update_meeting(update), /changed/);
  assert.equal(tools.view_state().undo, null);
  const cancel = identity(meeting);
  await assert.rejects(tools.calendar_delete(cancel), /confirmed/);
  preview('calendar_cancel_meeting', cancel);
  assert.equal(writes.length, 1);
  await tools.calendar_cancel_meeting(cancel);
  assert.equal(writes.length, 2);
  assert.equal(tools.view_state().undo, null);
});

test('reply preview names the organizer, response and every attendee sent to Google', async (t) => {
  const { tools, writes, preview } = await connected(t, true);
  const [invite] = tools.calendar_inbox().events;
  const input = { ...identity(invite), response: 'declined' };
  const rows = preview('calendar_respond', input);
  assert.ok(rows.some((r) => r.label === 'Organizer' && r.value === 'host@example.org'));
  assert.ok(rows.some((r) => r.label === 'Response' && r.value === 'declined'));
  assert.equal(writes.length, 0);
  await tools.calendar_respond(input);
  assert.equal(writes.length, 1);
  assert.equal(writes[0].method, 'PATCH');
  assert.equal(new URL(writes[0].url).searchParams.get('sendUpdates'), 'all');
  const { attendees } = JSON.parse(writes[0].body);
  assert.equal(attendees[0].responseStatus, 'declined');
  assert.equal(attendees[1].responseStatus, 'accepted');
  const shown = rows.filter((r) => r.label === 'Guests').flatMap((r) => r.value.split(', '));
  assert.deepEqual(
    shown,
    attendees.map((person) => person.email),
  );
  assert.deepEqual(tools.calendar_inbox().events, []);
  assert.equal(tools.view_state().undo, null);
});

test('long guest lists are reviewed in full for invites, updates and cancellation', async (t) => {
  const { tools, event, writes, preview } = await connected(t);
  const guests = Array.from({ length: 32 }, (_, i) => 'calendar.announcements.team' + i + '@example.org');
  const input = { calendarId: event.calendarId, title: 'Review', startMs, endMs, guests };
  const addresses = (rows, label) =>
    rows.filter((r) => r.label === label).flatMap((r) => r.value.split(', '));
  const recipients = addresses(preview('calendar_invite', input), 'Guests');
  assert.deepEqual(recipients, guests);
  assert.equal(writes.length, 0);
  const meeting = await tools.calendar_invite(input);
  assert.deepEqual(
    JSON.parse(writes[0].body).attendees.map((a) => a.email),
    recipients,
  );
  const update = { ...identity(meeting), guests: [...guests.slice(1), 'new@example.org'] };
  const rows = preview('calendar_update_meeting', update);
  assert.deepEqual(addresses(rows, 'Added'), ['new@example.org']);
  assert.deepEqual(addresses(rows, 'Removed'), [guests[0]]);
  assert.deepEqual(addresses(rows, 'Guests'), guests.slice(1));
  assert.ok(rows.findIndex((r) => r.label === 'Added') < rows.findIndex((r) => r.label === 'Guests'));
  assert.deepEqual(addresses(preview('calendar_cancel_meeting', identity(meeting)), 'Guests'), guests);
  assert.equal(writes.length, 1);
});

test('a guest list too large to review cannot issue a partial confirmation', async (t) => {
  const { event, writes, preview } = await connected(t);
  const guests = Array.from(
    { length: 32 },
    (_, i) => 'person' + i + '@' + 'department.'.repeat(18) + 'example.org',
  );
  const input = { calendarId: event.calendarId, title: 'Review', startMs, endMs, guests };
  assert.throws(() => preview('calendar_invite', input), /smaller.*provider/i);
  assert.equal(writes.length, 0);
});

test('row 1447: agent can pass scope this or future on repeating edit and delete without any confirmation question', async (t) => {
  const app = createCalendar({
    file: ':memory:',
    now: () => startMs - 1,
    schedule: { set() {}, cancel() {} },
    notifications: { clear() {}, raise() {} },
  });
  t.after(() => app.lifecycle.shutdown());
  const { tools } = app;
  const { tools: schemaTools } = JSON.parse(
    readFileSync(new URL('../schemas/tools.json', import.meta.url), 'utf8'),
  );
  const uiActions = tools.view_actions();
  for (const name of ['calendar_edit', 'calendar_delete']) {
    assert.equal(groupOf(name), 'change', `${name} executes directly without a confirmation card`);
    const agentSchema = schemaTools.find((entry) => entry.name === name);
    const uiSchema = uiActions.find((entry) => entry.name === name);
    assert.deepEqual(agentSchema?.inputSchema?.properties?.scope?.enum, ['this', 'future', 'all']);
    assert.deepEqual(uiSchema?.inputSchema?.properties?.scope?.enum, ['this', 'future', 'all']);
    assert.equal(uiSchema?.confirmationView, undefined, `${name} must not ask a confirmation question`);
  }

  await tools.calendar_create({
    calendarId: 'local',
    title: 'Weekly Sync',
    startMs,
    endMs,
    repeat: 'WEEKLY',
    until: '2030-04-26',
    timeZone: 'UTC',
  });
  const span = { startMs: startMs - 86400000, endMs: startMs + 30 * 86400000 };
  const initial = (await tools.calendar_events(span)).events;
  assert.equal(initial.length, 4);

  const editedOne = await tools.calendar_edit({
    ...identity(initial[1]),
    title: 'Agent One-Off',
    scope: 'this',
  });
  assert.equal(editedOne.title, 'Agent One-Off');

  const afterOne = (await tools.calendar_events(span)).events;
  await tools.calendar_edit({
    ...identity(afterOne[2]),
    title: 'Agent Split',
    repeat: 'WEEKLY',
    until: '2030-04-26',
    scope: 'future',
  });
  const afterSplit = (await tools.calendar_events(span)).events;
  assert.deepEqual(
    afterSplit.map((e) => e.title),
    ['Weekly Sync', 'Agent One-Off', 'Agent Split', 'Agent Split'],
  );

  const deletedOne = await tools.calendar_delete({ ...identity(afterSplit[3]), scope: 'this' });
  assert.deepEqual(deletedOne, { deleted: true });

  const beforeFutureDelete = (await tools.calendar_events(span)).events;
  const deletedFuture = await tools.calendar_delete({ ...identity(beforeFutureDelete[0]), scope: 'future' });
  assert.deepEqual(deletedFuture, { deleted: true });
  assert.deepEqual(
    (await tools.calendar_events(span)).events.map((e) => e.title),
    ['Agent One-Off', 'Agent Split'],
  );
});

test('row 1447: meeting confirmation previews format When in local 24h time without ISO Z', async (t) => {
  const { event, preview } = await connected(t);
  const timedRows = preview('calendar_invite', {
    calendarId: event.calendarId,
    title: 'Design Sync',
    startMs: Date.parse('2026-12-29T09:30:00Z'),
    endMs: Date.parse('2026-12-29T10:30:00Z'),
    timeZone: 'Europe/Paris',
    guests: ['teammate@example.org'],
  });
  const timedWhen = timedRows.find((r) => r.label === 'When')?.value ?? '';
  assert.match(timedWhen, /10:30 – 11:30/, 'timed preview uses 24-hour local range');
  assert.doesNotMatch(timedWhen, /T\d{2}:\d{2}|Z\b|AM|PM/);

  const allDayRows = preview('calendar_invite', {
    calendarId: event.calendarId,
    title: 'Company Offsite',
    startMs: Date.parse('2026-12-29T00:00:00Z'),
    endMs: Date.parse('2026-12-30T00:00:00Z'),
    allDay: true,
    timeZone: 'Europe/Paris',
    guests: ['teammate@example.org'],
  });
  const allDayWhen = allDayRows.find((r) => r.label === 'When')?.value ?? '';
  assert.match(allDayWhen, /all day/, 'all-day preview states all day');
  assert.doesNotMatch(allDayWhen, /T\d{2}:\d{2}|Z\b|AM|PM/);
});
