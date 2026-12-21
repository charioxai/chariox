import test from 'node:test';
import assert from 'node:assert/strict';
import { mkdtempSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { EventEmitter } from 'node:events';
import { createCalendar } from '../runtime/calendar.mjs';
import { remoteCalendars } from '../runtime/sync.mjs';
import { calendarRequest } from '../runtime/transport.mjs';

const day = 86400000;
const startMs = Math.floor(Date.now() / day) * day + day + 12 * 3600000;
const endMs = startMs + 3600000;
const span = { startMs: startMs - 1, endMs: endMs + day };
const stamp = (ms) => new Date(ms).toISOString();
const davStamp = (ms) => stamp(ms).replaceAll(/[-:]/g, '').slice(0, 15) + 'Z';
const identity = ({ id, revision }) => ({ id, revision });
const me = 'self@example.invalid';
const guest = 'other@example.invalid';
const host = 'host@example.invalid';
const multi = (entries) => ({
  text:
    '<d:multistatus xmlns:d="DAV:" xmlns:c="urn:ietf:params:xml:ns:caldav">' + entries + '</d:multistatus>',
  username: me,
});
const prop = (path, data) =>
  '<d:response><d:href>' +
  path +
  '</d:href><d:propstat><d:prop>' +
  data +
  '</d:prop><d:status>HTTP/1.1 200 OK</d:status></d:propstat></d:response>';
const asJson = (body) => ({ text: JSON.stringify(body) });

async function connect(
  t,
  kind,
  { invited = false, rewriteHref = false, omitPutEtag = false, extraAccount = null } = {},
) {
  const graph = kind === 'Graph';
  const dav = kind === 'CalDAV';
  const account = {
    account: 'Work',
    bindingId: 'work',
    authKind: dav ? 'secret' : 'oauth2',
    host: dav ? 'dav.example.invalid' : graph ? 'graph.microsoft.com' : 'www.googleapis.com',
  };
  const db = new Map();
  const history = [];
  const transactions = new Map();
  const writes = [];
  const tag = graph ? '@odata.etag' : 'etag';
  const source = graph
    ? {
        subject: 'Original',
        isOrganizer: !invited,
        ...(invited && {
          organizer: { emailAddress: { address: host } },
          responseStatus: { response: 'notResponded' },
          attendees: [
            { emailAddress: { address: me }, status: { response: 'notResponded' } },
            { emailAddress: { address: guest }, status: { response: 'accepted' } },
          ],
        }),
      }
    : {
        summary: 'Original',
        ...(invited && {
          organizer: { email: host },
          attendees: [
            { email: me, self: true, responseStatus: 'needsAction' },
            { email: guest, responseStatus: 'accepted' },
          ],
        }),
      };
  const initial = dav
    ? {
        etag: 'v1',
        data: [
          'BEGIN:VCALENDAR',
          'VERSION:2.0',
          'BEGIN:VEVENT',
          'UID:seed',
          'SUMMARY:Original',
          'DTSTART:' + davStamp(startMs),
          'DTEND:' + davStamp(endMs),
          ...(invited
            ? [
                'ORGANIZER:mailto:' + host,
                'ATTENDEE;PARTSTAT=NEEDS-ACTION:mailto:' + me,
                'ATTENDEE;PARTSTAT=ACCEPTED:mailto:' + guest,
              ]
            : []),
          'END:VEVENT',
          'END:VCALENDAR',
          '',
        ].join('\r\n'),
      }
    : {
        id: 'seed',
        ...source,
        [tag]: 'v1',
        start: { dateTime: stamp(startMs) },
        end: { dateTime: stamp(endMs) },
      };
  const seed = dav ? '/me/work/seed.ics' : 'seed';
  db.set(seed, initial);
  let epoch = 1;
  let offline = false;
  let loss = false;
  let dropBeforeCommit = false;
  const accounts = extraAccount ? [account, extraAccount] : [account];

  const remote = remoteCalendars(
    async () => accounts,
    async (acc, url, { method = 'GET', headers = {}, body } = {}) => {
      if (extraAccount && acc.bindingId === extraAccount.bindingId) throw Error('OTHER_OFFLINE');
      if (offline) throw Error('OFFLINE');
      const path = new URL(url).pathname;
      if (dav && method === 'GET') {
        const entry = db.get(path);
        if (!entry) throw Object.assign(Error('Calendar request failed (404).'), { status: 404 });
        return { text: entry.data, headers: { etag: entry.etag } };
      }
      if (dav && method === 'PROPFIND') {
        if (path === '/.well-known/caldav')
          return multi(prop('/', '<c:calendar-home-set><d:href>/me/</d:href></c:calendar-home-set>'));
        return multi(
          prop(
            '/me/work/',
            '<d:displayname>Work</d:displayname><d:resourcetype><c:calendar/></d:resourcetype>',
          ),
        );
      }
      if (dav && method === 'REPORT') {
        return multi(
          [...db.entries()]
            .map(([href, e]) =>
              prop(
                href,
                '<d:getetag>' +
                  e.etag +
                  '</d:getetag><c:calendar-data><![CDATA[' +
                  e.data +
                  ']]></c:calendar-data>',
              ),
            )
            .join(''),
        );
      }
      if (method === 'GET') {
        if (graph && path.endsWith('/calendars'))
          return asJson({ value: [{ id: 'work', name: 'Work', canEdit: true, isDefaultCalendar: true }] });
        if (!graph && path.endsWith('/calendarList'))
          return asJson({ items: [{ id: 'work', summary: 'Work', accessRole: 'owner' }] });
        const cursor = Number(new URL(url).searchParams.get(graph ? 'delta' : 'syncToken') ?? 0);
        const items = cursor ? history.filter((h) => h.n > cursor).map((h) => h.value) : [...db.values()];
        return asJson(
          graph
            ? {
                value: items,
                '@odata.deltaLink': 'https://graph.microsoft.com/v1.0/me/calendarView/delta?delta=' + epoch,
              }
            : { items, nextSyncToken: String(epoch) },
        );
      }
      if (dropBeforeCommit) {
        dropBeforeCommit = false;
        throw Error('DROPPED_BEFORE_COMMIT');
      }
      const reply = graph && /\/(accept|tentativelyAccept|decline)$/.test(path);
      const create = dav ? method === 'PUT' && headers['If-None-Match'] === '*' : method === 'POST' && !reply;
      const data = dav ? {} : JSON.parse(body || '{}');
      const id = dav
        ? create && rewriteHref
          ? '/me/work/server-' + (epoch + 1) + '.ics'
          : path
        : create
          ? (data.id ?? 'new' + (epoch + 1))
          : decodeURIComponent(path.split('/').at(reply ? -2 : -1));
      const prior = db.get(id);
      if (create && data.transactionId && transactions.has(data.transactionId))
        return asJson(transactions.get(data.transactionId));
      if (create && prior) throw Error('ALREADY_EXISTS');
      if (!create && (!prior || prior[tag] !== headers['If-Match'])) throw Error('STALE_WRITE');
      epoch++;
      const rev = 'v' + epoch;
      writes.push(method);
      if (method === 'DELETE') {
        db.delete(id);
        history.push({
          n: epoch,
          value: graph ? { id, '@removed': { reason: 'deleted' } } : { id, status: 'cancelled' },
        });
        if (loss) {
          loss = false;
          throw Error('RESPONSE_LOST');
        }
        return { text: '' };
      }
      let value;
      if (dav) value = { etag: rev, data: body };
      else if (reply) {
        const status = { accept: 'accepted', tentativelyAccept: 'tentativelyAccepted', decline: 'declined' }[
          path.split('/').at(-1)
        ];
        value = { ...prior, [tag]: rev, responseStatus: { response: status } };
      } else value = { ...prior, ...data, id, [tag]: rev, ...(graph && create ? { isOrganizer: true } : {}) };
      if (data.transactionId) transactions.set(data.transactionId, value);
      db.set(id, value);
      history.push({ n: epoch, value });
      if (loss) {
        loss = false;
        throw Error('RESPONSE_LOST');
      }
      return dav ? { headers: omitPutEtag ? {} : { etag: rev } } : reply ? { text: '' } : asJson(value);
    },
  );

  const dir = mkdtempSync(join(tmpdir(), 'calendar-recovery-'));
  let app;
  async function restart() {
    await app?.lifecycle.shutdown();
    app = createCalendar({
      file: join(dir, 'calendar.sqlite'),
      now: () => startMs - day,
      schedule: { set() {}, cancel() {} },
      notifications: { clear() {}, raise() {} },
      remote,
    });
    return app.tools;
  }
  t.after(async () => {
    await app?.lifecycle.shutdown();
    rmSync(dir, { recursive: true, force: true });
  });
  await restart();
  if (extraAccount) await assert.rejects(app.tools.calendar_sync(), /could not sync/);
  else await app.tools.calendar_sync();
  const calendarId = app.tools.calendar_events(span).events[0].calendarId;
  return {
    tools: () => app.tools,
    rows: () => app.tools.calendar_events(span).events,
    inbox: () => app.tools.calendar_inbox().events,
    undo: () => app.tools.view_state().undo,
    uncertain: () => app.tools.view_state().uncertain,
    restart,
    writes,
    db,
    seed,
    draft: { calendarId, title: 'Follow-up', startMs, endMs },
    lose() {
      loss = true;
    },
    dropBefore() {
      dropBeforeCommit = true;
    },
    offline(value) {
      offline = value;
    },
    remoteRename(fromTitle, toTitle) {
      epoch++;
      const rev = 'v' + epoch;
      for (const [k, v] of db.entries()) {
        if ((graph ? v.subject : v.summary) !== fromTitle) continue;
        const updated = { ...v, [graph ? 'subject' : 'summary']: toTitle, [tag]: rev };
        db.set(k, updated);
        history.push({ n: epoch, value: updated });
        return;
      }
      throw Error('missing remote event ' + fromTitle);
    },
    assertThird() {
      const value = db.get(seed);
      if (dav) assert(value.data.includes('PARTSTAT=ACCEPTED:mailto:' + guest));
      else assert.equal(graph ? value.attendees[1].status.response : value.attendees[1].responseStatus, 'accepted');
    },
  };
}

for (const kind of ['Google', 'Graph', 'CalDAV']) {
  for (const name of ['calendar_create', 'calendar_invite']) {
    test(kind + ' | ' + name + ' reconciles a committed write across restart without duplicates', async (t) => {
      const f = await connect(t, kind);
      const guests = name === 'calendar_invite' ? [guest] : [];
      const input = { ...f.draft, guests };
      if (guests.length) {
        const action = f.tools().view_actions().find((a) => a.name === name);
        assert.equal(action.effect, 'person_confirmed');
        f.tools().calendar_invite_preview(input);
        assert.equal(f.writes.length, 0);
      }
      f.lose();
      await assert.rejects(f.tools()[name](input), /RESPONSE_LOST.*Sync Calendars/);
      assert.equal(f.uncertain(), true);
      await f.restart();
      assert.equal(f.uncertain(), true);
      f.offline(true);
      await assert.rejects(f.tools()[name](input));
      f.offline(false);
      const result = await f.tools()[name](input);
      assert.equal(f.writes.length, 1);
      assert.equal(f.uncertain(), false);
      assert.equal(f.db.size, 2);
      assert.equal(f.rows().filter((e) => e.title === f.draft.title).length, 1);
      assert.equal(f.rows().find((e) => e.title === f.draft.title).id, result.id);
      assert.equal(f.undo(), null);
      // A subsequent identical request is a distinct new event once recovered.
      await f.tools()[name](input);
      assert.equal(f.writes.length, 2);
      assert.equal(f.db.size, 3);
      assert.equal(f.rows().filter((e) => e.title === f.draft.title).length, 2);
    });
  }

  for (const action of ['edit', 'delete']) {
    test(kind + ' | ' + action + ' lost response reconciles on retry without blind resend', async (t) => {
      const f = await connect(t, kind);
      const base = await f.tools().calendar_edit({ ...identity(f.rows()[0]), title: 'Before loss' });
      const previous = f.undo();
      const input = { ...identity(base), ...(action === 'edit' ? { title: 'Recover me' } : {}) };
      f.lose();
      await assert.rejects(f.tools()['calendar_' + action](input), /RESPONSE_LOST.*Sync Calendars/);
      assert.equal(f.uncertain(), true);
      assert.equal(f.rows()[0].title, 'Before loss');
      assert.deepEqual(f.undo(), previous);
      // Retrying before manual sync syncs first and refuses to blind-resend.
      await assert.rejects(f.tools()['calendar_' + action](input), /Event changed/);
      assert.equal(f.writes.length, 2);
      assert.equal(f.uncertain(), false);
      assert.deepEqual(
        f.rows().map((e) => e.title),
        action === 'edit' ? ['Recover me'] : [],
      );
      assert.equal(f.undo(), null);
      await assert.rejects(f.tools().calendar_undo(previous), /changed/);
    });
  }

  test(kind + ' | invitation reply lost response reconciles and preserves third attendee', async (t) => {
    const f = await connect(t, kind, { invited: true });
    const input = { ...identity(f.inbox()[0]), response: 'accepted' };
    f.lose();
    await assert.rejects(f.tools().calendar_respond(input), /RESPONSE_LOST.*Sync Calendars/);
    assert.equal(f.writes.length, 1);
    assert.equal(f.inbox().length, 1);
    assert.equal(f.uncertain(), true);
    await assert.rejects(f.tools().calendar_respond(input), /Event changed/);
    assert.equal(f.writes.length, 1);
    assert.equal(f.uncertain(), false);
    assert.equal(f.inbox().length, 0);
    assert.equal(f.rows()[0].response, 'accepted');
    f.assertThird();
  });

  test(kind + ' | lost response to delete Undo consumes Undo on sync and on direct retry', async (t) => {
    const f = await connect(t, kind);
    await f.tools().calendar_delete(identity(f.rows()[0]));
    const undo = f.undo();
    f.lose();
    await assert.rejects(f.tools().calendar_undo(undo), /RESPONSE_LOST/);
    await f.restart();
    await f.tools().calendar_sync();
    await f.tools().calendar_sync();
    assert.equal(f.undo(), null);
    assert.equal(f.uncertain(), false);
    await assert.rejects(f.tools().calendar_undo(undo), /changed/);
    assert.equal(f.writes.length, 2);
    assert.equal(f.rows().length, 1);

    // Direct retry of delete Undo before manual sync also recovers cleanly without duplicating.
    await f.tools().calendar_delete(identity(f.rows()[0]));
    const secondUndo = f.undo();
    f.lose();
    await assert.rejects(f.tools().calendar_undo(secondUndo), /RESPONSE_LOST/);
    const restored = await f.tools().calendar_undo(secondUndo);
    assert.equal(restored.title, 'Original');
    assert.equal(f.undo(), null);
    assert.equal(f.uncertain(), false);
    assert.equal(f.writes.length, 4);
    assert.equal(f.rows().length, 1);
    await assert.rejects(f.tools().calendar_undo(secondUndo), /changed/);
  });

  test(kind + ' | drop before commit clears uncertain on sync and succeeds on retry', async (t) => {
    const f = await connect(t, kind);
    // Edit dropped before commit
    const editInput = { ...identity(f.rows()[0]), title: 'After drop' };
    f.dropBefore();
    await assert.rejects(f.tools().calendar_edit(editInput), /DROPPED_BEFORE_COMMIT/);
    assert.equal(f.uncertain(), true);
    await f.tools().calendar_sync();
    assert.equal(f.uncertain(), false);
    const edited = await f.tools().calendar_edit(editInput);
    assert.equal(edited.title, 'After drop');

    // Create dropped before commit, synced (clears uncertain), retried and lost again (uncertain returns), then recovered.
    f.dropBefore();
    await assert.rejects(f.tools().calendar_create(f.draft), /DROPPED_BEFORE_COMMIT/);
    assert.equal(f.uncertain(), true);
    await f.tools().calendar_sync();
    assert.equal(f.uncertain(), false);
    assert.equal(f.rows().length, 1);
    f.lose();
    await assert.rejects(f.tools().calendar_create(f.draft), /RESPONSE_LOST/);
    assert.equal(f.uncertain(), true);
    const recovered = await f.tools().calendar_create(f.draft);
    assert.equal(recovered.title, f.draft.title);
    assert.equal(f.uncertain(), false);
    assert.equal(f.rows().length, 2);
  });
}

test('unrelated offline account does not block reconciling a pending write on a healthy calendar', async (t) => {
  const f = await connect(t, 'Google', {
    extraAccount: { account: 'Broken', bindingId: 'broken', authKind: 'oauth2', host: 'graph.microsoft.com' },
  });
  f.lose();
  await assert.rejects(f.tools().calendar_create(f.draft), /RESPONSE_LOST/);
  const result = await f.tools().calendar_create(f.draft);
  assert.equal(result.title, f.draft.title);
  assert.equal(f.writes.length, 1);
  assert.equal(f.rows().filter((e) => e.title === f.draft.title).length, 1);
});

test('CalDAV server rewriting href still reconciles by VEVENT UID', async (t) => {
  const f = await connect(t, 'CalDAV', { rewriteHref: true });
  f.lose();
  await assert.rejects(f.tools().calendar_create(f.draft), /RESPONSE_LOST/);
  const result = await f.tools().calendar_create(f.draft);
  assert.equal(result.title, f.draft.title);
  assert.equal(f.writes.length, 1);
  assert.equal(f.db.size, 2);
});

test('lost create followed by sync then edit/move or delete allows creating at the same slot', async (t) => {
  const f = await connect(t, 'Google');
  const lunch = { ...f.draft, title: 'Lunch' };
  const wideSpan = { startMs: startMs - day, endMs: endMs + 2 * day };

  // Lost create -> sync -> local edit/move -> create new Lunch at original slot
  f.lose();
  await assert.rejects(f.tools().calendar_create(lunch), /RESPONSE_LOST/);
  await f.tools().calendar_sync();
  const synced = f.rows().find((e) => e.title === 'Lunch');
  assert.ok(synced);
  const moved = await f.tools().calendar_edit({
    ...identity(synced),
    title: 'Moved Meeting',
    startMs: startMs + day,
    endMs: endMs + day,
  });
  const replacement = await f.tools().calendar_create(lunch);
  assert.equal(replacement.title, 'Lunch');
  assert.equal(replacement.startMs, startMs);
  assert.notEqual(replacement.id, moved.id);
  const all = f.tools().calendar_events(wideSpan).events;
  assert.equal(all.filter((e) => e.title === 'Lunch').length, 1);
  assert.equal(all.filter((e) => e.title === 'Moved Meeting').length, 1);

  // Lost create -> sync -> delete -> recreate Lunch cleanly
  const dinner = { ...f.draft, title: 'Dinner' };
  f.lose();
  await assert.rejects(f.tools().calendar_create(dinner), /RESPONSE_LOST/);
  await f.tools().calendar_sync();
  const syncedDinner = f.rows().find((e) => e.title === 'Dinner');
  await f.tools().calendar_delete(identity(syncedDinner));
  const recreated = await f.tools().calendar_create(dinner);
  assert.equal(recreated.title, 'Dinner');
  assert.notEqual(recreated.id, syncedDinner.id);
  assert.equal(f.rows().filter((e) => e.title === 'Dinner').length, 1);

  // Lost create -> sync -> remote edit on another device + sync -> create at original slot
  const tea = { ...f.draft, title: 'Tea' };
  f.lose();
  await assert.rejects(f.tools().calendar_create(tea), /RESPONSE_LOST/);
  await f.tools().calendar_sync();
  const syncedTea = f.rows().find((e) => e.title === 'Tea');
  f.remoteRename('Tea', 'Remote Renamed');
  await f.tools().calendar_sync();
  assert.equal(f.rows().find((e) => e.id === syncedTea.id).title, 'Remote Renamed');
  const freshTea = await f.tools().calendar_create(tea);
  assert.equal(freshTea.title, 'Tea');
  assert.notEqual(freshTea.id, syncedTea.id);
  assert.equal(f.rows().filter((e) => e.title === 'Tea').length, 1);
  assert.equal(f.rows().filter((e) => e.title === 'Remote Renamed').length, 1);
});

test('CalDAV 201 PUT without ETag and rewritten-href readback 404 stays uncertain and reconciles without duplicates', async (t) => {
  const f = await connect(t, 'CalDAV', { rewriteHref: true, omitPutEtag: true });
  await assert.rejects(f.tools().calendar_create(f.draft), /404.*Sync Calendars/);
  assert.equal(f.uncertain(), true);
  assert.equal(f.writes.length, 1);
  assert.equal(f.db.size, 2);
  const recovered = await f.tools().calendar_create(f.draft);
  assert.equal(recovered.title, f.draft.title);
  assert.equal(f.uncertain(), false);
  assert.equal(f.writes.length, 1);
  assert.equal(f.db.size, 2);
});

test('CalDAV edit and respond PUT without ETag followed by readback 404 stay uncertain and refuse blind resend', async (t) => {
  const multiLocal = (entries) => ({
    text: '<d:multistatus xmlns:d="DAV:" xmlns:c="urn:ietf:params:xml:ns:caldav">' + entries + '</d:multistatus>',
    username: me,
  });
  const propLocal = (p, d) =>
    '<d:response><d:href>' +
    p +
    '</d:href><d:propstat><d:prop>' +
    d +
    '</d:prop><d:status>HTTP/1.1 200 OK</d:status></d:propstat></d:response>';
  for (const invited of [false, true]) {
    const db = new Map();
    db.set('/me/work/seed.ics', {
      etag: 'v1',
      data: [
        'BEGIN:VCALENDAR',
        'VERSION:2.0',
        'BEGIN:VEVENT',
        'UID:seed',
        'SUMMARY:Original',
        'DTSTART:' + davStamp(startMs),
        'DTEND:' + davStamp(endMs),
        ...(invited
          ? [
              'ORGANIZER:mailto:' + host,
              'ATTENDEE;PARTSTAT=NEEDS-ACTION:mailto:' + me,
              'ATTENDEE;PARTSTAT=ACCEPTED:mailto:' + guest,
            ]
          : []),
        'END:VEVENT',
        'END:VCALENDAR',
        '',
      ].join('\r\n'),
    });
    let epoch = 1;
    let puts = 0;
    const remote = remoteCalendars(
      async () => [{ account: 'DAV', bindingId: 'dav', authKind: 'secret', host: 'dav.example.invalid' }],
      async (_, url, { method = 'GET', body } = {}) => {
        const path = new URL(url).pathname;
        if (method === 'PROPFIND') {
          if (path === '/.well-known/caldav')
            return multiLocal(propLocal('/', '<c:calendar-home-set><d:href>/me/</d:href></c:calendar-home-set>'));
          return multiLocal(
            propLocal('/me/work/', '<d:displayname>Work</d:displayname><d:resourcetype><c:calendar/></d:resourcetype>'),
          );
        }
        if (method === 'REPORT') {
          return multiLocal(
            [...db.entries()]
              .map(([h, e]) =>
                propLocal(
                  h,
                  '<d:getetag>' + e.etag + '</d:getetag><c:calendar-data><![CDATA[' + e.data + ']]></c:calendar-data>',
                ),
              )
              .join(''),
          );
        }
        if (method === 'PUT') {
          puts++;
          epoch++;
          db.set(path, { etag: 'v' + epoch, data: body });
          return { text: '', headers: {} };
        }
        if (method === 'GET') throw Object.assign(Error('Calendar request failed (404).'), { status: 404 });
      },
    );
    const app = createCalendar({
      file: ':memory:',
      remote,
      now: () => startMs - day,
      schedule: { set() {}, cancel() {} },
      notifications: { clear() {}, raise() {} },
    });
    t.after(() => app.lifecycle.shutdown());
    await app.tools.calendar_sync();
    const ev = app.tools.calendar_events(span).events[0];
    if (!invited) {
      const input = { ...identity(ev), title: 'Updated' };
      await assert.rejects(app.tools.calendar_edit(input), /404.*Sync Calendars/);
      assert.equal(app.tools.view_state().uncertain, true);
      assert.equal(puts, 1);
      await assert.rejects(app.tools.calendar_edit(input), /Event changed/);
      assert.equal(puts, 1);
      assert.equal(app.tools.view_state().uncertain, false);
      assert.equal(app.tools.calendar_events(span).events[0].title, 'Updated');
    } else {
      const input = { ...identity(ev), response: 'accepted' };
      await assert.rejects(app.tools.calendar_respond(input), /404.*Sync Calendars/);
      assert.equal(app.tools.view_state().uncertain, true);
      assert.equal(puts, 1);
      await assert.rejects(app.tools.calendar_respond(input), /Event changed/);
      assert.equal(puts, 1);
      assert.equal(app.tools.view_state().uncertain, false);
      assert.equal(app.tools.calendar_events(span).events[0].response, 'accepted');
    }
  }
});

test('lost create/invite reconciles even when provider augments attendees or normalizes notes', async (t) => {
  // Google returns organizer/self in attendees on invite create
  {
    const items = new Map();
    let epoch = 1;
    let loss = false;
    let posts = 0;
    const remote = remoteCalendars(
      async () => [{ account: 'Work', bindingId: 'g', authKind: 'oauth2', host: 'www.googleapis.com' }],
      async (_, url, { method = 'GET', body } = {}) => {
        if (url.endsWith('calendarList'))
          return asJson({ items: [{ id: 'one', summary: 'Work', accessRole: 'owner' }] });
        if (method === 'GET') return asJson({ items: [...items.values()], nextSyncToken: String(epoch) });
        posts++;
        epoch++;
        const data = JSON.parse(body);
        const attendees = [
          { email: me, self: true, organizer: true, responseStatus: 'accepted' },
          ...(data.attendees ?? []),
        ];
        items.set(data.id, { ...data, attendees, id: data.id, etag: 'v' + epoch });
        if (loss) {
          loss = false;
          throw Error('RESPONSE_LOST');
        }
        return asJson(items.get(data.id));
      },
    );
    const app = createCalendar({
      file: ':memory:',
      remote,
      now: () => startMs - day,
      schedule: { set() {}, cancel() {} },
      notifications: { clear() {}, raise() {} },
    });
    t.after(() => app.lifecycle.shutdown());
    await app.tools.calendar_sync();
    const calId = app.tools.calendar_list().calendars[1].id;
    const input = { calendarId: calId, title: 'Syncup', startMs, endMs, guests: [guest] };
    loss = true;
    await assert.rejects(app.tools.calendar_invite(input), /RESPONSE_LOST/);
    const recovered = await app.tools.calendar_invite(input);
    assert.equal(posts, 1);
    assert.equal(items.size, 1);
    assert.equal(app.tools.calendar_events(span).events.length, 1);
    assert.equal(app.tools.calendar_events(span).events[0].id, recovered.id);
    assert.equal(app.tools.view_state().uncertain, false);
  }

  // Microsoft Graph normalizes \n to \r\n in plain-text body.content
  {
    const items = new Map();
    let epoch = 1;
    let loss = false;
    let posts = 0;
    const remote = remoteCalendars(
      async () => [{ account: 'Work', bindingId: 'm', authKind: 'oauth2', host: 'graph.microsoft.com' }],
      async (_, url, { method = 'GET', body } = {}) => {
        if (url.endsWith('/calendars'))
          return asJson({ value: [{ id: 'one', name: 'Work', canEdit: true, isDefaultCalendar: true }] });
        if (method === 'GET')
          return asJson({
            value: [...items.values()],
            '@odata.deltaLink': 'https://graph.microsoft.com/v1.0/me/calendarView/delta?delta=' + epoch,
          });
        posts++;
        epoch++;
        const data = JSON.parse(body);
        const id = 'evt-' + epoch;
        const normalized = {
          ...data,
          id,
          '@odata.etag': 'v' + epoch,
          isOrganizer: true,
          body: { contentType: 'text', content: data.body.content.replaceAll('\n', '\r\n') },
        };
        items.set(id, normalized);
        if (loss) {
          loss = false;
          throw Error('RESPONSE_LOST');
        }
        return asJson(normalized);
      },
    );
    const app = createCalendar({
      file: ':memory:',
      remote,
      now: () => startMs - day,
      schedule: { set() {}, cancel() {} },
      notifications: { clear() {}, raise() {} },
    });
    t.after(() => app.lifecycle.shutdown());
    await app.tools.calendar_sync();
    const calId = app.tools.calendar_list().calendars[1].id;
    const input = { calendarId: calId, title: 'Notes', startMs, endMs, notes: 'Line 1\nLine 2' };
    loss = true;
    await assert.rejects(app.tools.calendar_create(input), /RESPONSE_LOST/);
    const recovered = await app.tools.calendar_create(input);
    assert.equal(posts, 1);
    assert.equal(items.size, 1);
    assert.equal(app.tools.calendar_events(span).events.length, 1);
    assert.equal(app.tools.calendar_events(span).events[0].id, recovered.id);
    assert.equal(app.tools.view_state().uncertain, false);
  }
});

test('transport marks pre-dispatch connection failure as notSent so local state stays certain', async () => {
  const send = calendarRequest({
    createConnection() {
      const socket = new EventEmitter();
      socket.destroy = () => {};
      queueMicrotask(() => socket.emit('error', Error('ECONNREFUSED')));
      return socket;
    },
  });
  await assert.rejects(
    send({ host: 'www.googleapis.com', account: 'Work', bindingId: 'w', authKind: 'oauth2' }, 'https://www.googleapis.com/calendar/v3/calendars/one/events', {
      method: 'POST',
      body: '{}',
    }),
    (error) => {
      assert.equal(error.notSent, true);
      return true;
    },
  );
});
