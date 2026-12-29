// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { apiProvider } from './providers.mjs';
import { davProvider } from './dav.mjs';
import { key } from './store.mjs';

export function remoteCalendars(accounts, request, clock = Date.now) {
  const provider = (a) => (a.authKind === 'secret' ? davProvider(a, request, clock) : apiProvider(a, request, clock));
  const matches = (a, c) => a.bindingId === c.bindingId && a.host === c.host;
  const day = 86400000;
  async function syncCalendar(store, api, c) {
    const cursor = store.cursor(c.id);
    const pending = store.uncertainSpans(c.id);
    const windows = store.windows(c.id);
    const page = await api.read(c, cursor, windows).catch((error) => {
      if (cursor && error.status === 410) return api.read(c, null, windows);
      throw error;
    });
    store.replace(c, page);
    for (const span of pending) {
      if (store.covers(c.id, span.startMs, span.endMs)) continue;
      const extra = await api.readRange(c, {
        startMs: Math.max(0, span.startMs - day),
        endMs: Math.min(8640000000000000 - 1, span.endMs + day),
      });
      store.replaceRange(c, extra);
    }
  }
  return {
    async sync(store, target) {
      if (target) {
        const a = (await accounts()).find((a) => matches(a, target));
        if (!a) throw Error('Reconnect the account in Calendar or Mail.');
        const { hidden, ...clean } = target;
        await syncCalendar(store, provider(a), clean);
        return;
      }
      const active = await accounts();
      store.prune((c) => !active.some((a) => matches(a, c)));
      let failed = false;
      for (const a of active) {
        const api = provider(a);
        try {
          const calendars = await api.list();
          store.prune((c) => matches(a, c) && !calendars.some((item) => item.remoteId === c.remoteId));
          for (const item of calendars) {
            const c = {
              ...item,
              id: key(a.bindingId, a.host, item.remoteId),
              host: a.host,
              bindingId: a.bindingId,
              account: a.account,
              authKind: a.authKind,
            };
            try {
              await syncCalendar(store, api, c);
            } catch {
              failed = true;
            }
          }
        } catch {
          failed = true;
        }
      }
      if (failed)
        throw Error('Some calendars could not sync. Check your connection and account in Calendar or Mail.');
    },
    async loadRange(store, { startMs, endMs, calendarId = null }) {
      const targets = store
        .calendars()
        .filter((c) => c.account && (!calendarId || c.id === calendarId) && !store.covers(c.id, startMs, endMs));
      if (!targets.length) return true;
      let active;
      try {
        active = await accounts();
      } catch {
        // Keep cached events visible when Mail is unreachable; leave window unloaded so next read retries.
        return false;
      }
      let failed = false;
      for (const target of targets) {
        const a = active.find((item) => matches(item, target));
        if (!a) continue;
        const { hidden, ...clean } = target;
        try {
          const page = await provider(a).readRange(clean, { startMs, endMs });
          store.replaceRange(clean, page);
        } catch {
          // Keep cached events visible offline; leave window unloaded so next online read retries.
          failed = true;
        }
      }
      return !failed;
    },
    async mutate(c, action, event, operation) {
      const a = (await accounts()).find((a) => matches(a, c));
      if (!a) throw Object.assign(Error('Reconnect the account in Calendar or Mail.'), { notSent: true });
      return provider(a).mutate(c, action, event, operation);
    },
  };
}
