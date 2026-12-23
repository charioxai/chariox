import { key } from './store.mjs';

const iso = (ms) => new Date(ms).toISOString();
const esc = encodeURIComponent;
const graphResponses = { accepted: 'accept', tentative: 'tentativelyAccept', declined: 'decline' };
function time(value) {
  const date = value.dateTime || value.date;
  return Date.parse(/(Z|[+-]\d\d:\d\d)$/.test(date) ? date : date + 'Z');
}

function event(calendar, item, graph) {
  const id = key(calendar.id, item.id);
  if (item['@removed'] || item.status === 'cancelled' || item.isCancelled) return { id, deleted: true };
  const startMs = time(item.start),
    endMs = time(item.end);
  if (!Number.isFinite(startMs) || !Number.isFinite(endMs)) throw Error('Invalid event date.');
  const people = item.attendees ?? [];
  const self = people.find((a) => a.self);
  const status = graph ? item.responseStatus?.response : self?.responseStatus;
  const revision = graph ? item['@odata.etag'] : item.etag;
  if (!revision) throw Error('Missing event version.');
  return {
    id,
    calendarId: calendar.id,
    remoteId: item.id,
    operationId: graph ? item.transactionId : item.id,
    revision,
    title: (graph ? item.subject : item.summary) || 'Untitled',
    startMs,
    endMs,
    location: (graph ? item.location?.displayName : item.location) ?? '',
    notes: (graph ? item.body?.content : item.description) ?? '',
    guests: people.map((a) => (graph ? a.emailAddress.address : a.email)),
    organizer: graph ? item.organizer?.emailAddress?.address : item.organizer?.email,
    invited: graph ? item.isOrganizer === false : Boolean(self && !self.organizer && !item.organizer?.self),
    response: status === 'tentativelyAccepted' ? 'tentative' : status,
    reminderMinutes: graph
      ? item.isReminderOn
        ? item.reminderMinutesBeforeStart
        : -1
      : (item.reminders?.overrides?.find((r) => r.method === 'popup')?.minutes ?? -1),
    free: graph ? item.showAs === 'free' : item.transparency === 'transparent',
    allDay: Boolean(graph ? item.isAllDay : item.start.date),
    source: people,
  };
}

export function apiProvider(account, request, clock = Date.now) {
  const graph = account.host === 'graph.microsoft.com';
  const base = 'https://' + account.host + (graph ? '/v1.0/me/calendars' : '/calendar/v3');
  const root = (c) => base + (graph ? '/' : '/calendars/') + esc(c.remoteId);
  async function send(url, method = 'GET', body, revision) {
    const headers = { 'Content-Type': 'application/json' };
    if (graph) headers.Prefer = 'outlook.timezone="UTC", outlook.body-content-type="text"';
    if (revision) headers['If-Match'] = revision;
    const { text } = await request(account, url, { method, headers, body: JSON.stringify(body) });
    return text ? JSON.parse(text) : {};
  }
  async function pages(first) {
    const items = [],
      seen = new Set();
    let url = first,
      last;
    while (url) {
      if (seen.has(url)) throw Error('Calendar page repeated.');
      seen.add(url);
      last = await send(url);
      items.push(...(graph ? last.value : (last.items ?? [])));
      url = graph
        ? last['@odata.nextLink']
        : last.nextPageToken &&
          first + (first.includes('?') ? '&' : '?') + 'pageToken=' + esc(last.nextPageToken);
    }
    return { items, last };
  }
  return {
    async list() {
      const { items } = await pages(graph ? base : base + '/users/me/calendarList');
      return items
        .filter((i) => i.accessRole !== 'freeBusyReader')
        .map((i) => ({
          primary: Boolean(i.isDefaultCalendar),
          remoteId: i.id,
          name: i.name || i.summaryOverride || i.summary || i.id,
          readOnly: graph ? !i.canEdit : !['owner', 'writer'].includes(i.accessRole),
        }));
    },
    async read(c, previous) {
      const day = 86400000;
      const anchor = Math.floor(clock() / day) * day;
      const token = previous?.expires > anchor && previous.token;
      const bounds = { startMs: anchor - 90 * day, endMs: anchor + 365 * day };
      // Graph v1.0 issues delta links for the default calendar only.
      const window = '?startDateTime=' + iso(bounds.startMs) + '&endDateTime=' + iso(bounds.endMs);
      const url = graph
        ? token ||
          (c.primary ? 'https://graph.microsoft.com/v1.0/me/calendarView/delta' : root(c) + '/calendarView') +
            window
        : root(c) +
          '/events?singleEvents=true&showDeleted=true' +
          (token
            ? '&syncToken=' + esc(token)
            : '&timeMin=' + iso(bounds.startMs) + '&timeMax=' + iso(bounds.endMs));
      const { items, last } = await pages(url);
      const next = graph ? last['@odata.deltaLink'] : last.nextSyncToken;
      if (!next && (!graph || c.primary)) throw Error('Incomplete calendar sync.');
      const covered = token ? (previous.window ?? bounds) : bounds;
      return {
        events: items.map((i) => event(c, i, graph)),
        full: !token,
        window: token ? undefined : bounds,
        covered,
        cursor: { token: next, expires: token ? previous.expires : anchor + 30 * day, window: covered },
      };
    },
    async readRange(c, { startMs, endMs }) {
      const url = graph
        ? root(c) + '/calendarView?startDateTime=' + iso(startMs) + '&endDateTime=' + iso(endMs)
        : root(c) + '/events?singleEvents=true&timeMin=' + iso(startMs) + '&timeMax=' + iso(endMs);
      const { items } = await pages(url);
      return {
        events: items.map((i) => event(c, i, graph)),
        window: { startMs, endMs },
      };
    },
    async mutate(c, action, e, operation) {
      const create = action === 'create';
      const path = root(c) + '/events' + (create ? '' : '/' + esc(e.remoteId));
      const url = path + (graph ? '' : '?sendUpdates=all');
      if (action === 'delete') {
        await send(url, 'DELETE', undefined, e.revision);
        return;
      }
      if (action === 'respond') {
        if (graph) {
          await send(path + '/' + graphResponses[e.response], 'POST', { sendResponse: true }, e.revision);
          return { ...e, revision: key(e.revision, e.response) };
        }
        const attendees = e.source.map((a) => (a.self ? { ...a, responseStatus: e.response } : a));
        return event(c, await send(url, 'PATCH', { attendees }, e.revision), graph);
      }
      const stamp = (ms) =>
        graph ? { dateTime: iso(ms).slice(0, -1), timeZone: 'UTC' } : { dateTime: iso(ms) };
      const body = graph
        ? {
            subject: e.title,
            location: { displayName: e.location },
            body: { contentType: 'text', content: e.notes },
            isReminderOn: e.reminderMinutes >= 0,
            reminderMinutesBeforeStart: Math.max(0, e.reminderMinutes),
            attendees: e.guests.map(
              (address) =>
                e.source?.find((a) => a.emailAddress.address === address) ?? {
                  emailAddress: { address },
                  type: 'required',
                },
            ),
          }
        : {
            summary: e.title,
            location: e.location,
            description: e.notes,
            reminders: {
              useDefault: false,
              overrides: e.reminderMinutes < 0 ? [] : [{ method: 'popup', minutes: e.reminderMinutes }],
            },
            attendees: e.guests.map((email) => e.source?.find((a) => a.email === email) ?? { email }),
          };
      if (create && operation) {
        if (graph) body.transactionId = operation;
        else body.id = operation;
      }
      if (graph) {
        body.isAllDay = Boolean(e.allDay);
        body.showAs = e.free ? 'free' : 'busy';
      } else body.transparency = e.free ? 'transparent' : 'opaque';
      const date = (ms) => (!graph && e.allDay ? { date: iso(ms).slice(0, 10) } : stamp(ms));
      body.start = date(e.startMs);
      body.end = date(e.endMs);
      return event(
        c,
        await send(url, create ? 'POST' : 'PATCH', body, create ? undefined : e.revision),
        graph,
      );
    },
  };
}
