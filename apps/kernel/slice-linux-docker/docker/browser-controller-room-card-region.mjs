// Use the existing card geometry/verification engine on the already-leased Room browser.
// This adapter never starts a browser or chooses a different target.
import { readFile, mkdir, open, rename, unlink } from 'node:fs/promises';
import path from 'node:path';
import { randomUUID, createHash } from 'node:crypto';
import { rememberCardReferences, resolveCardRegion, forgetCardAnchor } from './kernel-browser-card-region.mjs';
import { restoreCardFrames } from './kernel-browser-card-frame.mjs';
import { UserDomainRefusal } from './kernel-browser-refusal.mjs';

function retainedIdentity(params) {
  const request = params?.request;
  if (!request || typeof params.session_id !== 'string' || !params.session_id
      || typeof request.card_id !== 'string' || !request.card_id
      || typeof request.tab_id !== 'string' || !request.tab_id) throw new Error('Invalid bound Room card region');
  return { scope: params.session_id, request };
}

async function roomCardHost(browser, params, scope) {
  // Reserve the canonical controller owner before the first asynchronous read.
  let initialization = browser.roomCardRegionInitialization;
  if (initialization && initialization.scope !== scope) throw new UserDomainRefusal('foreign_owner');
  if (!initialization) {
    initialization = {scope, disposed:false};
    browser.roomCardRegionInitialization = initialization;
  }
  if (!initialization.promise) {
    initialization.promise = (async () => {
      if (!params.state_path) throw new Error('Room card region state directory is unavailable');
      // Different Room controllers can share a private runtime root, never a captured registry file.
      const statePath = `${params.state_path}.${createHash('sha256').update(scope).digest('hex')}.json`;
      let saved;
      try { saved = JSON.parse(await readFile(statePath, 'utf8')); }
      catch (error) { if (error.code !== 'ENOENT') throw error; }
      const host = { browser, scope, cardReferences:new Map(), cardAnchors:new Map(), cardFrames:restoreCardFrames(saved),
        cardFrameRevision:0, savedCardFrameRevision:0, tabs:new Map(), generation:0, saving:Promise.resolve(),
        async save() {
          const write = async () => {
            const bytes = JSON.stringify([...host.cardFrames]);
            await mkdir(path.dirname(statePath), { recursive:true, mode:0o700 });
            const temporary = `${statePath}.${randomUUID()}.tmp`;
            try {
              const file = await open(temporary, 'wx', 0o600);
              try { await file.writeFile(bytes); await file.sync(); } finally { await file.close(); }
              await rename(temporary, statePath);
            } catch (error) {
              await unlink(temporary).catch(() => undefined);
              throw error;
            }
            const directory = await open(path.dirname(statePath), 'r');
            try { await directory.sync(); } finally { await directory.close(); }
          };
          const result = host.saving.then(write);
          // Each caller receives its write failure; a completed failure cannot strand later saves.
          host.saving = result.catch(() => {});
          return result;
        },
        async displayTarget(binding) {
          if (binding.generation !== this.generation) throw new UserDomainRefusal('stale_reference');
          const tab = this.tabs.get(binding.tab_id);
          if (!tab || binding.document_id !== undefined && binding.document_id !== tab.document_id) throw new UserDomainRefusal('stale_reference');
          return tab;
        },
      };
      if (initialization.disposed) throw new UserDomainRefusal('stale_epoch');
      browser.roomCardRegionHost = host;
      return host;
    })();
  }
  const attempt = initialization.promise;
  try { return await attempt; }
  catch (error) {
    // Keep the controller's Room owner, but let a failed read retry. A retired
    // attempt cannot clear a newer attempt or replacement controller owner.
    if (browser.roomCardRegionInitialization === initialization && initialization.promise === attempt)
      delete initialization.promise;
    throw error;
  }
}

// This cache follows active/retained cards; it never selects or restores another browser Tab.
function pruneRoomCardTabs(host) {
  const retainedTabs = new Set([...host.cardAnchors.values(), ...host.cardFrames.values()].map(entry => entry.tab_id));
  for (const tabId of host.tabs.keys()) if (!retainedTabs.has(tabId)) {
    host.tabs.delete(tabId);
    host.cardReferences.get(host.scope)?.delete(tabId);
  }
}

// Shutdown drops live controller references, while persisted frame identities remain for same-Room recovery.
export function disposeRoomCardRegions(browser) {
  if (browser.roomCardRegionInitialization) browser.roomCardRegionInitialization.disposed = true;
  delete browser.roomCardRegionInitialization;
  const host = browser.roomCardRegionHost;
  if (!host) return;
  for (const key of [...host.cardAnchors.keys()]) forgetCardAnchor(host, key, true);
  host.tabs.clear();
  host.cardReferences.clear();
  delete browser.roomCardRegionHost;
}

// The authenticated controller lease supplies the Room; the retained card entry supplies its Tab.
// Release needs neither a live target nor a DOM snapshot, including after controller restart.
export async function releaseRoomCardRegion(browser, params) {
  const { scope, request } = retainedIdentity(params);
  const host = await roomCardHost(browser, params, scope);
  const key = `${scope}\0${request.card_id}`;
  for (const entry of [host.cardAnchors.get(key), host.cardFrames.get(key)]) {
    if (entry && entry.tab_id !== request.tab_id) throw new UserDomainRefusal('stale_reference');
  }
  try { return await resolveCardRegion(host, {card_id:request.card_id, tab_id:request.tab_id, release:true}, scope); }
  finally { pruneRoomCardTabs(host); }
}

export async function roomCardRegion(browser, params, { signal } = {}) {
  const { scope, request } = retainedIdentity(params);
  if (typeof params.target_id !== 'string' || !params.target_id
      || typeof params.document_id !== 'string' || !params.document_id) throw new Error('Invalid bound Room card target');
  const previous = request.previous;
  if (previous && previous.tab_id !== request.tab_id) throw new UserDomainRefusal('stale_reference');
  let snapshot;
  try { snapshot = await browser.snapshot({ target_id: params.target_id, document_id: params.document_id }, { signal }); }
  catch (error) {
    // Only an already-bound card can observe closure; registration on a missing target still fails.
    if (previous && error?.code === 'browser_target_not_found') return {
      state: request.verification || request.done_text !== null && request.done_text !== undefined ? 'unavailable' : 'condition_met',
      reason:'Browser tab closed',
    };
    throw error;
  }
  if (snapshot.target_id !== params.target_id || snapshot.document_id !== params.document_id) throw new UserDomainRefusal('stale_reference');
  const host = await roomCardHost(browser, params, scope);
  host.generation = snapshot.browser_generation;
  const tab = { tab_id:request.tab_id, target_id:params.target_id, document_id:params.document_id,
    url:snapshot.dom_documents?.find(document => document.document_index === 0)?.url ?? '' };
  host.tabs.set(request.tab_id, tab);
  await rememberCardReferences(host, scope, tab, snapshot);
  const command = { card_id:request.card_id, tab_id:request.tab_id, ref:request.node_ref,
    ...(previous ? {generation:previous.generation, document_id:previous.document_id,
      after:{rect:previous.rect,viewport_width:previous.viewport_width,viewport_height:previous.viewport_height}} : {}),
    ...(request.verification ? {verification:request.verification} : {}),
    ...(request.done_text !== null && request.done_text !== undefined ? {done_text:request.done_text} : {}),
    ...(request.rebind ? {rebind:true} : {}),
  };
  try { return await resolveCardRegion(host, command, scope, signal); }
  finally { pruneRoomCardTabs(host); }
}
