// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import test from 'node:test';
import assert from 'node:assert/strict';
import { createCalendar } from '../runtime/calendar.mjs';
import { remoteCalendars } from '../runtime/sync.mjs';
import { Store } from '../runtime/store.mjs';

const google = { host: 'www.googleapis.com', account: 'work', bindingId: 'a', authKind: 'oauth2' };
const start = '2030-01-01T10:00:00Z',
  end = '2030-01-01T11:00:00Z';
const entry = {
  id: 'event',
  etag: 'one',
  summary: 'Planning',
  start: { dateTime: start },
  end: { dateTime: end },
};
function fixture(t, account, pages) {
  const store = new Store(':memory:');
  t.after(() => store.db.close());
  const requests = [];
  let accounts = [account];
  const remote = remoteCalendars(
    async () => accounts,
    async (a, url, options) => {
      requests.push({ url, options });
      const page = pages.shift();
      if (page instanceof Error) throw page;
      if (!page) throw Error('Unexpected request');
      return { text: JSON.stringify(page), headers: {} };
    },
  );
  return {
    store,
    requests,
    remote,
    disconnect: () => {
      accounts = [];
    },
  };
}
test('Google discovery, atomic pagination, removal and disconnect', async (t) => {
  const list = { items: [{ id: 'one', summary: 'Work', accessRole: 'owner' }] };
  const f = fixture(t, google, [
    list,
    { items: [entry], nextSyncToken: 'first' },
    list,
    { items: [{ id: 'event', status: 'cancelled' }], nextPageToken: 'two' },
    Error('offline'),
    list,
    { items: [{ id: 'event', status: 'cancelled' }], nextSyncToken: 'last' },
  ]);
  await f.remote.sync(f.store);
  const cal = f.store.calendars()[1];
  const span = { startMs: Date.parse(start), endMs: Date.parse(end) };
  assert.equal(f.store.range(span)[0].title, 'Planning');
  await assert.rejects(f.remote.sync(f.store));
  assert.equal(f.store.range(span).length, 1);
  assert.equal(f.store.cursor(cal.id).token, 'first');
  assert.match(f.requests[4].url, /syncToken=first.*pageToken=two/);
  await f.remote.sync(f.store);
  assert.deepEqual(f.store.range(span), []);
  f.disconnect();
  await f.remote.sync(f.store);
  assert.equal(f.store.calendars().length, 1);
});
test('Graph follows delta links and sends a conditional edit', async (t) => {
  const list = { value: [{ id: 'id', name: 'Team', canEdit: true, isDefaultCalendar: true }] };
  const item = {
    id: 'event',
    '@odata.etag': 'v1',
    subject: 'Meeting',
    start: { dateTime: start },
    end: { dateTime: end },
    isOrganizer: true,
  };
  const next = 'https://graph.microsoft.com/v1.0/me/calendarView/delta?next';
  const f = fixture(t, { ...google, host: 'graph.microsoft.com' }, [
    list,
    { value: [item], '@odata.deltaLink': next },
    list,
    { value: [], '@odata.deltaLink': next },
    { ...item, subject: 'Edited', '@odata.etag': 'v2' },
  ]);
  await f.remote.sync(f.store);
  await f.remote.sync(f.store);
  assert.match(f.requests[1].url, /me\/calendarView\/delta/);
  assert.equal(f.requests[3].url, next);
  const event = f.store.range({ startMs: Date.parse(start), endMs: Date.parse(end) })[0];
  const edited = await f.remote.mutate(f.store.calendars()[1], 'edit', { ...event, title: 'Edited' });
  assert.equal(edited.title, 'Edited');
  assert.equal(f.requests[4].options.headers['If-Match'], 'v1');
});

import { davProvider } from '../runtime/dav.mjs';
test('CalDAV discovery, conditional writes with an alarm and incremental deletion', async () => {
  const requests = [];
  const data = [
    '<d:response><d:href>/</d:href><d:propstat><d:prop><c:calendar-home-set><d:href>/me/</d:href></c:calendar-home-set></d:prop><d:status>HTTP/1.1 200 OK</d:status></d:propstat></d:response>',
    '<d:response><d:href>/me/home/</d:href><d:propstat><d:prop><d:displayname>Home</d:displayname><d:resourcetype><c:calendar/></d:resourcetype><d:sync-token>v1</d:sync-token></d:prop><d:status>HTTP/1.1 200 OK</d:status></d:propstat></d:response>',
  ];
  const dav = davProvider({ host: 'dav.example.org' }, async (a, url, opts) => {
    requests.push(opts);
    if (opts.method === 'PUT') return { headers: { etag: 'v2' } };
    return {
      text:
        '<d:multistatus xmlns:d="DAV:" xmlns:c="urn:ietf:params:xml:ns:caldav">' +
        data.shift() +
        '</d:multistatus>',
      username: 'user@example.org',
    };
  });
  const [cal] = await dav.list();
  assert.equal(cal.name, 'Home');
  cal.id = 'home';
  const event = await dav.mutate(cal, 'create', {
    title: 'Planning',
    startMs: Date.parse(start),
    endMs: Date.parse(end),
    guests: ['guest@example.org'],
    reminderMinutes: 15,
    location: 'Here',
    notes: '',
  });
  assert.equal(event.reminderMinutes, 15);
  assert.equal(requests[2].headers['If-None-Match'], '*');
  assert.match(requests[2].body, /ATTENDEE;RSVP=TRUE:mailto:guest@example.org/);
  data.push(
    '<d:response><d:href>' +
      event.remoteId +
      '</d:href><d:status>HTTP/1.1 404 Not Found</d:status></d:response><d:sync-token>v3</d:sync-token>',
  );
  const delta = await dav.read(cal, { token: 'v2', expandedAt: Date.now() });
  assert.equal(delta.events[0].id, event.id);
  assert.equal(delta.events[0].deleted, true);
  assert.equal(delta.cursor.token, 'v3');
});

test('Graph secondary calendars use a full paginated calendar view', async (t) => {
  const f = fixture(t, { ...google, host: 'graph.microsoft.com' }, [
    { value: [{ id: 'secondary', name: 'Shared', canEdit: false, isDefaultCalendar: false }] },
    { value: [], '@odata.nextLink': 'https://graph.microsoft.com/next' },
    { value: [] },
  ]);
  await f.remote.sync(f.store);
  assert.match(f.requests[1].url, /calendars\/secondary\/calendarView\?/);
  assert.equal(f.store.calendars()[1].readOnly, true);
});

test('Google invalid sync token rebuilds and invitation reply preserves other attendees', async (t) => {
  const list = { items: [{ id: 'one', summary: 'Work', accessRole: 'owner' }] };
  const attendees = [
    { email: 'self@example.org', self: true, responseStatus: 'needsAction' },
    { email: 'guest@example.org', responseStatus: 'accepted' },
  ];
  const reply = { ...entry, attendees: [{ ...attendees[0], responseStatus: 'accepted' }, attendees[1]] };
  const f = fixture(t, google, [
    list,
    { items: [], nextSyncToken: 'stale' },
    list,
    Object.assign(Error('Gone'), { status: 410 }),
    { items: [{ ...entry, attendees }], nextSyncToken: 'next' },
    reply,
  ]);
  await f.remote.sync(f.store);
  await f.remote.sync(f.store);
  const c = f.store.calendars()[1];
  assert.equal(f.store.cursor(c.id).token, 'next');
  const e = f.store.range({ startMs: Date.parse(start), endMs: Date.parse(end) })[0];
  assert.ok(e.invited);
  const updated = await f.remote.mutate(c, 'respond', { ...e, response: 'accepted' });
  assert.equal(updated.response, 'accepted');
  assert.deepEqual(JSON.parse(f.requests.at(-1).options.body).attendees, reply.attendees);
});

test('transport binds the approved account on the TLS stream only', async () => {
  const { Duplex } = await import('node:stream');
  const { calendarRequest } = await import('../runtime/transport.mjs');
  const writes = [];
  const socket = new Duplex({
    read() {},
    write(data, enc, done) {
      writes.push(data.toString());
      this.push('HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}');
      this.push(null);
      done();
    },
  });
  socket.streamId = 'tls';
  const send = calendarRequest({
    createConnection(options) {
      assert.equal(options.tls, true);
      queueMicrotask(() => socket.emit('secureConnect'));
      return socket;
    },
    bindAccount(input) {
      assert.deepEqual(input, {
        streamId: 'tls',
        accountLabel: 'work',
        expectedBindingId: 'a',
        calendar: true,
      });
      return { placeholder: 'opaque' };
    },
  });
  await assert.rejects(send(google, 'https://other.example.org/'), /outside/);
  const res = await send(google, 'https://www.googleapis.com/calendar/v3/users/me/calendarList');
  assert.equal(res.text, '{}');
  assert.match(writes[0], /Authorization: Bearer opaque/);
});

test('CalDAV series keep moved instances and alarms, pruning cancelled or removed meetings on delta', async (t) => {
  const store = new Store(':memory:');
  t.after(() => store.db.close());
  const cal = { id: 'team', account: 'work', remoteId: 'https://dav.example.org/team/', supportsSync: true };
  const source = [
    'BEGIN:VCALENDAR',
    'VERSION:2.0',
    'BEGIN:VEVENT',
    'UID:weekly',
    'DTSTART:20300101T100000Z',
    'DTEND:20300101T110000Z',
    'RRULE:FREQ=WEEKLY;COUNT=5',
    'EXDATE:20300108T100000Z',
    'SUMMARY:Planning',
    'BEGIN:VALARM',
    'ACTION:DISPLAY',
    'TRIGGER:-PT15M',
    'END:VALARM',
    'END:VEVENT',
    'BEGIN:VEVENT',
    'UID:weekly',
    'RECURRENCE-ID:20300115T100000Z',
    'DTSTART:20300116T120000Z',
    'DTEND:20300116T130000Z',
    'SUMMARY:Moved',
    'END:VEVENT',
    'BEGIN:VEVENT',
    'UID:weekly',
    'RECURRENCE-ID:20300122T100000Z',
    'STATUS:CANCELLED',
    'END:VEVENT',
    'END:VCALENDAR',
    '',
  ].join('\r\n');
  const pages = [source, source.replace('COUNT=5', 'COUNT=4'), null];
  const dav = davProvider(
    { host: 'dav.example.org' },
    async () => {
      const data = pages.shift();
      const props = data
        ? '<d:propstat><d:prop><d:getetag>v1</d:getetag><c:calendar-data>' +
          data +
          '</c:calendar-data></d:prop><d:status>HTTP/1.1 200 OK</d:status></d:propstat>'
        : '<d:status>HTTP/1.1 404 Not Found</d:status>';
      return {
        text:
          '<d:multistatus xmlns:d="DAV:" xmlns:c="urn:ietf:params:xml:ns:caldav"><d:response><d:href>/team/a.ics</d:href>' +
          props +
          '</d:response><d:sync-token>v1</d:sync-token></d:multistatus>',
      };
    },
    () => Date.parse(start),
  );
  const read = async () => store.replace(cal, await dav.read(cal, store.cursor(cal.id)));
  const month = () => store.range({ startMs: Date.parse('2030-01-01'), endMs: Date.parse('2030-02-01') });
  await read();
  assert.deepEqual(
    month().map((e) => [e.title, e.startMs]),
    [
      ['Planning', Date.parse(start)],
      ['Moved', Date.parse('2030-01-16T12:00Z')],
      ['Planning', Date.parse('2030-01-29T10:00Z')],
    ],
  );
  const alerts = [];
  const remind = () =>
    store.remind(
      Date.parse('2030-01-16T11:45Z'),
      { raise: async (a) => alerts.push(a.itemId) },
      { set: async () => {}, cancel: async () => {} },
    );
  await remind();
  assert.deepEqual(alerts, [month()[1].id]);
  await read();
  assert.equal(month().length, 2);
  await remind();
  assert.equal(alerts.length, 1);
  await read();
  assert.deepEqual(month(), []);
});

test('CalDAV recurring wall time crosses DST and the rolling window renews without edits', async () => {
  let now = Date.parse('2030-03-01T00:00Z');
  const source = [
    'BEGIN:VCALENDAR',
    'VERSION:2.0',
    'BEGIN:VEVENT',
    'UID:daily',
    'DTSTART;TZID=America/Los_Angeles:20300309T090000',
    'DTEND;TZID=America/Los_Angeles:20300309T100000',
    'RRULE:FREQ=DAILY',
    'SUMMARY:Check-in',
    'END:VEVENT',
    'END:VCALENDAR',
    '',
  ].join('\r\n');
  const dav = davProvider(
    { host: 'dav.example.org' },
    async (a, url, opts) => {
      assert.match(opts.body, /<d:sync-token><\/d:sync-token>/);
      return {
        text:
          '<d:multistatus xmlns:d="DAV:" xmlns:c="urn:ietf:params:xml:ns:caldav"><d:response><d:href>/team/daily.ics</d:href><d:propstat><d:prop><d:getetag>v1</d:getetag><c:calendar-data>' +
          source +
          '</c:calendar-data></d:prop><d:status>HTTP/1.1 200 OK</d:status></d:propstat></d:response><d:sync-token>v1</d:sync-token></d:multistatus>',
      };
    },
    () => now,
  );
  const c = { id: 'team', remoteId: 'https://dav.example.org/team/', supportsSync: true };
  const first = await dav.read(c);
  assert.equal(first.events[0].startMs, Date.parse('2030-03-09T17:00Z'));
  assert.equal(first.events[1].startMs, Date.parse('2030-03-10T16:00Z'));
  now += 35 * 86400000;
  const next = await dav.read(c, first.cursor);
  assert.equal(next.full, true);
  assert.ok(next.events.at(-1).startMs > first.events.at(-1).startMs);
  assert.equal(next.events[0].id, first.events[0].id);
});

test('empty CalDAV report removes the last item, missing multistatus is still invalid', async (t) => {
  const store = new Store(':memory:');
  t.after(() => store.db.close());
  const cal = { id: 'home', account: 'work', remoteId: 'https://dav.example.org/home/' };
  store.replace(cal, {
    events: [{ id: 'existing', calendarId: 'home', title: 'Only item', startMs: 1, endMs: 2 }],
    full: true,
    cursor: null,
  });
  let text = '<d:multistatus xmlns:d="DAV:"/>';
  const api = davProvider({ host: 'dav.example.org' }, async () => ({ text }));
  const page = await api.read(cal);
  assert.equal(page.full, true);
  assert.deepEqual(page.events, []);
  store.replace(cal, page);
  assert.deepEqual(store.range({ startMs: 0, endMs: 10 }), []);
  text = '<d:error xmlns:d="DAV:"/>';
  await assert.rejects(api.read(cal), /multistatus/);
});

test('browsing outside the initial window loads remote events and preserves out-of-window writes across sync', async (t) => {
  const day = 86400000;
  const now = Date.UTC(2030, 0, 2, 12);
  const pastStart = now - 140 * day;
  const pastEnd = pastStart + 3600000;
  const futureStart = now + 540 * day;
  const futureEnd = futureStart + 3600000;
  const iso = (ms) => new Date(ms).toISOString();

  for (const graph of [false, true]) {
    const account = {
      account: 'Work',
      bindingId: graph ? 'ms' : 'gg',
      authKind: 'oauth2',
      host: graph ? 'graph.microsoft.com' : 'www.googleapis.com',
    };
    const tag = graph ? '@odata.etag' : 'etag';
    const makeItem = (id, title, s, e, rev) =>
      graph
        ? {
            id,
            [tag]: rev,
            subject: title,
            start: { dateTime: iso(s) },
            end: { dateTime: iso(e) },
            isOrganizer: true,
          }
        : {
            id,
            [tag]: rev,
            summary: title,
            start: { dateTime: iso(s) },
            end: { dateTime: iso(e) },
          };
    const items = new Map([
      ['past', makeItem('past', 'Four Months Ago', pastStart, pastEnd, 'v1')],
      ['near', makeItem('near', 'Tomorrow', now + day, now + day + 3600000, 'v1')],
      ['far', makeItem('far', 'Far Existing', futureStart + 3 * day, futureStart + 3 * day + 3600000, 'v1')],
    ]);
    let epoch = 1;
    let offline = false;
    let reads = 0;
    const remote = remoteCalendars(
      async () => [account],
      async (_, url, { method = 'GET', body } = {}) => {
        if (offline) throw Error('OFFLINE');
        const u = new URL(url);
        if (method === 'GET' && u.pathname.endsWith('/calendars')) {
          return {
            text: JSON.stringify({
              value: [{ id: 'sec', name: 'Secondary', canEdit: true, isDefaultCalendar: false }],
            }),
          };
        }
        if (method === 'GET' && u.pathname.endsWith('/calendarList')) {
          return {
            text: JSON.stringify({
              items: [{ id: 'primary', summary: 'Work', accessRole: 'owner' }],
            }),
          };
        }
        if (method === 'GET') {
          reads++;
          const syncToken = u.searchParams.get('syncToken');
          if (syncToken) return { text: JSON.stringify({ items: [], nextSyncToken: String(epoch) }) };
          const s = Date.parse(u.searchParams.get(graph ? 'startDateTime' : 'timeMin'));
          const e = Date.parse(u.searchParams.get(graph ? 'endDateTime' : 'timeMax'));
          const matched = [...items.values()].filter(
            (it) => Date.parse(it.start.dateTime) < e && Date.parse(it.end.dateTime) > s,
          );
          return {
            text: JSON.stringify(graph ? { value: matched } : { items: matched, nextSyncToken: String(epoch) }),
          };
        }
        epoch++;
        const data = JSON.parse(body);
        const id = data.id || 'created-' + epoch;
        const saved = { ...data, id, [tag]: 'v' + epoch, ...(graph ? { isOrganizer: true } : {}) };
        items.set(id, saved);
        return { text: JSON.stringify(saved) };
      },
      () => now,
    );
    const app = createCalendar({
      file: ':memory:',
      remote,
      now: () => now,
      schedule: { set() {}, cancel() {} },
      notifications: { clear() {}, raise() {} },
    });
    t.after(() => app.lifecycle.shutdown());

    await app.tools.calendar_sync();
    const cal = app.tools.calendar_list().calendars[1];
    assert.equal(reads, 1);

    // Past range 4 months ago loads on demand and caches subsequent reads
    const pastSpan = { startMs: pastStart - day, endMs: pastEnd + day };
    const past = (await app.tools.calendar_events(pastSpan)).events;
    assert.deepEqual(
      past.map((e) => e.title),
      ['Four Months Ago'],
    );
    assert.equal(reads, 2);
    const pastAgain = app.tools.calendar_events(pastSpan).events;
    assert.equal(pastAgain.length, 1);
    assert.equal(reads, 2);

    // Availability 18 months ahead fetches the remote range before reporting free/busy
    const farSpan = { startMs: futureStart + 2 * day, endMs: futureStart + 4 * day };
    const avail = await app.tools.calendar_availability(farSpan);
    assert.equal(avail.busy.length, 1);
    assert.equal(reads, 3);

    // Create event 18 months ahead, then run full sync (no delta on Graph secondary) and go offline
    const created = await app.tools.calendar_create({
      calendarId: cal.id,
      title: 'Eighteen Months Ahead',
      startMs: futureStart,
      endMs: futureEnd,
    });
    await app.tools.calendar_sync();
    offline = true;
    const futureSpan = { startMs: futureStart - day, endMs: futureEnd + day };
    const cachedFuture = (await app.tools.calendar_events(futureSpan)).events;
    assert.equal(cachedFuture.length, 1);
    assert.equal(cachedFuture[0].id, created.id);
    assert.equal(cachedFuture[0].title, 'Eighteen Months Ahead');

    // Back online: remote deletion outside initial window is picked up on next view after sync
    offline = false;
    items.delete('far');
    const afterDelete = (await app.tools.calendar_events(farSpan)).events;
    assert.deepEqual(afterDelete, []);
  }
});

test('CalDAV recurring series loads occurrences 18 months ahead on demand and survives sync offline', async (t) => {
  const day = 86400000;
  const now = Date.parse('2030-01-01T12:00:00Z');
  const futureStart = Date.parse('2031-07-01T00:00:00Z');
  const futureEnd = Date.parse('2031-07-15T00:00:00Z');
  let title = 'Weekly Sync';
  let deleted = false;
  let offline = false;
  const makeSource = () =>
    [
      'BEGIN:VCALENDAR',
      'VERSION:2.0',
      'BEGIN:VEVENT',
      'UID:weekly-far',
      'DTSTART:20300101T100000Z',
      'DTEND:20300101T110000Z',
      'RRULE:FREQ=WEEKLY',
      'SUMMARY:' + title,
      'END:VEVENT',
      'END:VCALENDAR',
      '',
    ].join('\r\n');
  let reports = 0;
  let version = 1;
  const remote = remoteCalendars(
    async () => [{ account: 'DAV', bindingId: 'dav', authKind: 'secret', host: 'dav.example.org' }],
    async (_, url, { method = 'GET' } = {}) => {
      if (offline) throw Error('OFFLINE');
      const path = new URL(url).pathname;
      if (method === 'PROPFIND') {
        if (path === '/.well-known/caldav') {
          return {
            text: '<d:multistatus xmlns:d="DAV:" xmlns:c="urn:ietf:params:xml:ns:caldav"><d:response><d:href>/</d:href><d:propstat><d:prop><c:calendar-home-set><d:href>/me/</d:href></c:calendar-home-set></d:prop><d:status>HTTP/1.1 200 OK</d:status></d:propstat></d:response></d:multistatus>',
            username: 'me@example.org',
          };
        }
        return {
          text: '<d:multistatus xmlns:d="DAV:" xmlns:c="urn:ietf:params:xml:ns:caldav"><d:response><d:href>/me/work/</d:href><d:propstat><d:prop><d:displayname>Work</d:displayname><d:resourcetype><c:calendar/></d:resourcetype></d:prop><d:status>HTTP/1.1 200 OK</d:status></d:propstat></d:response></d:multistatus>',
          username: 'me@example.org',
        };
      }
      reports++;
      return {
        text: deleted
          ? '<d:multistatus xmlns:d="DAV:" xmlns:c="urn:ietf:params:xml:ns:caldav"/>'
          : '<d:multistatus xmlns:d="DAV:" xmlns:c="urn:ietf:params:xml:ns:caldav"><d:response><d:href>/me/work/weekly.ics</d:href><d:propstat><d:prop><d:getetag>v' +
            version +
            '</d:getetag><c:calendar-data>' +
            makeSource() +
            '</c:calendar-data></d:prop><d:status>HTTP/1.1 200 OK</d:status></d:propstat></d:response></d:multistatus>',
        username: 'me@example.org',
      };
    },
    () => now,
  );
  const app = createCalendar({
    file: ':memory:',
    remote,
    now: () => now,
    schedule: { set() {}, cancel() {} },
    notifications: { clear() {}, raise() {} },
  });
  t.after(() => app.lifecycle.shutdown());
  await app.tools.calendar_sync();
  assert.equal(reports, 1);
  const futureEvents = (await app.tools.calendar_events({ startMs: futureStart, endMs: futureEnd })).events;
  assert.equal(reports, 2);
  assert.equal(futureEvents.length, 2);
  assert.ok(futureEvents.every((e) => e.title === 'Weekly Sync' && e.startMs >= futureStart && e.startMs < futureEnd));
  // Cached on repeat read
  assert.equal((await app.tools.calendar_events({ startMs: futureStart, endMs: futureEnd })).events.length, 2);
  assert.equal(reports, 2);
  assert.ok(now + 365 * day < futureStart);

  // Subsequent full sync (calendar without sync-token) must preserve future occurrences offline.
  await app.tools.calendar_sync();
  assert.equal(reports, 3);
  offline = true;
  const afterSyncOffline = (await app.tools.calendar_events({ startMs: futureStart, endMs: futureEnd })).events;
  assert.equal(afterSyncOffline.length, 2);
  assert.ok(afterSyncOffline.every((e) => e.title === 'Weekly Sync'));
  assert.equal(reports, 3);

  // Remote edit and deletion also propagate to cached future occurrences on sync and persist offline.
  offline = false;
  title = 'Weekly Sync Updated';
  version = 2;
  await app.tools.calendar_sync();
  offline = true;
  const afterEditOffline = (await app.tools.calendar_events({ startMs: futureStart, endMs: futureEnd })).events;
  assert.equal(afterEditOffline.length, 2);
  assert.ok(afterEditOffline.every((e) => e.title === 'Weekly Sync Updated'));

  offline = false;
  deleted = true;
  await app.tools.calendar_sync();
  offline = true;
  const afterDeleteOffline = (await app.tools.calendar_events({ startMs: futureStart, endMs: futureEnd })).events;
  assert.deepEqual(afterDeleteOffline, []);
});

test('lost-response create 18 months ahead stays uncertain across unrelated range reads and reconciles without duplicate', async (t) => {
  const day = 86400000;
  const now = Date.parse('2030-01-01T12:00:00Z');
  const pastSpan = { startMs: now - 130 * day, endMs: now - 110 * day };
  const futureStart = now + 540 * day;
  const futureEnd = futureStart + 3600000;
  const futureSpan = { startMs: futureStart - day, endMs: futureEnd + day };
  const items = new Map();
  let posts = 0;
  const remote = remoteCalendars(
    async () => [{ account: 'Office', bindingId: 'ms', authKind: 'oauth2', host: 'graph.microsoft.com' }],
    async (_, url, { method = 'GET', body } = {}) => {
      const parsed = new URL(url);
      if (parsed.pathname === '/v1.0/me/calendars') {
        return {
          text: JSON.stringify({
            value: [{ id: 'team', name: 'Team', canEdit: true, isDefaultCalendar: false }],
          }),
        };
      }
      if (method === 'POST') {
        posts++;
        const payload = JSON.parse(body);
        const saved = {
          id: 'created-' + posts,
          '@odata.etag': 'v1',
          transactionId: payload.transactionId,
          subject: payload.subject,
          start: payload.start,
          end: payload.end,
          body: payload.body,
        };
        items.set(saved.id, saved);
        throw Error('connection reset after commit');
      }
      const min = Date.parse(parsed.searchParams.get('startDateTime'));
      const max = Date.parse(parsed.searchParams.get('endDateTime'));
      const value = [...items.values()].filter((item) => {
        const s = Date.parse(item.start.dateTime);
        const e = Date.parse(item.end.dateTime);
        return s < max && e > min;
      });
      return { text: JSON.stringify({ value }) };
    },
    () => now,
  );
  const app = createCalendar({
    file: ':memory:',
    remote,
    now: () => now,
    schedule: { set() {}, cancel() {} },
    notifications: { clear() {}, raise() {} },
  });
  t.after(() => app.lifecycle.shutdown());
  await app.tools.calendar_sync();
  const team = app.tools.calendar_list().calendars.find((c) => c.name === 'Team');
  const draft = {
    calendarId: team.id,
    title: 'Far Future Launch',
    startMs: futureStart,
    endMs: futureEnd,
  };
  await assert.rejects(app.tools.calendar_create(draft), /Sync Calendars before retrying/);
  assert.equal(posts, 1);
  assert.equal(app.tools.calendar_list().uncertain, true);

  // Loading an unrelated range must not clear the pending write's uncertainty.
  await app.tools.calendar_events(pastSpan);
  assert.equal(app.tools.calendar_list().uncertain, true);

  // Syncing fetches the uncovered pending write span and reconciles cleanly.
  await app.tools.calendar_sync();
  assert.equal(app.tools.calendar_list().uncertain, false);
  const loaded = (await app.tools.calendar_events(futureSpan)).events;
  assert.equal(loaded.length, 1);
  assert.equal(loaded[0].title, 'Far Future Launch');

  // Retrying the create recovers the matched item without issuing a duplicate POST.
  const recovered = await app.tools.calendar_create(draft);
  assert.equal(posts, 1);
  assert.equal(recovered.id, loaded[0].id);
});

test('delta sync with transient readRange failure keeps out-of-window pending create and edit uncertain until reconciled', async (t) => {
  const day = 86400000;
  const now = Date.parse('2030-01-01T12:00:00Z');
  const futureStart = now + 540 * day;
  const futureEnd = futureStart + 3600000;
  const futureSpan = { startMs: futureStart - day, endMs: futureEnd + day };
  const items = new Map([
    [
      'far-existing',
      {
        id: 'far-existing',
        etag: '"e1"',
        summary: 'Old title',
        start: { dateTime: new Date(futureStart).toISOString() },
        end: { dateTime: new Date(futureEnd).toISOString() },
      },
    ],
  ]);
  let failRange = false;
  let loseWrite = false;
  let rangeCalls = 0;
  let posts = 0;
  let patches = 0;
  const remote = remoteCalendars(
    async () => [{ account: 'Work', bindingId: 'g', authKind: 'oauth2', host: 'www.googleapis.com' }],
    async (_, url, { method = 'GET', body } = {}) => {
      const parsed = new URL(url);
      if (parsed.pathname.endsWith('/calendarList')) {
        return { text: JSON.stringify({ items: [{ id: 'primary', summary: 'Work', accessRole: 'owner' }] }) };
      }
      if (method === 'POST') {
        posts++;
        const payload = JSON.parse(body);
        const saved = { ...payload, etag: '"c1"' };
        items.set(saved.id, saved);
        if (loseWrite) throw Error('connection reset after commit');
        return { text: JSON.stringify(saved) };
      }
      if (method === 'PATCH') {
        patches++;
        const id = decodeURIComponent(parsed.pathname.split('/').pop());
        const payload = JSON.parse(body);
        const saved = { ...items.get(id), ...payload, etag: '"e2"' };
        items.set(id, saved);
        if (loseWrite) throw Error('connection reset after commit');
        return { text: JSON.stringify(saved) };
      }
      if (parsed.searchParams.has('syncToken')) {
        // Delta sync only tracks the initial [-90d, +365d] window; out-of-window items are absent here.
        return { text: JSON.stringify({ items: [], nextSyncToken: 'tok-2' }) };
      }
      const min = Date.parse(parsed.searchParams.get('timeMin'));
      const max = Date.parse(parsed.searchParams.get('timeMax'));
      const isInitial = min <= now && max >= now;
      if (!isInitial) {
        rangeCalls++;
        if (failRange) throw Object.assign(Error('Service unavailable'), { status: 503 });
      }
      const list = [...items.values()].filter((item) => {
        const s = Date.parse(item.start.dateTime);
        const e = Date.parse(item.end.dateTime);
        return s < max && e > min;
      });
      return {
        text: JSON.stringify(isInitial ? { items: list, nextSyncToken: 'tok-1' } : { items: list }),
      };
    },
    () => now,
  );
  const app = createCalendar({
    file: ':memory:',
    remote,
    now: () => now,
    schedule: { set() {}, cancel() {} },
    notifications: { clear() {}, raise() {} },
  });
  t.after(() => app.lifecycle.shutdown());
  await app.tools.calendar_sync();
  const [existing] = (await app.tools.calendar_events(futureSpan)).events;
  assert.equal(existing.title, 'Old title');
  assert.equal(existing.revision, '"e1"');

  // 1. Out-of-window EDIT with lost response, followed by delta sync + transient 503 readRange
  loseWrite = true;
  await assert.rejects(
    app.tools.calendar_edit({ id: existing.id, revision: existing.revision, title: 'New title' }),
    /Sync Calendars before retrying/,
  );
  assert.equal(patches, 1);
  assert.equal(app.tools.view_state().uncertain, true);

  failRange = true;
  await assert.rejects(app.tools.calendar_sync(), /could not sync/);
  assert.equal(app.tools.view_state().uncertain, true);

  // Next healthy Sync must still read +540d and reconcile the updated title & revision.
  failRange = false;
  const callsBeforeEditRecovery = rangeCalls;
  await app.tools.calendar_sync();
  assert.ok(rangeCalls > callsBeforeEditRecovery);
  assert.equal(app.tools.view_state().uncertain, false);
  const [afterEdit] = (await app.tools.calendar_events(futureSpan)).events;
  assert.equal(afterEdit.title, 'New title');
  assert.equal(afterEdit.revision, '"e2"');

  // 2. Out-of-window CREATE with lost response, followed by delta sync + transient 503 readRange
  const work = app.tools.calendar_list().calendars.find((c) => c.name === 'Work');
  const draft = {
    calendarId: work.id,
    title: 'Far Delta Create',
    startMs: futureStart + 7200000,
    endMs: futureEnd + 7200000,
  };
  await assert.rejects(app.tools.calendar_create(draft), /Sync Calendars before retrying/);
  assert.equal(posts, 1);
  assert.equal(app.tools.view_state().uncertain, true);

  failRange = true;
  await assert.rejects(app.tools.calendar_sync(), /could not sync/);
  assert.equal(app.tools.view_state().uncertain, true);

  // Next healthy Sync reconciles the create and retrying returns it without a duplicate POST.
  failRange = false;
  await app.tools.calendar_sync();
  assert.equal(app.tools.view_state().uncertain, false);
  const recovered = await app.tools.calendar_create(draft);
  assert.equal(posts, 1);
  assert.equal(recovered.title, 'Far Delta Create');
});

test('row 2517: CalDAV create, edit, and sync preserve repeat, travelMinutes, url, and secondReminderMinutes', async (t) => {
  const davAccount = { host: 'dav.example.org', account: 'work-dav', bindingId: 'b1', authKind: 'secret' };
  const items = new Map();
  let seq = 0;
  let lastPutBody = '';
  const remote = remoteCalendars(
    async () => [davAccount],
    async (_account, url, { method = 'GET', body = '' } = {}) => {
      if (method === 'PROPFIND' && url.endsWith('/.well-known/caldav')) {
        return {
          text:
            '<d:multistatus xmlns:d="DAV:" xmlns:c="urn:ietf:params:xml:ns:caldav">' +
            '<d:response><d:href>/</d:href><d:propstat><d:prop><c:calendar-home-set><d:href>/me/</d:href></c:calendar-home-set></d:prop><d:status>HTTP/1.1 200 OK</d:status></d:propstat></d:response>' +
            '</d:multistatus>',
          username: 'alice@example.org',
        };
      }
      if (method === 'PROPFIND' && url.endsWith('/me/')) {
        return {
          text:
            '<d:multistatus xmlns:d="DAV:" xmlns:c="urn:ietf:params:xml:ns:caldav">' +
            '<d:response><d:href>/me/work/</d:href><d:propstat><d:prop><d:displayname>Work DAV</d:displayname><d:resourcetype><c:calendar/></d:resourcetype></d:prop><d:status>HTTP/1.1 200 OK</d:status></d:propstat></d:response>' +
            '</d:multistatus>',
          username: 'alice@example.org',
        };
      }
      if (method === 'REPORT') {
        const responses = [...items.entries()]
          .map(
            ([href, { etag, ics }]) =>
              `<d:response><d:href>${href}</d:href><d:propstat><d:prop><d:getetag>${etag}</d:getetag><c:calendar-data>${ics}</c:calendar-data></d:prop><d:status>HTTP/1.1 200 OK</d:status></d:propstat></d:response>`,
          )
          .join('');
        return {
          text: `<d:multistatus xmlns:d="DAV:" xmlns:c="urn:ietf:params:xml:ns:caldav">${responses}</d:multistatus>`,
          username: 'alice@example.org',
        };
      }
      if (method === 'PUT') {
        lastPutBody = body;
        const etag = `etag-${++seq}`;
        items.set(new URL(url).pathname, { etag, ics: body });
        return { headers: { etag }, text: '' };
      }
      if (method === 'DELETE') {
        items.delete(new URL(url).pathname);
        return { headers: {}, text: '' };
      }
      throw Error(`Unexpected ${method} ${url}`);
    },
    () => Date.parse('2030-01-01T00:00:00Z'),
  );
  const app = createCalendar({
    file: ':memory:',
    remote,
    now: () => Date.parse('2030-01-01T00:00:00Z'),
    schedule: { set() {}, cancel() {} },
    notifications: { clear() {}, raise() {} },
  });
  t.after(() => app.lifecycle.shutdown());

  await app.tools.calendar_sync();
  const davCal = app.tools.calendar_list().calendars.find((c) => c.name === 'Work DAV');
  assert.ok(davCal?.supportsOptions, 'CalDAV calendar must advertise supportsOptions');

  const created = await app.tools.calendar_create({
    calendarId: davCal.id,
    title: 'Weekly Sync',
    startMs: Date.parse('2030-01-01T10:00:00Z'),
    endMs: Date.parse('2030-01-01T11:00:00Z'),
    repeat: 'WEEKLY',
    until: '2030-01-22',
    travelMinutes: 30,
    url: 'https://example.org/sync',
    reminderMinutes: 15,
    secondReminderMinutes: 60,
  });
  assert.match(lastPutBody, /RRULE:FREQ=WEEKLY;UNTIL=20300122T235959Z/);
  assert.match(lastPutBody, /X-APPLE-TRAVEL-DURATION;VALUE=DURATION:PT30M/);
  assert.match(lastPutBody, /URL:https:\/\/example\.org\/sync/);
  assert.equal((lastPutBody.match(/BEGIN:VALARM/g) ?? []).length, 2);
  assert.equal(created.repeat, 'WEEKLY');
  assert.equal(created.until, '2030-01-22');
  assert.equal(created.travelMinutes, 30);
  assert.equal(created.url, 'https://example.org/sync');
  assert.equal(created.reminderMinutes, 15);
  assert.equal(created.secondReminderMinutes, 60);

  const span = { startMs: Date.parse('2030-01-01T00:00:00Z'), endMs: Date.parse('2030-02-01T00:00:00Z') };
  assert.equal(app.tools.calendar_events(span).events.length, 4);

  // Sync round-trip preserves all 4 fields and produces zero duplicates.
  await app.tools.calendar_sync();
  const synced = app.tools.calendar_events(span).events;
  assert.equal(synced.length, 4);
  assert.equal(synced[0].travelMinutes, 30);
  assert.equal(synced[0].url, 'https://example.org/sync');
  assert.equal(synced[0].reminderMinutes, 15);
  assert.equal(synced[0].secondReminderMinutes, 60);
  assert.equal(synced[0].repeat, 'WEEKLY');
  assert.equal(synced[0].until, '2030-01-22');

  // Availability includes travel time for CalDAV events.
  const avail = app.tools.calendar_availability({
    startMs: Date.parse('2030-01-01T09:00:00Z'),
    endMs: Date.parse('2030-01-01T12:00:00Z'),
  });
  assert.equal(avail.busy[0].startMs, Date.parse('2030-01-01T09:30:00Z'));

  // Editing the master updates all fields on the CalDAV server cleanly.
  const edited = await app.tools.calendar_edit({
    id: synced[0].id,
    revision: synced[0].revision,
    title: 'Weekly Sync Updated',
    travelMinutes: 15,
    url: 'https://example.org/updated',
    secondReminderMinutes: 30,
  });
  assert.equal(edited.title, 'Weekly Sync Updated');
  assert.equal(edited.travelMinutes, 15);
  assert.equal(edited.url, 'https://example.org/updated');
  assert.equal(edited.secondReminderMinutes, 30);
  assert.match(lastPutBody, /X-APPLE-TRAVEL-DURATION;VALUE=DURATION:PT15M/);
  assert.match(lastPutBody, /URL:https:\/\/example\.org\/updated/);
});

test('row 2517: CalDAV keeps complex bounded RRULEs read-only and preserves wall-clock timezone across DST', async (t) => {
  const account = {
    account: 'alice-dav-tz',
    host: 'dav.example.org',
    bindingId: 'vb-dav-tz',
    authKind: 'secret',
  };
  const items = new Map([
    [
      'https://dav.example.org/cal/work/complex.ics',
      {
        etag: '"c1"',
        ics: [
          'BEGIN:VCALENDAR',
          'VERSION:2.0',
          'BEGIN:VEVENT',
          'UID:complex-1',
          'DTSTART:20300304T090000Z',
          'DTEND:20300304T100000Z',
          'SUMMARY:Biweekly Mon/Wed',
          'RRULE:FREQ=WEEKLY;INTERVAL=2;BYDAY=MO,WE;UNTIL=20300401T235959Z',
          'END:VEVENT',
          'END:VCALENDAR',
        ].join('\r\n'),
      },
    ],
  ]);
  let putCount = 0;
  let lastPutBody = '';
  const remote = remoteCalendars(
    async () => [account],
    async (_, url, { method = 'GET', body } = {}) => {
      const u = new URL(url);
      if (method === 'PROPFIND' && u.pathname === '/.well-known/caldav') {
        return {
          username: 'alice@example.org',
          text: `<?xml version="1.0"?><d:multistatus xmlns:d="DAV:" xmlns:c="urn:ietf:params:xml:ns:caldav"><d:response><d:href>/</d:href><d:propstat><d:prop><d:current-user-principal><d:href>/p/</d:href></d:current-user-principal></d:prop><d:status>HTTP/1.1 200 OK</d:status></d:propstat></d:response></d:multistatus>`,
        };
      }
      if (method === 'PROPFIND' && u.pathname === '/p/') {
        return {
          username: 'alice@example.org',
          text: `<?xml version="1.0"?><d:multistatus xmlns:d="DAV:" xmlns:c="urn:ietf:params:xml:ns:caldav"><d:response><d:href>/p/</d:href><d:propstat><d:prop><c:calendar-home-set><d:href>/cal/</d:href></c:calendar-home-set></d:prop><d:status>HTTP/1.1 200 OK</d:status></d:propstat></d:response></d:multistatus>`,
        };
      }
      if (method === 'PROPFIND' && u.pathname === '/cal/') {
        return {
          username: 'alice@example.org',
          text: `<?xml version="1.0"?><d:multistatus xmlns:d="DAV:" xmlns:c="urn:ietf:params:xml:ns:caldav"><d:response><d:href>/cal/work/</d:href><d:propstat><d:prop><d:displayname>Work DAV</d:displayname><d:resourcetype><d:collection/><c:calendar/></d:resourcetype><c:supported-calendar-component-set><c:comp name="VEVENT"/></c:supported-calendar-component-set><d:current-user-privilege-set><d:privilege><d:write/></d:privilege></d:current-user-privilege-set></d:prop><d:status>HTTP/1.1 200 OK</d:status></d:propstat></d:response></d:multistatus>`,
        };
      }
      if (method === 'REPORT') {
        const xmlItems = [...items.entries()]
          .map(
            ([href, it]) =>
              `<d:response><d:href>${new URL(href).pathname}</d:href><d:propstat><d:prop><d:getetag>${it.etag}</d:getetag><c:calendar-data>${it.ics.replaceAll('&', '&amp;').replaceAll('<', '&lt;')}</c:calendar-data></d:prop><d:status>HTTP/1.1 200 OK</d:status></d:propstat></d:response>`,
          )
          .join('');
        return {
          username: 'alice@example.org',
          text: `<?xml version="1.0"?><d:multistatus xmlns:d="DAV:" xmlns:c="urn:ietf:params:xml:ns:caldav">${xmlItems}</d:multistatus>`,
        };
      }
      if (method === 'PUT') {
        putCount++;
        lastPutBody = body;
        const etag = `"v${putCount}"`;
        items.set(url, { etag, ics: body });
        return { username: 'alice@example.org', headers: { etag }, text: '' };
      }
      throw Error(`Unexpected ${method} ${url}`);
    },
    () => Date.parse('2030-03-01T00:00:00Z'),
  );
  const app = createCalendar({
    file: ':memory:',
    remote,
    now: () => Date.parse('2030-03-01T00:00:00Z'),
    schedule: { set() {}, cancel() {} },
    notifications: { clear() {}, raise() {} },
  });
  t.after(() => app.lifecycle.shutdown());

  await app.tools.calendar_sync();
  const davCal = app.tools.calendar_list().calendars.find((c) => c.name === 'Work DAV');
  const marchSpan = {
    startMs: Date.parse('2030-03-01T00:00:00Z'),
    endMs: Date.parse('2030-04-05T00:00:00Z'),
  };

  // Bounded nontrivial RRULE (INTERVAL=2;BYDAY=MO,WE) stays read-only so editing cannot drop constraints.
  const complexOccs = app.tools
    .calendar_events(marchSpan)
    .events.filter((e) => e.title === 'Biweekly Mon/Wed');
  assert.ok(complexOccs.length >= 4);
  assert.ok(complexOccs.every((e) => e.readOnly === true));
  await assert.rejects(
    app.tools.calendar_edit({
      id: complexOccs[0].id,
      revision: complexOccs[0].revision,
      title: 'Overwritten',
    }),
    /Change this recurring event in its source calendar/i,
  );

  // Weekly 09:00 America/New_York series across spring DST (2030-03-10):
  // 2030-03-04 09:00 EST = 14:00Z; 2030-03-11 09:00 EDT = 13:00Z; 2030-03-18 09:00 EDT = 13:00Z.
  const nyCreated = await app.tools.calendar_create({
    calendarId: davCal.id,
    title: 'NY Morning Standup',
    startMs: Date.parse('2030-03-04T14:00:00Z'),
    endMs: Date.parse('2030-03-04T15:00:00Z'),
    timeZone: 'America/New_York',
    repeat: 'WEEKLY',
    until: '2030-03-18',
  });
  assert.match(lastPutBody, /DTSTART;TZID=America\/New_York:20300304T090000/);
  assert.match(lastPutBody, /DTEND;TZID=America\/New_York:20300304T100000/);
  assert.match(lastPutBody, /RRULE:FREQ=WEEKLY;UNTIL=20300319T035959Z/);
  assert.equal(nyCreated.timeZone, 'America/New_York');
  assert.equal(nyCreated.until, '2030-03-18');

  await app.tools.calendar_sync();
  const nySynced = app.tools
    .calendar_events(marchSpan)
    .events.filter((e) => e.title === 'NY Morning Standup');
  assert.deepEqual(
    nySynced.map((e) => new Date(e.startMs).toISOString()),
    ['2030-03-04T14:00:00.000Z', '2030-03-11T13:00:00.000Z', '2030-03-18T13:00:00.000Z'],
  );
  assert.equal(nySynced[0].timeZone, 'America/New_York');
  assert.equal(nySynced[0].until, '2030-03-18');
  assert.equal(nySynced[0].readOnly, undefined);

  // Positive-offset zone (Asia/Tokyo, UTC+9): 20:00 JST on the final day must survive round-trip sync.
  await app.tools.calendar_create({
    calendarId: davCal.id,
    title: 'Tokyo Evening Sync',
    startMs: Date.parse('2030-03-04T11:00:00Z'),
    endMs: Date.parse('2030-03-04T12:00:00Z'),
    timeZone: 'Asia/Tokyo',
    repeat: 'WEEKLY',
    until: '2030-03-18',
  });
  assert.match(lastPutBody, /DTSTART;TZID=Asia\/Tokyo:20300304T200000/);
  assert.match(lastPutBody, /RRULE:FREQ=WEEKLY;UNTIL=20300318T145959Z/);
  await app.tools.calendar_sync();
  const tokyoSynced = app.tools
    .calendar_events(marchSpan)
    .events.filter((e) => e.title === 'Tokyo Evening Sync');
  assert.deepEqual(
    tokyoSynced.map((e) => new Date(e.startMs).toISOString()),
    ['2030-03-04T11:00:00.000Z', '2030-03-11T11:00:00.000Z', '2030-03-18T11:00:00.000Z'],
  );
  assert.equal(tokyoSynced[0].timeZone, 'Asia/Tokyo');
  assert.equal(tokyoSynced[0].until, '2030-03-18');
});
