import { randomUUID } from 'node:crypto';
import { XMLParser, XMLValidator } from 'fast-xml-parser';
import ICAL from 'ical.js';
import { key } from './store.mjs';

const xml = new XMLParser({ removeNSPrefix: true, parseTagValue: false, trimValues: true });
const ns = 'xmlns:d="DAV:" xmlns:c="urn:ietf:params:xml:ns:caldav"';
const array = (value) => (value == null ? [] : [].concat(value));
const email = (property) => String(property.getFirstValue()).replace(/^mailto:/i, '');
const stamp = (ms) => ICAL.Time.fromJSDate(new Date(ms), true);
function readEvent(c, href, revision, source, username) {
  const component = new ICAL.Component(ICAL.parse(source)).getFirstSubcomponent('vevent');
  if (!component || !revision) throw Error('Incomplete calendar item.');
  const item = new ICAL.Event(component);
  const attendees = component.getAllProperties('attendee');
  const self = attendees.find((p) => email(p).toLowerCase() === username?.toLowerCase());
  const trigger = component.getFirstSubcomponent('valarm')?.getFirstPropertyValue('trigger');
  const id = key(c.id, href);
  if (component.getFirstPropertyValue('status') === 'CANCELLED') return { id, deleted: true };
  return {
    id,
    calendarId: c.id,
    remoteId: href,
    revision,
    source,
    title: item.summary || 'Untitled',
    startMs: item.startDate.toJSDate().getTime(),
    endMs: item.endDate.toJSDate().getTime(),
    location: item.location ?? '',
    notes: item.description ?? '',
    allDay: item.startDate.isDate,
    guests: attendees.map(email),
    invited: Boolean(self),
    response: self?.getParameter('partstat')?.toLowerCase(),
    reminderMinutes: trigger?.toSeconds ? -trigger.toSeconds() / 60 : -1,
    free: component.getFirstPropertyValue('transp') === 'TRANSPARENT',
  };
}

function encodeEvent(e, action, username) {
  const root = e.source ? new ICAL.Component(ICAL.parse(e.source)) : new ICAL.Component('vcalendar');
  let component = root.getFirstSubcomponent('vevent');
  if (!component) {
    root.addPropertyWithValue('version', '2.0');
    root.addPropertyWithValue('prodid', '-//Chariox//Calendar//EN');
    component = new ICAL.Component('vevent');
    component.addPropertyWithValue('uid', randomUUID());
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
    const start = stamp(e.startMs),
      end = stamp(e.endMs);
    start.isDate = end.isDate = Boolean(e.allDay);
    item.startDate = start;
    item.endDate = end;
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
    component.removeAllSubcomponents('valarm');
    if (e.reminderMinutes >= 0) {
      const alarm = new ICAL.Component('valarm');
      alarm.addPropertyWithValue('action', 'DISPLAY');
      alarm.addPropertyWithValue('description', e.title);
      alarm.addPropertyWithValue('trigger', ICAL.Duration.fromSeconds(-60 * e.reminderMinutes));
      component.addSubcomponent(alarm);
    }
  }
  return root.toString() + '\r\n';
}

export function davProvider(account, request) {
  const origin = 'https://' + account.host;
  async function report(url, method, body, depth = 0) {
    const result = await request(account, url, {
      method,
      headers: { Depth: String(depth), 'Content-Type': 'application/xml; charset=utf-8' },
      body,
    });
    if (XMLValidator.validate(result.text) !== true) throw Error('Invalid CalDAV response.');
    const multi = xml.parse(result.text).multistatus;
    if (!multi) throw Error('Expected CalDAV multistatus.');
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
    async read(c, previous) {
      const fields = '<d:prop><d:getetag/><c:calendar-data/></d:prop>';
      const token = previous?.token;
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
      const events = response.entries.map(({ url, prop, deleted }) =>
        deleted
          ? { id: key(c.id, url), deleted: true }
          : readEvent(c, url, prop.getetag, prop['calendar-data'], c.username),
      );
      return { events, full: !token, cursor: { token: response.token } };
    },
    async mutate(c, action, e) {
      const create = action === 'create';
      const url = create ? new URL(randomUUID() + '.ics', c.remoteId).href : e.remoteId;
      const headers = create ? { 'If-None-Match': '*' } : { 'If-Match': e.revision };
      if (action === 'delete') {
        await request(account, url, { method: 'DELETE', headers });
        return;
      }
      const body = encodeEvent(e, action, c.username);
      const result = await request(account, url, {
        method: 'PUT',
        headers: { ...headers, 'Content-Type': 'text/calendar; charset=utf-8' },
        body,
      });
      if (result.headers.etag) return readEvent(c, url, result.headers.etag, body, c.username);
      const fresh = await request(account, url);
      return readEvent(c, url, fresh.headers.etag, fresh.text, c.username);
    },
  };
}
