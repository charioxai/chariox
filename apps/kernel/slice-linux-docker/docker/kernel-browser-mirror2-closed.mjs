// MP-08/MP-10/MP-11 M2: bounded trusted closed-root discovery. Never serialize
// the entire document into a CDP reply just to inspect a few mirrored hosts.
import { randomUUID } from 'node:crypto';
import { worldContext } from './browser-focus-world.mjs';

const MAX_CLOSED_HOST_BATCHES = 64;

export async function discoverClosedHosts(mirror, world, source) {
  if (!await mirror.evaluate(world, `${world.ref}.customHosts()`)) return 0;
  let fresh = null;
  const freshIds = () => (fresh ??= new Set([...(source?.nodes ?? []), ...(source?.ops ?? []).flatMap(op => op.op === 'children' ? op.nodes : [])].map(r => r.id)));
  const replacements = new Map(), removed = new Set(); let published = 0;
  for (let batch = 0; ; batch++) {
    if (batch >= MAX_CLOSED_HOST_BATCHES) throw new Error('MP-11: closed-root candidate bounds');
    const objectGroup = `chariox-mirror2-closed:${randomUUID()}`;
    let more = false;
    try {
      const array = await world.connection.send('Runtime.evaluate', { expression: `${world.ref}.customCandidates()`, ...worldContext(world), objectGroup, returnByValue: false }, world.sessionId);
      const objectId = array.result?.objectId;
      if (!objectId || array.exceptionDetails) throw new Error('MP-11: closed-root candidates unavailable');
      const { result } = await world.connection.send('Runtime.getProperties', { objectId, ownProperties: true }, world.sessionId);
      if (!Array.isArray(result)) throw new Error('MP-11: closed-root candidates unavailable');
      const hosts = result.filter(p => /^(0|[1-9][0-9]*)$/.test(p.name) && p.value?.objectId);
      if (hosts.length > 256) throw new Error('MP-11: closed-root candidate bounds');
      if (!hosts.length) break;
      // Retain request ordering but let CDP coalesce the narrow descriptions.
      const descriptions = await Promise.all(hosts.map(p => world.connection.send('DOM.describeNode', { objectId: p.value.objectId, depth: 0, pierce: true }, world.sessionId)));
      const closedEntries = hosts.map((host, i) => ({ host, closed: descriptions[i].node?.shadowRoots?.find(root => root.shadowRootType === 'closed') })).filter(entry => entry.closed);
      if (closedEntries.length) {
        const ids = await world.connection.send('Runtime.callFunctionOn', { objectId, functionDeclaration: `function(){return this.map(node=>${world.ref}.idOfNode.call(node))}`, returnByValue: true }, world.sessionId, { timeoutMs: world.patience?.() });
        if (ids.exceptionDetails || !Array.isArray(ids.result?.value) || ids.result.value.length !== hosts.length) throw new Error('MP-11: closed-root candidate identities unavailable');
        const inspected = await Promise.allSettled(closedEntries.map(async ({ host, closed }) => {
          const hostId = host.value.objectId;
          // The root itself, in this world: the region's still covers what its content paints.
          const root = await world.connection.send('DOM.resolveNode', { backendNodeId: closed.backendNodeId, executionContextId: world.contextId, objectGroup }, world.sessionId);
          if (!root.object?.objectId) throw new Error('MP-11: closed root unavailable');
          const value = await world.connection.send('Runtime.callFunctionOn', { objectId: hostId, functionDeclaration: `function(fresh,root){return ${world.ref}.markClosedHost.call(this,fresh,root)}`, arguments: [{ value: freshIds().has(ids.result.value[Number(host.name)]) }, { objectId: root.object.objectId }], returnByValue: true }, world.sessionId, { timeoutMs: world.patience?.() });
          if (value.exceptionDetails || !value.result?.value) throw new Error('MP-11: closed-root marking unavailable');
          const patch = value.result.value;
          if (!patch.record) published++;
          if (patch.record) { replacements.set(patch.record.id, patch.record); for (const id of patch.removed) removed.add(id); }
        }));
        const failure = inspected.find(result => result.status === 'rejected');
        if (failure) throw failure.reason;
      }
      const checked = await world.connection.send('Runtime.callFunctionOn', { objectId, functionDeclaration: `function(){for(const node of this)if(${world.ref}.closedChecked.call(node)!==true)return false;return true}`, returnByValue: true }, world.sessionId, { timeoutMs: world.patience?.() });
      if (checked.exceptionDetails || checked.result?.value !== true) throw new Error('MP-11: closed-root inspection unavailable');
      more = hosts.length === 256;
    } finally { await world.connection.send('Runtime.releaseObjectGroup', { objectGroup }, world.sessionId).catch(() => {}); }
    if (!more || !await mirror.evaluate(world, `${world.ref}.customHosts()`)) break;
  }
  if (replacements.size || removed.size) {
    const patch = rows => rows.filter(r => !removed.has(r.id)).map(r => replacements.get(r.id) ?? r);
    if (source?.nodes) source.nodes = patch(source.nodes);
    if (source?.ops) source.ops = source.ops.filter(op => !removed.has(op.id) && !replacements.has(op.id)).map(op => op.op === 'children' ? { ...op, nodes: patch(op.nodes), children: op.children.filter(id => !removed.has(id)) } : op);
    if (replacements.size) source.opaque = true;
  }
  return published;
}
