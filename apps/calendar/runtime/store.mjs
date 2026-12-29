import { DatabaseSync } from 'node:sqlite';
import { createHash, randomUUID } from 'node:crypto';

export function key(...parts) {
  return createHash('sha256').update(JSON.stringify(parts)).digest('hex');
}

function safeZone(timeZone) {
  if (timeZone) {
    try {
      new Intl.DateTimeFormat('en-CA', { timeZone }).format(0);
      return timeZone;
    } catch {}
  }
  return Intl.DateTimeFormat().resolvedOptions().timeZone || 'UTC';
}

function civilDate(ms, timeZone) {
  const parts = new Intl.DateTimeFormat('en-CA', {
    timeZone,
    year: 'numeric',
    month: '2-digit',
    day: '2-digit',
  }).formatToParts(ms);
  const f = Object.fromEntries(parts.map(({ type, value }) => [type, value]));
  return `${f.year}-${f.month}-${f.day}`;
}

function shiftCivilDate(ymd, deltaDays) {
  const [y, m, d] = ymd.split('-').map(Number);
  return new Date(Date.UTC(y, m - 1, d + deltaDays)).toISOString().slice(0, 10);
}

function formatClock24(ms, timeZone) {
  return new Intl.DateTimeFormat(undefined, {
    timeZone,
    hour: '2-digit',
    minute: '2-digit',
    hourCycle: 'h23',
  }).format(ms);
}

function formatShortDate(ms, timeZone, includeYear) {
  return new Intl.DateTimeFormat(undefined, {
    timeZone,
    month: 'short',
    day: 'numeric',
    ...(includeYear ? { year: 'numeric' } : {}),
  }).format(ms);
}

export function formatReminderWhen(event, now) {
  const zone = safeZone(event.timeZone);
  const today = civilDate(now, zone);
  const tomorrow = shiftCivilDate(today, 1);
  const yesterday = shiftCivilDate(today, -1);
  const eventDay = event.allDay ? new Date(event.startMs).toISOString().slice(0, 10) : civilDate(event.startMs, zone);
  const dayLabel =
    eventDay === today
      ? 'Today'
      : eventDay === tomorrow
        ? 'Tomorrow'
        : eventDay === yesterday
          ? 'Yesterday'
          : formatShortDate(event.startMs, event.allDay ? 'UTC' : zone, eventDay.slice(0, 4) !== today.slice(0, 4));
  if (event.allDay) return `${dayLabel}, all day`;
  return `${dayLabel} ${formatClock24(event.startMs, zone)}`;
}

export function formatEventWhen(event) {
  const zone = safeZone(event.timeZone);
  if (event.allDay) {
    const startDay = new Date(event.startMs).toISOString().slice(0, 10);
    const inclusiveEndMs = Math.max(event.startMs, event.endMs - 86400000);
    const endDay = new Date(inclusiveEndMs).toISOString().slice(0, 10);
    const startText = formatShortDate(event.startMs, 'UTC', true);
    if (startDay === endDay) return `${startText}, all day`;
    return `${startText} – ${formatShortDate(inclusiveEndMs, 'UTC', true)}, all day`;
  }
  const startDay = civilDate(event.startMs, zone);
  const endDay = civilDate(event.endMs, zone);
  const startDate = formatShortDate(event.startMs, zone, true);
  const startClock = formatClock24(event.startMs, zone);
  const endClock = formatClock24(event.endMs, zone);
  if (startDay === endDay) return `${startDate}, ${startClock} – ${endClock}`;
  return `${startDate}, ${startClock} – ${formatShortDate(event.endMs, zone, true)}, ${endClock}`;
}

export class Store {
  constructor(file) {
    this.db = new DatabaseSync(file);
    this.db.exec(`
      PRAGMA journal_mode=WAL;
      PRAGMA foreign_keys=ON;
      CREATE TABLE IF NOT EXISTS calendars(id TEXT PRIMARY KEY, account TEXT, data TEXT, cursor TEXT);
      CREATE TABLE IF NOT EXISTS hidden_calendars(id TEXT PRIMARY KEY REFERENCES calendars(id) ON DELETE CASCADE);
      CREATE TABLE IF NOT EXISTS events(
        id TEXT PRIMARY KEY, calendar TEXT REFERENCES calendars(id) ON DELETE CASCADE,
        data TEXT, start INTEGER, end INTEGER, series TEXT, travel INTEGER, due INTEGER, second INTEGER, notified INTEGER DEFAULT 0);
      CREATE INDEX IF NOT EXISTS by_series ON events(series);
      CREATE INDEX IF NOT EXISTS span ON events(end,start);
      CREATE INDEX IF NOT EXISTS pending ON events(due) WHERE notified=0;
      CREATE TABLE IF NOT EXISTS undo(calendar TEXT REFERENCES calendars(id) ON DELETE CASCADE,data TEXT);
      CREATE TABLE IF NOT EXISTS pending_writes(
        signature TEXT PRIMARY KEY, calendar TEXT REFERENCES calendars(id) ON DELETE CASCADE,
        operation TEXT UNIQUE, undoId TEXT, matched TEXT, target TEXT, revision TEXT,
        start INTEGER, end INTEGER, synced INTEGER DEFAULT 0);
      CREATE TABLE IF NOT EXISTS loaded_windows(
        calendar TEXT REFERENCES calendars(id) ON DELETE CASCADE,
        start INTEGER, end INTEGER);
      CREATE INDEX IF NOT EXISTS by_window ON loaded_windows(calendar, start, end);
      CREATE TABLE IF NOT EXISTS state(seq INTEGER);
      INSERT INTO state SELECT 0 WHERE NOT EXISTS(SELECT 1 FROM state);
      INSERT OR IGNORE INTO calendars VALUES('local',NULL,'{"id":"local","name":"Personal"}',NULL);
    `);
  }
  get undo() {
    return JSON.parse(this.db.prepare('SELECT data FROM undo').get()?.data ?? 'null');
  }
  set undo(change) {
    this.db.exec('DELETE FROM undo');
    if (change)
      this.db.prepare('INSERT INTO undo VALUES(?,?)').run(change.calendarId, JSON.stringify(change));
  }
  get revision() {
    return this.db.prepare('SELECT seq FROM state').get().seq;
  }
  commit(write) {
    this.db.exec('BEGIN IMMEDIATE');
    try {
      write();
      this.db.exec('UPDATE state SET seq=seq+1; COMMIT');
    } catch (error) {
      this.db.exec('ROLLBACK');
      throw error;
    }
  }
  changed() {
    this.db.exec('UPDATE state SET seq=seq+1');
  }
  calendars() {
    return this.db
      .prepare(
        `SELECT c.data, h.id IS NOT NULL AS hidden FROM calendars c
        LEFT JOIN hidden_calendars h ON c.id=h.id ORDER BY c.rowid`,
      )
      .all()
      .map((row) => ({ ...JSON.parse(row.data), hidden: Boolean(row.hidden) }));
  }
  setVisibility(calendarIds, visible) {
    const known = new Set(this.calendars().map((c) => c.id));
    if (calendarIds.some((id) => !known.has(id))) throw Error('Calendar changed. Refresh and try again.');
    const write = this.db.prepare(
      visible
        ? 'DELETE FROM hidden_calendars WHERE id=?'
        : 'INSERT OR IGNORE INTO hidden_calendars VALUES(?)',
    );
    this.commit(() => {
      for (const id of calendarIds) write.run(id);
    });
  }
  event(id) {
    const row = this.db.prepare('SELECT data FROM events WHERE id=?').get(id);
    return row && JSON.parse(row.data);
  }
  range({ startMs, endMs, calendarId = null }, travel = false) {
    return this.db
      .prepare(
        `SELECT data FROM events WHERE start-CASE WHEN ? THEN travel ELSE 0 END < ? AND end > ?
      AND (? IS NULL OR calendar=?) ORDER BY start,end,id`,
      )
      .all(Number(travel), endMs, startMs, calendarId, calendarId)
      .map((row) => JSON.parse(row.data));
  }
  search({ query, startMs = null, endMs = null, calendarId = null, limit = 50, includeHidden = true, nowMs = null }) {
    const needle = query.toLowerCase();
    const rows = this.db
      .prepare(
        `SELECT e.data FROM events e
      LEFT JOIN hidden_calendars h ON h.id=e.calendar
      WHERE (? IS NULL OR e.end > ?) AND (? IS NULL OR e.start < ?)
      AND (? IS NULL OR e.calendar=?)
      AND (? OR h.id IS NULL)
      ORDER BY e.start,e.end,e.id`,
      )
      .all(startMs, startMs, endMs, endMs, calendarId, calendarId, Number(includeHidden));
    const hasMatch = (event) =>
      [event.title, event.location, event.notes, event.organizer, ...(event.guests ?? [])]
        .filter(Boolean)
        .join('\n')
        .toLowerCase()
        .includes(needle);
    if (nowMs != null && startMs == null && endMs == null) {
      const upcoming = [];
      const past = [];
      for (const row of rows) {
        const event = JSON.parse(row.data);
        if (!hasMatch(event)) continue;
        if (event.endMs >= nowMs) {
          upcoming.push(event);
          if (upcoming.length >= limit) return upcoming;
        } else {
          past.push(event);
        }
      }
      return [...upcoming, ...past.reverse()].slice(0, limit);
    }
    const matches = [];
    for (const row of rows) {
      const event = JSON.parse(row.data);
      if (hasMatch(event)) {
        matches.push(event);
        if (matches.length >= limit) break;
      }
    }
    return matches;
  }
  series(seriesId) {
    return this.db
      .prepare('SELECT data FROM events WHERE id=? OR series=? ORDER BY start,end,id')
      .all(seriesId, seriesId)
      .map((row) => JSON.parse(row.data));
  }
  removeSeries(id) {
    this.db
      .prepare('DELETE FROM pending_writes WHERE matched=? OR matched IN (SELECT id FROM events WHERE series=?)')
      .run(id, id);
    this.db.prepare('DELETE FROM events WHERE id=? OR series=?').run(id, id);
  }
  removeSeriesFrom(seriesId, fromStartMs) {
    this.db
      .prepare(
        'DELETE FROM pending_writes WHERE matched IN (SELECT id FROM events WHERE (id=? OR series=?) AND start>=?)',
      )
      .run(seriesId, seriesId, fromStartMs);
    this.db.prepare('DELETE FROM events WHERE (id=? OR series=?) AND start>=?').run(seriesId, seriesId, fromStartMs);
  }
  remove(id) {
    this.db.prepare('DELETE FROM pending_writes WHERE matched=?').run(id);
    this.db.prepare('DELETE FROM events WHERE id=?').run(id);
  }
  put(event) {
    const existing = this.event(event.id);
    if (existing && existing.revision !== event.revision) {
      this.db.prepare('DELETE FROM pending_writes WHERE matched=?').run(event.id);
    }
    const { id, calendarId, startMs, endMs, reminderMinutes, response } = event;
    const travel = (event.travelMinutes || 0) * 60000;
    const alert = (minutes) =>
      minutes >= 0 && response !== 'declined' ? startMs - travel - minutes * 60000 : null;
    const times = [...new Set([alert(reminderMinutes), alert(event.secondReminderMinutes)])]
      .filter((v) => v != null)
      .sort((a, b) => a - b);
    this.db
      .prepare(
        `INSERT INTO events(id,calendar,data,start,end,series,travel,due,second) VALUES(?,?,?,?,?,?,?,?,?)
      ON CONFLICT(id) DO UPDATE SET data=excluded.data,start=excluded.start,end=excluded.end,
      series=excluded.series,travel=excluded.travel,
      notified=CASE WHEN due IS excluded.due AND second IS excluded.second THEN notified ELSE 0 END,
      due=excluded.due,second=excluded.second`,
      )
      .run(
        id,
        calendarId,
        JSON.stringify(event),
        startMs,
        endMs,
        event.seriesId ?? null,
        travel,
        times[0] ?? null,
        times[1] ?? null,
      );
  }
  get uncertain() {
    return Boolean(this.db.prepare('SELECT 1 FROM pending_writes WHERE synced=0 LIMIT 1').get());
  }
  byOperation(calendarId, operation) {
    const row = this.db
      .prepare("SELECT data FROM events WHERE calendar=? AND json_extract(data,'$.operationId')=? LIMIT 1")
      .get(calendarId, operation);
    return row && JSON.parse(row.data);
  }
  pending(signature) {
    return this.db.prepare('SELECT * FROM pending_writes WHERE signature=?').get(signature);
  }
  beginWrite(signature, calendarId, undoId, target, event = target) {
    const operation = randomUUID().replaceAll('-', '');
    this.db.prepare(
      'INSERT INTO pending_writes(signature, calendar, operation, undoId, target, revision, start, end, synced) VALUES(?,?,?,?,?,?,?,?,0)',
    ).run(
      signature,
      calendarId,
      operation,
      undoId,
      target?.id ?? null,
      target?.revision ?? null,
      event?.startMs ?? null,
      event?.endMs ?? null,
    );
    return operation;
  }
  uncertainSpans(calendarId) {
    return this.db
      .prepare(
        'SELECT start AS startMs, end AS endMs FROM pending_writes WHERE calendar=? AND matched IS NULL AND start IS NOT NULL AND end IS NOT NULL',
      )
      .all(calendarId);
  }
  markUncertain(signature) {
    this.db.prepare('UPDATE pending_writes SET synced=0 WHERE signature=?').run(signature);
  }
  finishWrite(signature) {
    this.db.prepare('DELETE FROM pending_writes WHERE signature=?').run(signature);
  }
  reconcile(calendar, events, window = null) {
    const pending = this.db
      .prepare('SELECT * FROM pending_writes WHERE calendar=? AND matched IS NULL')
      .all(calendar.id);
    const spans = window ? [].concat(window) : null;
    const inWindow = (write) =>
      !spans ||
      write.start == null ||
      write.end == null ||
      spans.some((w) => w.startMs <= write.start && w.endMs >= write.end);
    for (const write of pending) {
      if (write.target) {
        const changed = this.event(write.target)?.revision !== write.revision;
        if (!changed && !inWindow(write)) continue;
        if (write.undoId && changed && this.undo?.changeId === write.undoId) {
          this.undo = null;
        }
        this.finishWrite(write.signature);
        continue;
      }
      const match = events.find((e) => !e.deleted && e.operationId === write.operation);
      if (!match) {
        if (inWindow(write)) {
          this.db.prepare('UPDATE pending_writes SET synced=1 WHERE signature=?').run(write.signature);
        }
        continue;
      }
      if (write.undoId) {
        if (this.undo?.changeId === write.undoId) this.undo = null;
        this.finishWrite(write.signature);
      } else {
        this.db
          .prepare('UPDATE pending_writes SET matched=?, synced=1 WHERE signature=?')
          .run(match.id, write.signature);
      }
    }
  }
  cursor(id) {
    return JSON.parse(this.db.prepare('SELECT cursor FROM calendars WHERE id=?').get(id)?.cursor ?? 'null');
  }
  windows(calendarId) {
    return this.db
      .prepare('SELECT start AS startMs, end AS endMs FROM loaded_windows WHERE calendar=? ORDER BY start')
      .all(calendarId);
  }
  recordWindow(calendarId, startMs, endMs) {
    const existing = this.db
      .prepare('SELECT start, end FROM loaded_windows WHERE calendar=? AND end>=? AND start<=?')
      .all(calendarId, startMs, endMs);
    let start = startMs;
    let end = endMs;
    for (const row of existing) {
      if (row.start < start) start = row.start;
      if (row.end > end) end = row.end;
    }
    if (existing.length) {
      this.db
        .prepare('DELETE FROM loaded_windows WHERE calendar=? AND end>=? AND start<=?')
        .run(calendarId, startMs, endMs);
    }
    this.db.prepare('INSERT INTO loaded_windows(calendar, start, end) VALUES(?,?,?)').run(calendarId, start, end);
  }
  covers(calendarId, startMs, endMs) {
    return Boolean(
      this.db
        .prepare('SELECT 1 FROM loaded_windows WHERE calendar=? AND start<=? AND end>=? LIMIT 1')
        .get(calendarId, startMs, endMs),
    );
  }
  needsRange({ startMs, endMs, calendarId = null }) {
    return this.calendars().some(
      (c) => c.account && (!calendarId || c.id === calendarId) && !this.covers(c.id, startMs, endMs),
    );
  }
  replaceRange(calendar, { events, window }) {
    this.commit(() => {
      const keep = new Set(events.filter((e) => !e.deleted).map((e) => e.id));
      for (const { id } of this.db
        .prepare('SELECT id FROM events WHERE calendar=? AND start<? AND end>?')
        .all(calendar.id, window.endMs, window.startMs)) {
        if (!keep.has(id)) this.remove(id);
      }
      for (const event of events) event.deleted ? this.remove(event.id) : this.put(event);
      this.recordWindow(calendar.id, window.startMs, window.endMs);
      this.reconcile(calendar, events, window);
    });
  }
  replace(calendar, { events, cursor, full, window, covered, resources }) {
    this.commit(() => {
      this.db
        .prepare(
          `INSERT INTO calendars VALUES(?,?,?,?) ON CONFLICT(id)
        DO UPDATE SET data=excluded.data,cursor=excluded.cursor`,
        )
        .run(calendar.id, calendar.account, JSON.stringify(calendar), JSON.stringify(cursor));
      if (full) {
        const keep = new Set(events.filter((e) => !e.deleted).map((e) => e.id));
        const existing = window
          ? this.db
              .prepare('SELECT id FROM events WHERE calendar=? AND start<? AND end>?')
              .all(calendar.id, window.endMs, window.startMs)
          : this.db.prepare('SELECT id FROM events WHERE calendar=?').all(calendar.id);
        for (const { id } of existing) {
          if (!keep.has(id)) this.remove(id);
        }
      } else if (resources?.length) {
        // Each changed DAV resource replaces its complete set of occurrences.
        // Leave unchanged ids in place so upsert preserves delivered alarms.
        const keep = new Set(events.filter((e) => !e.deleted).map((e) => e.id));
        const rows = this.db.prepare('SELECT id FROM events WHERE id=? OR series=?');
        for (const resource of resources) {
          for (const { id } of rows.all(resource, resource)) if (!keep.has(id)) this.remove(id);
        }
      }
      for (const event of events) event.deleted ? this.remove(event.id) : this.put(event);
      const syncedWindows = window ? [window] : covered ? [].concat(covered) : [];
      if (full || syncedWindows.length) {
        this.db.prepare('DELETE FROM loaded_windows WHERE calendar=?').run(calendar.id);
        if (syncedWindows.length) {
          for (const w of syncedWindows) this.recordWindow(calendar.id, w.startMs, w.endMs);
        } else if (full) {
          this.recordWindow(calendar.id, 0, 8640000000000000);
        }
      }
      this.reconcile(calendar, events, syncedWindows.length ? syncedWindows : null);
    });
  }
  prune(predicate) {
    const stale = this.calendars().filter((c) => c.account && predicate(c));
    if (stale.length)
      this.commit(() => {
        for (const { id } of stale) this.db.prepare('DELETE FROM calendars WHERE id=?').run(id);
      });
  }
  async remind(now, notifications, schedule) {
    const pending =
      'FROM (SELECT *, CASE notified WHEN 0 THEN due WHEN 1 THEN second END AS alarm FROM events) WHERE alarm IS NOT NULL AND end>?';
    try {
      for (const { id, data, due, second } of this.db
        .prepare('SELECT id,data,due,second ' + pending + ' AND alarm<=? ORDER BY alarm')
        .all(now, now)) {
        const event = JSON.parse(data);
        await notifications.raise({
          itemId: id,
          title: event.title.slice(0, 120),
          body: [formatReminderWhen(event, now), event.location].filter(Boolean).join(' · '),
          itemData: { eventId: id, startMs: event.startMs, allDay: Boolean(event.allDay) },
        });
        this.db
          .prepare('UPDATE events SET notified=? WHERE id=? AND due=?')
          .run(second != null && second <= now ? 2 : 1, id, due);
      }
    } finally {
      const { next } = this.db.prepare('SELECT min(alarm) AS next ' + pending).get(now);
      if (next != null)
        await schedule.set({ id: 'reminders', revision: randomUUID(), dueAtMs: Math.max(next, now + 30000) });
      else await schedule.cancel('reminders');
    }
  }
}
