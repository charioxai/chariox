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
  const delta = await dav.read(cal, { token: 'v2' });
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
