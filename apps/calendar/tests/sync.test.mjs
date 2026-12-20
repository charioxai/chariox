import test from 'node:test';
import assert from 'node:assert/strict';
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
