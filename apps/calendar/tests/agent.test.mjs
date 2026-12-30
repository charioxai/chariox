import test from 'node:test';
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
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

test('meeting confirmation previews carry structured timeRange and explicit UTC fallback, never raw ISO', () => {
  const run = (tz, locale, start, end, allDay = false) =>
    JSON.parse(
      execFileSync(
        process.execPath,
        [
          '--input-type=module',
          '-e',
          `
            const { createCalendar } = await import(${JSON.stringify(new URL('../runtime/calendar.mjs', import.meta.url).href)});
            const { remoteCalendars } = await import(${JSON.stringify(new URL('../runtime/sync.mjs', import.meta.url).href)});
            const start = ${start}, end = ${end}, allDay = ${JSON.stringify(allDay)};
            const account = { host: 'www.googleapis.com', bindingId: 'fixture', account: 'Work' };
            const item = {
              id: 'one',
              etag: 'initial',
              summary: 'Planning',
              start: allDay ? { date: new Date(start).toISOString().slice(0, 10) } : { dateTime: new Date(start).toISOString() },
              end: allDay ? { date: new Date(end).toISOString().slice(0, 10) } : { dateTime: new Date(end).toISOString() },
              organizer: { email: 'host@example.org' },
              attendees: [{ email: 'me@example.org', self: true, responseStatus: 'needsAction' }],
            };
            const remote = remoteCalendars(
              async () => [account],
              async (_, url) =>
                url.endsWith('calendarList')
                  ? { text: JSON.stringify({ items: [{ id: 'work', accessRole: 'owner' }] }) }
                  : { text: JSON.stringify({ items: [item], nextSyncToken: 'next' }) },
            );
            const app = createCalendar({
              file: ':memory:',
              remote,
              now: () => start - 3600000,
              schedule: { set() {}, cancel() {} },
              notifications: { clear() {}, raise() {} },
            });
            await app.tools.calendar_sync();
            const [synced] = (await app.tools.calendar_events({ startMs: start, endMs: end })).events;
            const inviteRows = app.tools.calendar_invite_preview({
              calendarId: synced.calendarId,
              title: 'Sync',
              startMs: start,
              endMs: end,
              allDay,
              guests: ['guest@example.org'],
            }).rows;
            const respondRows = app.tools.calendar_respond_preview({
              id: synced.id,
              revision: synced.revision,
              response: 'accepted',
            }).rows;
            await app.lifecycle.shutdown();
            process.stdout.write(JSON.stringify({
              inviteWhen: inviteRows.find((r) => r.label === 'When'),
              respondWhen: respondRows.find((r) => r.label === 'When'),
            }));
          `,
        ],
        { encoding: 'utf8', env: { ...process.env, TZ: tz, LC_ALL: locale } },
      ),
    );

  const s1 = Date.UTC(2026, 11, 29, 8, 0, 0), e1 = Date.UTC(2026, 11, 29, 9, 0, 0);
  const sameDay = run('Europe/Madrid', 'en_US.UTF-8', s1, e1);
  assert.doesNotMatch(sameDay.inviteWhen.value, /T\d{2}:\d{2}|Z\b/);
  assert.equal(sameDay.inviteWhen.value, 'Dec 29, 08:00 – 09:00 UTC');
  assert.deepEqual(sameDay.inviteWhen.timeRange, { startMs: s1, endMs: e1 });
  assert.equal(sameDay.respondWhen.value, 'Dec 29, 08:00 – 09:00 UTC');
  assert.deepEqual(sameDay.respondWhen.timeRange, { startMs: s1, endMs: e1 });

  const s2 = Date.UTC(2026, 11, 29, 23, 30, 0), e2 = Date.UTC(2026, 11, 30, 0, 30, 0);
  const crossDay = run('Europe/Madrid', 'en_US.UTF-8', s2, e2);
  assert.equal(crossDay.inviteWhen.value, 'Dec 29, 23:30 – Dec 30, 00:30 UTC');
  assert.deepEqual(crossDay.inviteWhen.timeRange, { startMs: s2, endMs: e2 });

  const d1 = Date.UTC(2026, 11, 29), d2 = Date.UTC(2026, 11, 30);
  const allDay = run('America/New_York', 'en_US.UTF-8', d1, d2, true);
  assert.equal(allDay.inviteWhen.value, 'Dec 29');
  assert.deepEqual(allDay.inviteWhen.timeRange, { startMs: d1, endMs: d2, allDay: true });
});
