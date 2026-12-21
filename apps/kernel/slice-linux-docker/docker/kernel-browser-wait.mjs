// MP-08/MP-09/MP-10/MP-11: wait for text, a node or part of the URL on the host, so an agent does not poll snapshots.
// The kernel asks in short slices and joins them; one slice never holds the host longer than SLICE_LIMIT_MS.
// What is compared is what the model would be shown: protected values are redacted first, so a wait is no oracle
// for them.
import { assertNotCancelled } from './browser-controller-actions.mjs';
import { redactObservation, redactSnapshot } from './browser-controller-snapshot.mjs';
import { setTimeout as delay } from 'node:timers/promises';
import { AgentToolRefusal } from './kernel-browser-refusal.mjs';
import { topLevelNodeId } from './kernel-browser-node-ref.mjs';

export const WAIT_LIMIT_MS = 30_000;
const SNAPSHOT_GAP_MS = 400;
const URL_GAP_MS = 100;
const MAX_NEEDLE = 512;

function condition(command) {
  const keys = ['text', 'node_ref', 'url_contains'].filter(key => command[key] !== undefined);
  const timeout = command.timeout_ms ?? 0;
  if (keys.length !== 1 || !Number.isInteger(timeout) || timeout < 0 || timeout > WAIT_LIMIT_MS) throw new AgentToolRefusal('wait_condition_invalid');
  const [kind] = keys, value = command[kind];
  if (kind === 'node_ref') { topLevelNodeId(value); return { kind, value, timeout }; }
  if (typeof value !== 'string' || !value || value.length > MAX_NEEDLE) throw new AgentToolRefusal('wait_condition_invalid');
  return { kind, value, timeout };
}

const mentions = (haystack, needle) => typeof haystack === 'string' && haystack.toLowerCase().includes(needle);

function snapshotMatches(snapshot, { kind, value }) {
  const nodes = [...snapshot.accessibility_nodes ?? [], ...snapshot.dom_nodes ?? []];
  if (kind === 'node_ref') return nodes.some(node => node.node_ref === value);
  const needle = value.toLowerCase();
  return nodes.some(node => mentions(node.name, needle) || mentions(node.description, needle) || mentions(node.value, needle) || mentions(node.text, needle));
}

// The target's own URL follows same-document changes (pushState, hash) that the stored Tab list learns later.
async function liveUrl(host, tab) {
  try { return (await host.browser.connection.send('Target.getTargetInfo', { targetId: tab.target_id }))?.targetInfo?.url ?? tab.url; }
  catch { return tab.url; }
}

// A navigation replaces the document this look reads, whether while the Tab is resolved or while the snapshot runs:
// the next look reads the new one. A closed Tab, a restarted browser and a cancelled wait still end the wait, through
// their own errors and the checks at the top of the loop.
const replaced = error => error?.code === 'stale_document_reference';
// Past the deadline the wait still needs a Tab to report; a few more tries ride out a navigation, not a storm of them.
const LATE_TARGET_ATTEMPTS = 3;

export async function waitForPage(host, command, scope, signal) {
  const wanted = condition(command);
  const started = Date.now(), deadline = started + wanted.timeout;
  let late = 0;
  for (;;) {
    assertNotCancelled(signal);
    if (host.protection.unknown) throw new Error('MD-5: observation registry unavailable');
    let tab, matched = false;
    try {
      tab = await host.displayTarget({ generation: command.generation, tab_id: command.tab_id });
      if (wanted.kind === 'url_contains') {
        const url = await liveUrl(host, tab);
        if (host.protection.unknown) throw new Error('MD-5: observation registry unavailable');
        matched = mentions(redactObservation(url, host.protection.values), wanted.value.toLowerCase());
      } else {
        const snapshot = await host.browser.snapshot({ target_id: tab.target_id, document_id: tab.document_id });
        if (host.protection.unknown) throw new Error('MD-5: observation registry unavailable');
        matched = snapshotMatches(redactSnapshot(snapshot, host.protection.values), wanted);
      }
    } catch (error) {
      if (!replaced(error)) throw error;
      if (!tab && Date.now() >= deadline && ++late > LATE_TARGET_ATTEMPTS) throw error;
    }
    const last = Date.now() >= deadline;
    if (matched || (last && tab)) {
      return host.observe({ ...host.tabState(), matched, waited_ms: Date.now() - started }, tab, scope);
    }
    try {
      await delay(Math.min(wanted.kind === 'url_contains' ? URL_GAP_MS : SNAPSHOT_GAP_MS, Math.max(1, deadline - Date.now())), undefined, { signal });
    } catch (error) {
      assertNotCancelled(signal);
      throw error;
    }
  }
}
