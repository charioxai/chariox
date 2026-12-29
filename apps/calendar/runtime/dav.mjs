// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { randomUUID } from 'node:crypto';
import { XMLParser, XMLValidator } from 'fast-xml-parser';
import ICAL from 'ical.js';
import { instant, wall } from '../ui/time.mjs';
import { key } from './store.mjs';

const xml = new XMLParser({ removeNSPrefix: true, parseTagValue: false, trimValues: true });
const ns = 'xmlns:d="DAV:" xmlns:c="urn:ietf:params:xml:ns:caldav"';
const array = (value) => (value == null ? [] : [].concat(value));
const email = (property) => String(property.getFirstValue()).replace(/^mailto:/i, '');
const stamp = (ms) => ICAL.Time.fromJSDate(new Date(ms), true);
const caldavTime = (ms) => new Date(ms).toISOString().replaceAll(/[-:]/g, '').slice(0, 15) + 'Z';
const day = 86400000;
function milliseconds(time, property) {
  if (time.isDate) return Date.UTC(time.year, time.month - 1, time.day);
  // Some servers send an IANA name without a VTIMEZONE definition.
  const zone = property?.getParameter('tzid');
  if (zone && time.zone === ICAL.Timezone.localTimezone)
    return instant(time.toString().slice(0, 16), zone) + time.second * 1000;
  return time.toJSDate().getTime();
}

const VALID_REPEAT = new Set(['DAILY', 'WEEKLY', 'MONTHLY', 'YEARLY']);
const pad2 = (n) => String(n).padStart(2, '0');
const isNonUtcZone = (zone) => Boolean(zone && zone !== 'UTC' && zone !== 'Etc/UTC');
function wallStamp(ms, zone) {
  const local = wall(ms, zone);
  const sec = pad2(new Date(ms).getUTCSeconds());
  return ICAL.Time.fromString(`${local}:${sec}`);
}
function formatUntil(until, timeZone) {
  if (!until) return '';
  if (!until.isDate && until.zone === ICAL.Timezone.utcTimezone && isNonUtcZone(timeZone)) {
    return wall(until.toJSDate().getTime(), timeZone).slice(0, 10);
  }
  return `${String(until.year).padStart(4, '0')}-${pad2(until.month)}-${pad2(until.day)}`;
}
function isSimpleEditableRule(master, series, rrule) {
  if (!rrule || !VALID_REPEAT.has(rrule.freq) || !rrule.until || rrule.count != null) return false;
  if ((rrule.interval ?? 1) !== 1) return false;
  if (Object.keys(rrule.parts || {}).length > 0) return false;
  if (master.getAllProperties('rrule').length !== 1) return false;
  if (master.hasProperty('exdate') || master.hasProperty('rdate')) return false;
  if (Object.keys(series.exceptions || {}).length > 0) return false;
  return true;
}
function readAlarms(component, master) {
  const own = component.getAllSubcomponents('valarm');
  const alarms = own.length ? own : master.getAllSubcomponents('valarm');
  const mins = [];
  for (const alarm of alarms) {
    const trigger = alarm.getFirstPropertyValue('trigger');
    if (trigger?.toSeconds && trigger.toSeconds() <= 0) {
      const m = Math.round(-trigger.toSeconds() / 60);
      if (!mins.includes(m)) mins.push(m);
    }
  }
  return [mins[0] ?? -1, mins[1] ?? -1];
}
function readTravelMinutes(field) {
  const value = field('x-apple-travel-duration')?.getFirstValue();
  if (!value) return 0;
  const seconds = typeof value.toSeconds === 'function' ? value.toSeconds() : ICAL.Duration.fromString(String(value)).toSeconds();
  return Number.isFinite(seconds) && seconds > 0 ? Math.round(seconds / 60) : 0;
}

function readResource(c, href, revision, source, now, bounds = { startMs: now - 90 * day, endMs: now + 365 * day }) {
  const root = new ICAL.Component(ICAL.parse(source));
  const master = root.getAllSubcomponents('vevent').find((v) => !v.hasProperty('recurrence-id'));
  if (!master || !revision) throw Error('Incomplete calendar item.');
  const series = new ICAL.Event(master, { strictExceptions: true });
  const resource = key(c.id, href);
  const cancelled = (component) => component?.getFirstPropertyValue('status') === 'CANCELLED';
  if (cancelled(master)) return [{ id: resource, deleted: true }];

  const masterDtStart = master.getFirstProperty('dtstart');
  const masterZone = masterDtStart?.getParameter('tzid') || undefined;
  const rrule = master.getFirstPropertyValue('rrule');
  const editableSeries = Boolean(series.isRecurring() && isSimpleEditableRule(master, series, rrule));
  const repeat = editableSeries ? rrule.freq : '';
  const until = editableSeries ? formatUntil(rrule.until, masterZone) : '';
  let untilMs = null;
  if (
    series.isRecurring() &&
    isNonUtcZone(masterZone) &&
    series.startDate.zone === ICAL.Timezone.localTimezone &&
    rrule?.until &&
    !rrule.until.isDate &&
    rrule.until.zone === ICAL.Timezone.utcTimezone
  ) {
    // ical.js compares floating DTSTART (no VTIMEZONE) against UTC UNTIL as if both were UTC.
    // Convert UNTIL to the series wall clock on this parsed copy before expanding.
    untilMs = rrule.until.toJSDate().getTime();
    rrule.until = wallStamp(untilMs, masterZone);
  }

  function read({ item, startDate, endDate }, occurrence, isFirstOccurrence = false) {
    const component = item.component;
    const field = (name) => component.getFirstProperty(name) ?? master.getFirstProperty(name);
    const attendees = (component.hasProperty('attendee') ? component : master).getAllProperties('attendee');
    const organizer = field('organizer') && email(field('organizer'));
    const self = attendees.find((p) => email(p).toLowerCase() === c.username?.toLowerCase());
    const [reminderMinutes, secondReminderMinutes] = readAlarms(component, master);
    const url = field('url')?.getFirstValue() ?? '';
    const travelMinutes = readTravelMinutes(field);
    const timeZone = field('dtstart')?.getParameter('tzid') || undefined;
    const identity = occurrence
      ? editableSeries && isFirstOccurrence
        ? { id: resource, seriesId: resource, source }
        : {
            id: key(resource, occurrence.toString()),
            seriesId: resource,
            ...(editableSeries ? {} : { readOnly: true }),
          }
      : { id: resource, source };
    return {
      ...identity,
      calendarId: c.id,
      remoteId: href,
      operationId: series.uid || decodeURIComponent(new URL(href).pathname.split('/').pop()).replace(/\.ics$/i, ''),
      revision,
      title: item.summary || series.summary || 'Untitled',
      startMs: milliseconds(startDate, field('dtstart')),
      endMs: milliseconds(endDate, field('dtend') ?? field('dtstart')),
      ...(timeZone ? { timeZone } : {}),
      location: item.location ?? series.location ?? '',
      notes: item.description ?? series.description ?? '',
      ...(url ? { url } : {}),
      ...(travelMinutes > 0 ? { travelMinutes } : {}),
      ...(repeat ? { repeat } : {}),
      ...(until ? { until } : {}),
      allDay: startDate.isDate,
      guests: attendees.map(email),
      organizer,
      invited: Boolean(self && organizer?.toLowerCase() !== c.username?.toLowerCase()),
      response: self?.getParameter('partstat')?.toLowerCase(),
      reminderMinutes,
      ...(secondReminderMinutes >= 0 ? { secondReminderMinutes } : {}),
      free: field('transp')?.getFirstValue() === 'TRANSPARENT',
    };
  }
  if (!series.isRecurring())
    return [read({ item: series, startDate: series.startDate, endDate: series.endDate })];
  const windows = [].concat(bounds);
  const maxEnd = Math.max(...windows.map((b) => b.endMs));
  const result = [];
  const iterator = series.iterator();
  let steps = 0;
  for (let next = iterator.next(); next; next = iterator.next()) {
    if (++steps > 50000) throw Error('Too many CalDAV occurrences to sync.');
    const nextMs = milliseconds(next, masterDtStart);
    if (nextMs > maxEnd + day) break;
    if (untilMs != null && nextMs > untilMs) break;
    // A cancelled override may have only RECURRENCE-ID and STATUS, without DTSTART.
    const exception =
      series.exceptions[next.toString()] ??
      series.exceptions[next.convertToZone(ICAL.Timezone.utcTimezone).toString()] ??
      series.exceptions[series.findRangeException(next)];
    if (cancelled(exception?.component)) continue;
    const event = read(series.getOccurrenceDetails(next), next, steps === 1);
    if (windows.some((b) => event.endMs > b.startMs && event.startMs < b.endMs)) result.push(event);
  }
  return result;
}

function encodeEvent(e, action, username, operation = randomUUID()) {
  const root = e.source ? new ICAL.Component(ICAL.parse(e.source)) : new ICAL.Component('vcalendar');
  let component = root.getFirstSubcomponent('vevent');
  if (!component) {
    root.addPropertyWithValue('version', '2.0');
    root.addPropertyWithValue('prodid', '-//Chariox//Calendar//EN');
    component = new ICAL.Component('vevent');
    component.addPropertyWithValue('uid', operation);
    root.addSubcomponent(component);
  }
  component.updatePropertyWithValue('dtstamp', stamp(Date.now()));
  if (action === 'respond') {
    const self = component
      .getAllProperties('attendee')
      .find((p) => email(p).toLowerCase() === username?.toLowerCase());
    if (!self) throw Error('This invitation belongs to another account.');
    self.setParameter('partstat', e.response.toUpperCase());
    self.removeParameter('rsvp');
  } else {
    const item = new ICAL.Event(component);
    item.summary = e.title;
    item.location = e.location;
    item.description = e.notes;
    const useWallZone = !e.allDay && isNonUtcZone(e.timeZone);
    const start = useWallZone ? wallStamp(e.startMs, e.timeZone) : stamp(e.startMs);
    const end = useWallZone ? wallStamp(e.endMs, e.timeZone) : stamp(e.endMs);
    start.isDate = end.isDate = Boolean(e.allDay);
    item.startDate = start;
    item.endDate = end;
    const dtstartProp = component.getFirstProperty('dtstart');
    const dtendProp = component.getFirstProperty('dtend');
    if (useWallZone) {
      dtstartProp?.setParameter('tzid', e.timeZone);
      dtendProp?.setParameter('tzid', e.timeZone);
    } else {
      dtstartProp?.removeParameter('tzid');
      dtendProp?.removeParameter('tzid');
    }
    component.updatePropertyWithValue('transp', e.free ? 'TRANSPARENT' : 'OPAQUE');
    item.sequence = (item.sequence || 0) + 1;
    const people = component.getAllProperties('attendee');
    for (const p of people) if (!e.guests.includes(email(p))) component.removeProperty(p);
    for (const guest of e.guests) {
      if (people.some((p) => email(p) === guest)) continue;
      const attendee = component.addPropertyWithValue('attendee', 'mailto:' + guest);
      attendee.setParameter('rsvp', 'TRUE');
    }
    if (e.guests.length && !component.hasProperty('organizer')) {
      if (!username?.includes('@')) throw Error('An email address is required to send invitations.');
      component.addPropertyWithValue('organizer', 'mailto:' + username);
    }
    component.removeAllProperties('url');
    if (e.url) component.addPropertyWithValue('url', e.url);
    component.removeAllProperties('x-apple-travel-duration');
    if (e.travelMinutes > 0) {
      component.addPropertyWithValue(
        'x-apple-travel-duration',
        ICAL.Duration.fromSeconds(60 * e.travelMinutes),
      );
    }
    component.removeAllProperties('rrule');
    if (e.repeat) {
      if (!VALID_REPEAT.has(e.repeat)) throw Error('Unsupported repeat rule.');
      const zone = e.allDay ? 'UTC' : e.timeZone || 'UTC';
      const untilRaw = String(e.until || '').trim();
      const firstDay = wall(e.startMs, zone).slice(0, 10);
      if (!/^\d{4}-\d{2}-\d{2}$/.test(untilRaw) || untilRaw < firstDay || !Number.isFinite(Date.parse(untilRaw))) {
        throw Error('Choose an end date on or after the first event.');
      }
      const untilStamp = e.allDay
        ? untilRaw.replaceAll('-', '')
        : caldavTime(instant(untilRaw + 'T23:59', zone) + 59000);
      component.addPropertyWithValue('rrule', ICAL.Recur.fromString(`FREQ=${e.repeat};UNTIL=${untilStamp}`));
    }
    component.removeAllSubcomponents('valarm');
    const alerts = [
      ...new Set(
        [e.reminderMinutes, e.secondReminderMinutes].filter((m) => Number.isInteger(m) && m >= 0),
      ),
    ];
    for (const minutes of alerts) {
      const alarm = new ICAL.Component('valarm');
      alarm.addPropertyWithValue('action', 'DISPLAY');
      alarm.addPropertyWithValue('description', e.title);
      alarm.addPropertyWithValue('trigger', ICAL.Duration.fromSeconds(-60 * minutes));
      component.addSubcomponent(alarm);
    }
  }
  return root.toString() + '\r\n';
}

export function davProvider(account, request, clock = Date.now) {
  const origin = 'https://' + account.host;
  async function report(url, method, body, depth = 0) {
    const result = await request(account, url, {
      method,
      headers: { Depth: String(depth), 'Content-Type': 'application/xml; charset=utf-8' },
      body,
    });
    if (XMLValidator.validate(result.text) !== true) throw Error('Invalid CalDAV response.');
    const multi = xml.parse(result.text).multistatus;
    if (multi == null || (typeof multi !== 'object' && multi !== ''))
      throw Error('Expected CalDAV multistatus.');
    const entries = array(multi.response).map((item) => {
      const prop = Object.assign(
        {},
        ...array(item.propstat)
          .filter((p) => / 200 /.test(p.status))
          .map((p) => p.prop),
      );
      return { url: new URL(item.href, url).href, prop, deleted: / 404 /.test(item.status) };
    });
    return { entries, username: result.username, token: multi['sync-token'] };
  }
  const discover = (url, fields, depth) =>
    report(url, 'PROPFIND', '<d:propfind ' + ns + '><d:prop>' + fields + '</d:prop></d:propfind>', depth);
  return {
    async list() {
      const props = '<d:current-user-principal/><c:calendar-home-set/>';
      let base = origin + '/.well-known/caldav';
      let found;
      try {
        found = await discover(base, props);
      } catch (error) {
        if (error.status === 404) base = origin + '/';
        else if ([301, 302, 307, 308].includes(error.status) && error.location)
          base = new URL(error.location, base).href;
        else throw error;
        found = await discover(base, props);
      }
      let info = found.entries[0].prop;
      if (!info['calendar-home-set']) {
        base = new URL(info['current-user-principal'].href, base).href;
        info = (await discover(base, props)).entries[0].prop;
      }
      const home = new URL(info['calendar-home-set'].href, base).href;
      const { entries, username } = await discover(
        home,
        '<d:displayname/><d:resourcetype/><d:sync-token/>',
        1,
      );
      return entries
        .filter((e) => e.prop.resourcetype?.calendar != null)
        .map(({ url, prop }) => ({
          remoteId: url,
          name: prop.displayname || 'Calendar',
          username,
          supportsSync: Boolean(prop['sync-token']),
        }));
    },
    async read(c, previous, cachedWindows = []) {
      const fields = '<d:prop><d:getetag/><c:calendar-data/></d:prop>';
      // Re-expand even unchanged resources as the rolling occurrence window advances.
      const now = clock();
      const token = c.supportsSync && previous?.expandedAt > now - 30 * day ? previous.token : undefined;
      const expandedAt = token ? previous.expandedAt : now;
      const windows = [{ startMs: expandedAt - 90 * day, endMs: expandedAt + 365 * day }, ...cachedWindows];
      const body = c.supportsSync
        ? '<d:sync-collection ' +
          ns +
          '><d:sync-token>' +
          (token || '').replaceAll('&', '&amp;').replaceAll('<', '&lt;') +
          '</d:sync-token><d:sync-level>1</d:sync-level>' +
          fields +
          '</d:sync-collection>'
        : '<c:calendar-query ' +
          ns +
          '>' +
          fields +
          '<c:filter><c:comp-filter name="VCALENDAR"><c:comp-filter name="VEVENT"/></c:comp-filter></c:filter></c:calendar-query>';
      let response;
      try {
        response = await report(c.remoteId, 'REPORT', body, 1);
      } catch (error) {
        if (token && error.status === 403)
          throw Object.assign(Error('Expired sync cursor.'), { status: 410 });
        throw error;
      }
      const resources = response.entries.map(({ url }) => key(c.id, url));
      const events = response.entries.flatMap(({ url, prop, deleted }, i) =>
        deleted
          ? [{ id: resources[i], deleted: true }]
          : readResource(c, url, prop.getetag, prop['calendar-data'], now, windows),
      );
      return {
        events,
        resources,
        full: !token,
        covered: windows,
        cursor: { token: response.token, expandedAt },
      };
    },
    async readRange(c, { startMs, endMs }) {
      const fields = '<d:prop><d:getetag/><c:calendar-data/></d:prop>';
      const body =
        '<c:calendar-query ' +
        ns +
        '>' +
        fields +
        '<c:filter><c:comp-filter name="VCALENDAR"><c:comp-filter name="VEVENT"><c:time-range start="' +
        caldavTime(Math.floor(startMs / 1000) * 1000) +
        '" end="' +
        caldavTime(Math.ceil(endMs / 1000) * 1000) +
        '"/></c:comp-filter></c:comp-filter></c:filter></c:calendar-query>';
      const response = await report(c.remoteId, 'REPORT', body, 1);
      const now = clock();
      const bounds = { startMs, endMs };
      const events = response.entries.flatMap(({ url, prop, deleted }) =>
        deleted
          ? []
          : readResource(c, url, prop.getetag, prop['calendar-data'], now, bounds).filter(
              (event) => event.endMs > startMs && event.startMs < endMs,
            ),
      );
      return { events, window: bounds };
    },
    async mutate(c, action, e, operation = randomUUID()) {
      const create = action === 'create';
      const url = create ? new URL(operation + '.ics', c.remoteId).href : e.remoteId;
      const headers = create ? { 'If-None-Match': '*' } : { 'If-Match': e.revision };
      if (action === 'delete') {
        await request(account, url, { method: 'DELETE', headers });
        return;
      }
      const body = encodeEvent(e, action, c.username, operation);
      const result = await request(account, url, {
        method: 'PUT',
        headers: { ...headers, 'Content-Type': 'text/calendar; charset=utf-8' },
        body,
      });
      try {
        const now = clock();
        const untilMs = e.repeat && e.until ? Date.parse(e.until) + 2 * day : e.endMs;
        const bounds = {
          startMs: Math.min(now - 90 * day, e.startMs - day),
          endMs: Math.max(now + 365 * day, untilMs),
        };
        const parse = (etag, text) => {
          const items = readResource(c, url, etag, text, now, bounds);
          return e.repeat && items.length > 1 ? items : items[0];
        };
        if (result.headers?.etag) return parse(result.headers.etag, body);
        const fresh = await request(account, url);
        return parse(fresh.headers?.etag, fresh.text);
      } catch (error) {
        throw Object.assign(error, { committed: true });
      }
    },
  };
}
