import { randomUUID } from 'node:crypto';
import { readFileSync } from 'node:fs';
import { occurrences } from './series.mjs';
import { Store } from './store.mjs';

const { uiActions } = JSON.parse(readFileSync(new URL('../schemas/ui-actions.json', import.meta.url)));

function range({ startMs, endMs }) {
  if (
    ![startMs, endMs].every((ms) => Number.isSafeInteger(ms) && ms >= 0 && ms < 8640000000000000) ||
    endMs <= startMs
  ) {
    throw Error('End must be after start.');
  }
}
function visible({ remoteId, source, ...event }) {
  return event;
}

export function createCalendar({ file, schedule, notifications, remote, now = Date.now, warn = () => {} }) {
  const store = new Store(file);
  let tail = Promise.resolve();
  function serial(fn) {
    const task = tail.then(fn);
    tail = task.catch(() => {});
    return task;
  }
  const remind = () => store.remind(now(), notifications, schedule);
  const list = () => ({
    calendars: store.calendars().map(({ id, name, account, readOnly }) => ({ id, name, account, readOnly })),
  });
  const tools = {
    view_actions: () => uiActions,
    view_state: () => ({ ...list(), revision: store.revision }),
    view_changes: ({ since = 0 } = {}) => ({
      latest: store.revision,
      dropped: since !== store.revision,
      changes: [],
    }),
    calendar_list: list,
    calendar_inbox: () => ({
      events: store
        .range({ startMs: now(), endMs: 8640000000000000 })
        .filter((e) => e.invited && !['accepted', 'tentative', 'declined'].includes(e.response))
        .map(visible),
    }),
    calendar_events: (input) => {
      range(input);
      return { events: store.range(input).map(visible) };
    },
    calendar_availability: (input) => {
      range(input);
      return {
        busy: store
          .range(input, true)
          .filter((e) => !e.free && e.response !== 'declined')
          .map(({ startMs, endMs, travelMinutes = 0 }) => ({
            startMs: Math.max(input.startMs, startMs - travelMinutes * 60000),
            endMs: Math.min(input.endMs, endMs),
          })),
      };
    },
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

  function prepare(action, input) {
    const old = action === 'create' ? null : store.event(input.id);
    if (old?.seriesId && old.seriesId !== old.id) throw Error('Edit the first event to change the series.');
    if (action !== 'create' && (!old || input.revision !== old.revision))
      throw Error('Event changed. Refresh and try again.');
    const event = { location: '', notes: '', guests: [], reminderMinutes: -1, ...old, ...input };
    const calendar = store.calendars().find((c) => c.id === event.calendarId);
    if (!calendar || calendar.readOnly || (old && old.calendarId !== event.calendarId))
      throw Error('Choose a writable calendar.');
    if (action === 'respond' && !old.invited) throw Error('This event has no invitation.');
    if (old?.invited && action !== 'respond') throw Error('Reply to this invitation instead.');
    if (
      calendar.account &&
      (event.repeat || event.travelMinutes || event.url || event.secondReminderMinutes >= 0)
    )
      throw Error('Choose Personal for these event options.');
    range(event);
    if (event.allDay && (event.startMs % 86400000 || event.endMs % 86400000))
      throw Error('All-day events require whole dates.');
    event.title = event.title.trim();
    if (!event.title || /[\r\n]/.test(event.title)) throw Error('Enter an event title.');
    if (!calendar.account && event.guests.length)
      throw Error('To invite guests, choose a connected calendar.');
    if (event.guests.some((g) => !/^[^\s@,]+@[^\s@,]+$/.test(g))) throw Error('Check guest email addresses.');
    return { calendar, event };
  }

  for (const action of ['create', 'edit', 'respond', 'delete']) {
    const name = 'calendar_' + action;
    tools[name + '_preview'] = (input) => {
      const { calendar, event: e } = prepare(action, input);
      const fields = {
        Action: action,
        Calendar: [calendar.account, calendar.name].filter(Boolean).join(' · '),
        Event: e.title,
        When: new Date(e.startMs).toISOString() + ' – ' + new Date(e.endMs).toISOString(),
        Location: e.location,
        Guests: e.guests.join(', '),
        Response: e.response,
        Notes: e.notes,
        Repeats: e.repeat && e.repeat + ' through ' + e.until,
        URL: e.url,
        Availability: e.free ? 'Free' : 'Busy',
        Alerts:
          [e.reminderMinutes, e.secondReminderMinutes]
            .filter((m) => m >= 0)
            .map((m) => m + ' min before')
            .join(', ') || 'None',
        Travel: e.travelMinutes && e.travelMinutes + ' min',
      };
      return {
        rows: Object.entries(fields)
          .filter(([, v]) => v)
          .map(([label, v]) => ({
            label,
            value: String(v)
              .replace(/\p{Cc}/gu, ' ')
              .trim()
              .slice(0, 380),
          }))
          .filter(({ value }) => value),
      };
    };
    tools[name] = (input) =>
      serial(async () => {
        const { calendar, event } = prepare(action, input);
        const updated = calendar.account
          ? await remote.mutate(calendar, action, event)
          : { ...event, id: event.id ?? randomUUID(), revision: randomUUID() };
        const series = action === 'delete' ? [] : occurrences(updated);
        store.commit(() => {
          if (action !== 'create') store.removeSeries(event.id);
          for (const entry of series) store.put(entry);
        });
        if (action !== 'create') await Promise.resolve(notifications.clear([event.id])).catch(warn);
        await remind().catch(warn);
        return action === 'delete' ? { deleted: true } : visible(updated);
      });
  }

  async function poll() {
    try {
      await tools.calendar_sync();
    } finally {
      await schedule.set({ id: 'sync', dueAtMs: now() + 300000 });
    }
  }
  return {
    tools,
    wake: ({ id }) => (id === 'sync' ? poll() : serial(remind)),
    lifecycle: {
      async startup() {
        await remind();
        await schedule.set({ id: 'sync', dueAtMs: now() + 5000 });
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
