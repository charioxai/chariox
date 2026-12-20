import { apiProvider } from './providers.mjs';
import { davProvider } from './dav.mjs';
import { key } from './store.mjs';

export function remoteCalendars(accounts, request) {
  const provider = (a) => (a.authKind === 'secret' ? davProvider(a, request) : apiProvider(a, request));
  const matches = (a, c) => a.bindingId === c.bindingId && a.host === c.host;
  async function syncCalendar(store, api, c) {
    const cursor = store.cursor(c.id);
    const page = await api.read(c, cursor).catch((error) => {
      if (cursor && error.status === 410) return api.read(c, null);
      throw error;
    });
    store.replace(c, page);
  }
  return {
    async sync(store, target) {
      if (target) {
        const a = (await accounts()).find((a) => matches(a, target));
        if (!a) throw Error('Reconnect the account in Mail.');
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
      if (failed) throw Error('Some calendars could not sync. Check your connection and account in Mail.');
    },
    async mutate(c, action, event, operation) {
      const a = (await accounts()).find((a) => matches(a, c));
      if (!a) throw Object.assign(Error('Reconnect the account in Mail.'), { notSent: true });
      return provider(a).mutate(c, action, event, operation);
    },
  };
}
