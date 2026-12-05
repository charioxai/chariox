import { createHandlers, ResourceScope } from './core.js';
import { createFetch, Headers, AppResponse } from './http.js';
import { createFeed } from './feed.js';
import registry from 'chariox:app/registry@1.0.0';
import state from 'chariox:app/state@1.0.0';
import schedule from 'chariox:app/schedule@1.0.0';
import events from 'chariox:app/events@1.0.0';
import connections from 'chariox:app/connections@1.0.0';
import files from 'chariox:app/files@1.0.0';
import http from 'chariox:app/http@1.0.0';
import log from 'chariox:app/log@1.0.0';
import host from 'chariox:app/host@1.0.0';
import validation from 'chariox:app/validation@1.0.0';

// Contained Node.js LTS provides native TextEncoder/TextDecoder, AbortController/AbortSignal,
// crypto.getRandomValues, timers, and URL natively; only brokered HTTP fetch is exported here.
export const fetch = createFetch(http);

export {
  createFeed,
  registry,
  state,
  schedule,
  events,
  connections,
  files,
  http,
  log,
  host,
  validation,
  ResourceScope,
  Headers,
  AppResponse,
};

export function defineApp(app) {
  return createHandlers(app, {
    registry,
    context: resources => ({
      fetch: createFetch(http, resources),
      async subscribe(name) {
        resources.signal.throwIfAborted();
        return resources.own(events.subscribe(name), stream => stream.return());
      },
    }),
  });
}
