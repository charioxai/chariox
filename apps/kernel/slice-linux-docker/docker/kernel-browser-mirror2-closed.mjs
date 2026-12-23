// MP-08/MP-10/MP-11 M2: bounded trusted closed-root discovery. Never serialize
// the entire document into a CDP reply just to inspect a few mirrored hosts.
import { randomUUID } from 'node:crypto';
import { worldContext } from './browser-focus-world.mjs';

const MAX_CLOSED_HOST_BATCHES = 64;

// The page's answer names each host's backend node and its shadow root's mode, so one question finds the closed roots.
const NAMES_AND_ROOTS = { serialization: 'deep', maxDepth: 1, additionalParameters: { maxNodeDepth: 0, includeShadowTree: 'none' } };

export function askClosedCandidates(world, timeoutMs = world.patience?.()) {
  const objectGroup = `chariox-mirror2-closed:${randomUUID()}`;
  return { objectGroup, reply: world.connection.send('Runtime.evaluate', { expression: `${world.ref}.customCandidates()`, ...worldContext(world), objectGroup, serializationOptions: NAMES_AND_ROOTS }, world.sessionId, { timeoutMs }) };
}
export function releaseClosedCandidates(world, { objectGroup }) { world.connection.send('Runtime.releaseObjectGroup', { objectGroup }, world.sessionId).catch(() => {}); }

export async function discoverClosedHosts(mirror, world, source) {
  if (!source.closed_candidates) return 0;
  const send = (method, params, options) => world.connection.send(method, params, world.sessionId, options);
  let fresh = null;
  const freshIds = () => (fresh ??= new Set([...(source.nodes ?? []), ...(source.ops ?? []).flatMap(op => op.op === 'children' ? op.nodes : [])].map(r => r.id)));
  const replacements = new Map(), removed = new Set(); let published = 0;
  for (let batch = 0; ; batch++) {
    if (batch >= MAX_CLOSED_HOST_BATCHES) throw new Error('MP-11: closed-root candidate bounds');
    const candidates = world.asked?.closed ?? askClosedCandidates(world), { objectGroup } = candidates;
    if (world.asked) world.asked.closed = null;
    let more = false;
    try {
      const array = await candidates.reply;
      const objectId = array.result?.objectId, hosts = array.result?.deepSerializedValue?.value;
      if (!objectId || array.exceptionDetails || !Array.isArray(hosts) || hosts.some(host => !Number.isSafeInteger(host.value?.backendNodeId))) throw new Error('MP-11: closed-root candidates unavailable');
      if (hosts.length > 256) throw new Error('MP-11: closed-root candidate bounds');
      if (!hosts.length) break;
      const closedEntries = hosts.map(({ value }, index) => ({ index, host: value.backendNodeId, root: value.shadowRoot?.value })).filter(entry => entry.root?.mode === 'closed');
      if (closedEntries.length) {
        const ids = await send('Runtime.callFunctionOn', { objectId, functionDeclaration: `function(){return this.map(node=>${world.ref}.idOfNode.call(node))}`, returnByValue: true }, { timeoutMs: world.patience?.() });
        if (ids.exceptionDetails || !Array.isArray(ids.result?.value) || ids.result.value.length !== hosts.length) throw new Error('MP-11: closed-root candidate identities unavailable');
        const inspected = await Promise.allSettled(closedEntries.map(async ({ index, host, root }) => {
          // The host and the root itself, in this world: the region's still covers what the root's content paints.
          const [hostNode, rootNode] = await Promise.all([host, root.backendNodeId].map(backendNodeId => send('DOM.resolveNode', { backendNodeId, executionContextId: world.contextId, objectGroup }, { timeoutMs: world.patience?.() })));
          if (!hostNode.object?.objectId || !rootNode.object?.objectId) throw new Error('MP-11: closed root unavailable');
          const value = await send('Runtime.callFunctionOn', { objectId: hostNode.object.objectId, functionDeclaration: `function(fresh,root){return ${world.ref}.markClosedHost.call(this,fresh,root)}`, arguments: [{ value: freshIds().has(ids.result.value[index]) }, { objectId: rootNode.object.objectId }], returnByValue: true }, { timeoutMs: world.patience?.() });
          if (value.exceptionDetails || !value.result?.value) throw new Error('MP-11: closed-root marking unavailable');
          const patch = value.result.value;
          if (!patch.record) published++;
          if (patch.record) { replacements.set(patch.record.id, patch.record); for (const id of patch.removed) removed.add(id); }
        }));
        const failure = inspected.find(result => result.status === 'rejected');
        if (failure) throw failure.reason;
      }
      more = hosts.length === 256;
      const checked = send('Runtime.callFunctionOn', { objectId, functionDeclaration: `function(){for(const node of this)if(${world.ref}.closedChecked.call(node)!==true)return false;return true}`, returnByValue: true }, { timeoutMs: world.patience?.() });
      // The next batch needs the answer. Otherwise nothing waits for it: the page takes it before the next drain, and hosts
      // it did not note are asked about again then.
      if (!more) checked.catch(() => {});
      else if ((reply => reply.exceptionDetails || reply.result?.value !== true)(await checked)) throw new Error('MP-11: closed-root inspection unavailable');
    } finally { releaseClosedCandidates(world, candidates); }
    if (!more) break;
  }
  if (replacements.size || removed.size) {
    const patch = rows => rows.filter(r => !removed.has(r.id)).map(r => replacements.get(r.id) ?? r);
    if (source.nodes) source.nodes = patch(source.nodes);
    if (source.ops) source.ops = source.ops.filter(op => !removed.has(op.id) && !replacements.has(op.id)).map(op => op.op === 'children' ? { ...op, nodes: patch(op.nodes), children: op.children.filter(id => !removed.has(id)) } : op);
    if (replacements.size) source.opaque = true;
  }
  return published;
}
