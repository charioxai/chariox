// MP-08/MP-09/MP-10/MP-11: wait for text, a node or part of the URL on the host, so an agent does not poll snapshots.
// The kernel asks in short slices and joins them; one slice never holds the host longer than SLICE_LIMIT_MS.
// What is compared is what the model would be shown: protected values are redacted first, so a wait is no oracle
// for them.
import { assertNotCancelled } from './browser-controller-actions.mjs';
import { redactObservation, redactSnapshot } from './browser-controller-snapshot.mjs';
import { setTimeout as setTimer } from 'node:timers';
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
// The target's own URL follows same-document changes (pushState, hash) that the stored Tab list learns later. Chrome
// already names the next address there while its page is on the way; until then the shown page's own address counts.
async function liveUrl(host, tab) {
  const { browser } = host, target = tab.target_id;
  if (arriving(host, tab)) return (browser.suspendedPageFrames.get(target) ?? browser.pageFramesByTarget.get(target))?.frame.url ?? '';
  try { return (await browser.connection.send('Target.getTargetInfo', { targetId: target }))?.targetInfo?.url ?? tab.url; }
  catch { return tab.url; }
}

// A navigation replaces the document this look reads, whether while the Tab is resolved or while the snapshot runs:
// the next look reads the new one. A closed Tab, a restarted browser and a cancelled wait still end the wait, through
// their own errors and the checks at the top of the loop.
const replaced = error => error?.code === 'stale_document_reference';
// A page whose server has not answered yet answers no reads either: the condition is not met, and the next look asks
// again. Such a look ends with its slice, so other calls do not queue behind it.
const loading = error => error?.code === 'browser_cdp_timeout';
const arriving = (host, tab) => host.browser.arrivingTargets?.has(tab?.target_id) === true;
function withinSlice(look, ms) {
  let timer;
  const over = new Promise((_, reject) => { timer = setTimer(() => reject(Object.assign(new Error('the page has not arrived'), { code: 'browser_cdp_timeout' })), ms); });
  return Promise.race([look, over]).finally(() => clearTimeout(timer));
}
// Past the deadline the wait still needs a Tab to report; a few more tries ride out a navigation, not a storm of them.
const LATE_TARGET_ATTEMPTS = 3;

async function lookOnce(host, command, wanted) {
  const tab = await host.displayTarget({ generation: command.generation, tab_id: command.tab_id });
  const seen = wanted.kind === 'url_contains'
    ? await liveUrl(host, tab)
    : await host.browser.snapshot({ target_id: tab.target_id, document_id: tab.document_id });
  if (host.protection.unknown) throw new Error('MD-5: observation registry unavailable');
  const { values } = host.protection;
  return {
    tab,
    matched: wanted.kind === 'url_contains'
      ? mentions(redactObservation(seen, values), wanted.value.toLowerCase())
      : snapshotMatches(redactSnapshot(seen, values), wanted),
  };
}

export async function waitForPage(host, command, scope, signal) {
  const wanted = condition(command);
  const started = Date.now(), deadline = started + wanted.timeout;
  let late = 0;
  for (;;) {
    assertNotCancelled(signal);
    if (host.protection.unknown) throw new Error('MD-5: observation registry unavailable');
    const stored = host.tabs?.get(command.tab_id);
    let tab, matched = false;
    try {
      const look = lookOnce(host, command, wanted);
      ({ tab, matched } = await (arriving(host, stored) ? withinSlice(look, Math.max(SNAPSHOT_GAP_MS, deadline - Date.now())) : look));
    } catch (error) {
      if (loading(error)) tab = stored;
      else if (!replaced(error)) throw error;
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
