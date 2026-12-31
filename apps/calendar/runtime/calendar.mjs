// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { randomUUID } from 'node:crypto';
import { readFileSync } from 'node:fs';
import { occurrenceDay, occurrences } from './series.mjs';
import { Store, formatEventWhen } from './store.mjs';
import { writeRemote } from './write.mjs';

const { uiActions } = JSON.parse(readFileSync(new URL('../schemas/ui-actions.json', import.meta.url)));

function range({ startMs, endMs }) {
  if (
    ![startMs, endMs].every((ms) => Number.isSafeInteger(ms) && ms >= 0 && ms < 8640000000000000) ||
    endMs <= startMs
  ) {
    throw Error('End must be after start.');
  }
}
function visible({ remoteId, source, operationId, exdates, ...event }) {
  return event;
}
function restorable({ remoteId, source, operationId, ...event }) {
  return event;
}

// Confirmation cards allow twelve rows of 400 characters. Keep addresses whole.
function addRecipients(rows, label, addresses) {
  for (const address of addresses) {
    const current = rows.at(-1);
    if (current?.label === label && current.value.length + address.length + 2 <= 400) {
      current.value += ', ' + address;
    } else {
      if (rows.length >= 12 || address.length > 400)
        throw Error(
          'Too many recipients for this confirmation. Use a smaller guest list or review and send with your calendar provider.',
        );
      rows.push({ label, value: address });
    }
  }
}

export function createCalendar({
  file,
  schedule,
  notifications,
  remote,
  contacts = null,
  now = Date.now,
  warn = () => {},
}) {
  const store = new Store(file);
  let tail = Promise.resolve();
  function serial(fn) {
    const task = tail.then(fn);
    tail = task.catch(() => {});
    return task;
  }
  const remind = () => store.remind(now(), notifications, schedule);
  function undoSummary() {
    const change = store.undo;
    if (!change) return null;
    const { changeId, title, action, id, revision } = change;
    if ((store.event(id)?.revision ?? null) !== revision) return null;
    return { changeId, title, action };
  }
  const pendingInbox = () =>
    store
      .range({ startMs: now(), endMs: 8640000000000000 })
      .filter((e) => e.invited && !['accepted', 'tentative', 'declined'].includes(e.response));
  const list = () => ({
    undo: undoSummary(),
    uncertain: store.uncertain,
    pendingInvitations: pendingInbox().length,
    calendars: store.calendars().map(({ id, name, account, readOnly, hidden, authKind }) => ({
      id,
      name,
      account,
      readOnly,
      hidden,
      ...(authKind === 'secret' || !account ? { supportsOptions: true } : {}),
    })),
  });
  function readWithRange(input, read) {
    range(input);
    if (!remote?.loadRange || !store.needsRange(input)) return read();
    return serial(async () => {
      if (store.needsRange(input)) {
        await remote.loadRange(store, input);
        await remind();
      }
      return read();
    });
  }
  const tools = {
    view_actions: () => uiActions,
    view_state: () => ({ ...list(), revision: store.revision }),
    view_changes: ({ since = 0 } = {}) => ({
      latest: store.revision,
      dropped: since !== store.revision,
      changes: [],
    }),
    calendar_list: list,
    calendar_set_visibility: ({ calendarIds, visible }) =>
      serial(() => {
        store.setVisibility(calendarIds, visible);
        return list();
      }),
    calendar_inbox: () => ({
      events: pendingInbox().map(visible),
    }),
    /** Each email address of the people a search in the person's contacts finds. Calendar works without contacts. */
    calendar_people: async ({ query } = {}) => {
      let people = [];
      try {
        people = (await contacts?.search(String(query ?? ''), 20)) ?? [];
      } catch {
        // Never leak contact queries or error details; degrade cleanly without contacts.
      }
      return {
        people: people.flatMap((person) =>
          (person.emails ?? []).map((email) => ({ name: person.name, address: email.address })),
        ),
      };
    },
    calendar_events: (input) => readWithRange(input, () => ({ events: store.range(input).map(visible) })),
    calendar_search: (input = {}) => {
      const query = typeof input.query === 'string' ? input.query.trim() : '';
      if (!query || query.length > 160) throw Error('Enter a search term.');
      const limit = input.limit == null ? 50 : input.limit;
      if (!Number.isInteger(limit) || limit < 1 || limit > 200) throw Error('Check the search limit.');
      const { startMs = null, endMs = null, calendarId = null, includeHidden = true } = input;
      const run = () => ({
        events: store.search({ query, startMs, endMs, calendarId, limit, includeHidden, nowMs: now() }).map(visible),
      });
      if (startMs != null && endMs != null) {
        return readWithRange({ startMs, endMs, calendarId }, run);
      }
      for (const bound of [startMs, endMs]) {
        if (bound != null && (!Number.isInteger(bound) || bound < 0 || bound > 8640000000000000)) {
          throw Error('Check the start and end time.');
        }
      }
      return run();
    },
    calendar_availability: (input) =>
      readWithRange(input, () => ({
        busy: store
          .range(input, true)
          .filter((e) => !e.free && e.response !== 'declined')
          .map(({ startMs, endMs, travelMinutes = 0 }) => ({
            startMs: Math.max(input.startMs, startMs - travelMinutes * 60000),
            endMs: Math.min(input.endMs, endMs),
          })),
      })),
    calendar_sync: () =>
      serial(async () => {
        try {
          await remote.sync(store);
        } finally {
          await remind();
        }
        return list();
      }),
  };

  function prepare(action, input, confirmed, undoing = false) {
    const old = action === 'create' ? null : store.event(input.id);
    if (old?.readOnly) throw Error('Change this recurring event in its source calendar.');
    if (action !== 'create' && (!old || input.revision !== old.revision))
      throw Error('Event changed. Refresh and try again.');
    const { scope: requestedScope, exdates: inputExdates, ...fields } = input;
    const scope = requestedScope ?? 'all';
    if (!['this', 'future', 'all'].includes(scope)) throw Error('Choose which repeating events to change.');
    const event = {
      location: '',
      notes: '',
      guests: [],
      reminderMinutes: -1,
      ...old,
      ...fields,
      ...(undoing && Array.isArray(inputExdates) && inputExdates.length ? { exdates: inputExdates } : {}),
    };
    const calendar = store.calendars().find((c) => c.id === event.calendarId);
    if (!calendar || calendar.readOnly || (old && old.calendarId !== event.calendarId))
      throw Error('Choose a writable calendar.');
    if (calendar.account && scope !== 'all')
      throw Error('Only local repeating events support changing this or future occurrences.');
    if (old?.seriesId && old.seriesId !== old.id && (calendar.account || scope === 'all'))
      throw Error('Edit the first event to change the series.');
    if (action === 'edit' && scope === 'this') {
      delete event.seriesId;
      delete event.exdates;
      event.repeat = '';
      event.until = '';
    } else if (action === 'edit' && scope === 'future') {
      if (!event.repeat) {
        delete event.seriesId;
        delete event.exdates;
        event.until = '';
      } else if (old?.seriesId && old.id !== old.seriesId && event.exdates?.length) {
        const splitDay = occurrenceDay(old);
        const kept = event.exdates.filter((d) => d > splitDay);
        if (kept.length) event.exdates = kept;
        else delete event.exdates;
      }
    } else if (action === 'edit' && !event.repeat) {
      delete event.exdates;
    }
    if (action === 'respond' && !old.invited) throw Error('This event has no invitation.');
    if (old?.invited && action !== 'respond') throw Error('Reply to this invitation instead.');
    const supportsOptions = !calendar.account || calendar.authKind === 'secret';
    if (
      !supportsOptions &&
      (event.repeat || event.travelMinutes || event.url || event.secondReminderMinutes >= 0)
    )
      throw Error('Choose Personal or a CalDAV calendar for these event options.');
    range(event);
    if (event.repeat) occurrences(event);
    if (event.allDay && (event.startMs % 86400000 || event.endMs % 86400000))
      throw Error('All-day events require whole dates.');
    event.title = event.title.trim();
    if (!event.title || /[\r\n]/.test(event.title)) throw Error('Enter an event title.');
    if (!calendar.account && event.guests.length)
      throw Error('To invite guests, choose a connected calendar.');
    if (event.guests.some((g) => !/^[^\s@,]+@[^\s@,]+$/.test(g))) throw Error('Check guest email addresses.');
    const notify = Boolean(event.guests.length || old?.guests.length || old?.invited);
    if (notify !== confirmed)
      throw Error(
        notify ? 'Use the confirmed meeting action for events with guests.' : 'Use the private event action.',
      );
    return { calendar, event, old, scope };
  }

  const meetings = { invite: 'create', update_meeting: 'edit', cancel_meeting: 'delete', respond: 'respond' };
  for (const [suffix, action] of Object.entries(meetings)) {
    const name = 'calendar_' + suffix;
    tools[name + '_preview'] = (input) => {
      const { calendar, event: e, old } = prepare(action, input, true);
      const actions = {
        invite: 'Invite guests',
        update_meeting: 'Update meeting',
        cancel_meeting: 'Cancel meeting',
        respond: 'Reply to invitation',
      };
      const fields = {
        Action: actions[suffix],
        Calendar: [calendar.account, calendar.name].filter(Boolean).join(' · '),
        Event: e.title,
        When: formatEventWhen(e),
        Response: action === 'respond' && e.response,
      };
      const rows = [];
      function addFields(values) {
        for (const [label, raw] of Object.entries(values)) {
          if (!raw || rows.length === 12) continue;
          const value = String(raw)
            .replace(/\p{Cc}/gu, ' ')
            .trim();
          if (value) rows.push({ label, value: value.length > 400 ? value.slice(0, 399) + '…' : value });
        }
      }
      addFields(fields);
      if (action === 'respond' && e.organizer) addRecipients(rows, 'Organizer', [e.organizer]);
      if (action === 'edit') {
        addRecipients(
          rows,
          'Added',
          e.guests.filter((g) => !old.guests.includes(g)),
        );
        addRecipients(
          rows,
          'Removed',
          old.guests.filter((g) => !e.guests.includes(g)),
        );
        addRecipients(
          rows,
          'Guests',
          e.guests.filter((g) => old.guests.includes(g)),
        );
      } else {
        addRecipients(rows, 'Guests', e.guests);
      }
      addFields({
        Organizer: action !== 'respond' && e.organizer,
        Location: e.location,
        Notes: e.notes,
        Availability: e.free ? 'Free' : 'Busy',
        Alerts: e.reminderMinutes >= 0 ? e.reminderMinutes + ' min before' : 'None',
      });
      return { rows };
    };
    tools[name] = (input) => serial(() => apply(action, input, true));
  }
  for (const action of ['create', 'edit', 'delete']) {
    tools['calendar_' + action] = (input) => serial(() => apply(action, input, false));
  }
  async function apply(action, input, confirmed, undoing = false) {
    const { calendar, event, old, scope } = prepare(action, input, confirmed, undoing);
    const detachedThis = action === 'edit' && scope === 'this' && Boolean(old?.seriesId);
    const splitFuture = action === 'edit' && scope === 'future' && Boolean(old?.seriesId) && old.id !== old.seriesId;
    const { updated, signature, recovered } = calendar.account
      ? await writeRemote(store, remote, calendar, action, event, undoing)
      : {
          updated: {
            ...event,
            id: detachedThis || splitFuture ? randomUUID() : (event.id ?? randomUUID()),
            revision: randomUUID(),
          },
        };
    if (recovered) {
      store.commit(() => {
        store.finishWrite(signature);
        store.undo = null;
      });
      await remind().catch(warn);
      return visible(updated);
    }
    const series =
      action === 'delete' ? [] : Array.isArray(updated) ? updated : occurrences(updated);
    const primary = series[0] ?? updated;
    store.commit(() => {
      if (signature) store.finishWrite(signature);
      if (action !== 'create') {
        if (scope === 'this') {
          const remaining = old?.seriesId ? store.series(old.seriesId).filter((e) => e.id !== old.id) : [];
          store.remove(old.id);
          if (remaining.length) {
            const oldDay = occurrenceDay(old);
            const promotedRoot = old.id === old.seriesId ? remaining[0].id : old.seriesId;
            for (const entry of remaining) {
              const exdates = [...new Set([...(entry.exdates ?? []), oldDay])].sort();
              store.put({ ...entry, seriesId: promotedRoot, exdates });
            }
          }
        } else if (scope === 'future') {
          const surviving = old?.seriesId
            ? store.series(old.seriesId).filter((e) => e.startMs < old.startMs)
            : [];
          store.removeSeriesFrom(old.seriesId ?? old.id, old.startMs);
          if (surviving.length) {
            const lastDay = occurrenceDay(surviving.at(-1));
            for (const entry of surviving) {
              const keptExdates = (entry.exdates ?? []).filter((d) => d <= lastDay);
              const truncated = { ...entry, until: lastDay };
              if (keptExdates.length) truncated.exdates = keptExdates;
              else delete truncated.exdates;
              store.put(truncated);
            }
          }
        } else {
          store.removeSeries(old?.seriesId ?? event.id);
        }
      }
      for (const entry of series) store.put(entry);
      store.undo =
        confirmed || undoing || scope !== 'all'
          ? null
          : {
              changeId: randomUUID(),
              action,
              title: event.title,
              calendarId: calendar.id,
              id: primary?.id ?? event.id,
              revision: action === 'delete' ? null : primary.revision,
              old,
            };
    });
    if (action !== 'create') await Promise.resolve(notifications.clear([old?.id ?? event.id])).catch(warn);
    await remind().catch(warn);
    return action === 'delete' ? { deleted: true } : visible(primary);
  }
  tools.calendar_undo = ({ changeId }) =>
    serial(async () => {
      if (!changeId || undoSummary()?.changeId !== changeId)
        throw Error('Event changed. Refresh and try again.');
      const { action, id, revision, old } = store.undo;
      if (action === 'create') return apply('delete', { id, revision }, false, true);
      if (action === 'edit') return apply('edit', { ...old, revision }, false, true);
      return apply('create', restorable(old), false, true);
    });

  async function poll() {
    try {
      await tools.calendar_sync();
    } finally {
      await schedule.set({ id: 'sync', revision: randomUUID(), dueAtMs: now() + 300000 });
    }
  }
  return {
    tools,
    wake: ({ id }) => (id === 'sync' ? poll() : serial(remind)),
    lifecycle: {
      async startup() {
        await remind();
        await schedule.set({ id: 'sync', revision: randomUUID(), dueAtMs: now() + 5000 });
        return { started: true };
      },
      health_check: () => ({ status: 'ok' }),
      async shutdown() {
        await tail;
        store.db.close();
        return { stopped: true };
      },
    },
  };
}
