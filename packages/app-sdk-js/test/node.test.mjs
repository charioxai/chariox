import test from 'node:test';
import { readFileSync } from 'node:fs';
import assert from 'node:assert/strict';
import * as moduleApi from 'node:module';

function installMockBrokerModules() {
  const registered = { tools: [], events: [], lifecycle: [] };
  const kv = new Map();
  const broker = {
    registry: {
      tool: (name) => registered.tools.push(name),
      event: (name) => registered.events.push(name),
      lifecycle: (name) => registered.lifecycle.push(name),
    },
    state: {
      async get(key) {
        return kv.get(key) ?? null;
      },
      async transact(tx) {
        for (const w of tx.writes) {
          if (w.tag === 'put') {
            kv.set(w.val[0], { value: w.val[1], version: 1n });
          } else if (w.tag === 'delete') {
            kv.delete(w.val);
          }
        }
        return { revision: 1n, receipts: [] };
      },
    },
    schedule: { set: async () => [], cancel: async () => [], list: async () => [] },
    events: {
      emit: async () => ({ receiptId: 'r1', state: 'queued' }),
      status: async () => ({ receiptId: 'r1', state: 'delivered' }),
      retry: async () => ({ receiptId: 'r1', state: 'queued' }),
      automations: async () => [],
      occurrenceId: (k, ms) => `evt1.${ms}.${k}`,
      subscribe: async () => ({
        [Symbol.asyncIterator]() { return this; },
        next: async () => ({ value: undefined, done: true }),
        return: async () => ({ value: undefined, done: true }),
      }),
    },
    connections: { list: async () => [], action: async () => ({ accepted: true, result: '{}', idempotencyKey: 'k' }) },
    files: {
      atomicReplace: async () => 3n,
      snapshot: async () => ({ snapshotId: 's', consistency: 'quiescent', files: 1n, bytes: 3n }),
      import: async () => [3n, 'a.txt'],
      export: async () => 'op1',
    },
    http: {
      async fetch(req) {
        let done = false;
        return [
          { status: 200, headers: [['content-type', 'application/json']], url: req.url },
          {
            [Symbol.asyncIterator]() { return this; },
            async next() {
              if (done) return { value: undefined, done: true };
              done = true;
              return { value: new TextEncoder().encode('{"ok":true}'), done: false };
            },
            async return() {
              done = true;
              return { value: undefined, done: true };
            },
          },
        ];
      },
    },
    log: { write: () => {} },
    host: {
      openLink: async () => ({ offerId: 'o1', state: 'offered' }),
      writeClipboard: async () => ({ offerId: 'o2', state: 'offered' }),
      pickFile: async () => ['g1'],
      requestFile: async () => ({ state: 'granted', grantIds: ['g1'] }),
      awaitFile: async () => ({ state: 'granted', grantIds: ['g1'] }),
    },
    validation: {
      request: async () => ({ operationId: 'v1', state: 'approved' }),
      status: async () => ({ operationId: 'v1', state: 'approved' }),
    },
    eventRouting: {
      listRoutes: async () => [],
    },
    workspace: {
      changes: async () => '{"files":[]}',
    },
    folders: {
      list: async () => [{ name: 'a.txt', kind: 'file', size: 3 }],
      read: async () => new Uint8Array([97, 98, 99]),
      readText: async () => 'abc',
      write: async () => 3,
      remove: async () => {},
    },
    harnesses: {
      launch: async () => ({ runId: 'run-1', scope: 'app_data', grantId: null }),
      wait: async () => ({ runId: 'run-1', exitCode: 0, signal: null, stdout: 'ok', stderr: '', stdoutTruncated: false, stderrTruncated: false, terminatedByRevocation: false, workspaceSynced: false }),
      cancel: async () => ({ runId: 'run-1', exitCode: null, signal: 15, stdout: '', stderr: '', stdoutTruncated: false, stderrTruncated: false, terminatedByRevocation: false, workspaceSynced: false }),
      run: async () => ({ runId: 'run-1', exitCode: 0, signal: null, stdout: 'ok', stderr: '', stdoutTruncated: false, stderrTruncated: false, terminatedByRevocation: false, workspaceSynced: false }),
    },
  };
  globalThis[Symbol.for('chariox.test.node.broker')] = broker;

  const map = {
    'chariox:app/registry@1.0.0': 'registry',
    'chariox:app/state@1.0.0': 'state',
    'chariox:app/schedule@1.0.0': 'schedule',
    'chariox:app/events@1.0.0': 'events',
    'chariox:app/connections@1.0.0': 'connections',
    'chariox:app/files@1.0.0': 'files',
    'chariox:app/http@1.0.0': 'http',
    'chariox:app/log@1.0.0': 'log',
    'chariox:app/host@1.0.0': 'host',
    'chariox:app/validation@1.0.0': 'validation',
    'chariox:app/event-routing@1.1.0': 'eventRouting',
    'chariox:app/workspace@1.1.0': 'workspace',
    'chariox:app/folders@1.1.0': 'folders',
    'chariox:app/harnesses@1.1.0': 'harnesses',
  };
  const prefix = 'chariox-test-virtual:///';
  if (typeof moduleApi.registerHooks === 'function') {
    moduleApi.registerHooks({
      resolve(specifier, context, nextResolve) {
        if (Object.hasOwn(map, specifier)) {
          return { url: `${prefix}${encodeURIComponent(specifier)}`, shortCircuit: true };
        }
        return nextResolve(specifier, context);
      },
      load(url, context, nextLoad) {
        if (url.startsWith(prefix)) {
          const spec = decodeURIComponent(url.slice(prefix.length));
          const prop = map[spec];
          return {
            format: 'module',
            source: `export default globalThis[Symbol.for('chariox.test.node.broker')].${prop};`,
            shortCircuit: true,
          };
        }
        return nextLoad(url, context);
      },
    });
  }
  return { registered, kv };
}

const testBroker = typeof moduleApi.registerHooks === 'function' ? installMockBrokerModules() : null;

test('native Node LTS SDK entrypoint wires defineApp, fetch, state, and 1.1.0 virtual modules', async () => {
  if (typeof moduleApi.registerHooks !== 'function') return;
  const { registered } = testBroker;
  const sdk = await import('../src/node.js');
  const { eventRouting } = await import('../src/event-routing.js');
  const { workspace } = await import('../src/workspace.js');
  const { folders } = await import('../src/folders.js');
  const { harnesses } = await import('../src/harnesses.js');

  assert.equal(sdk.host.notify, undefined, 'unbacked host.notify must not be advertised by Node SDK');

  const handlers = sdk.defineApp({
    tools: {
      ping: async (input, ctx) => {
        await sdk.state.transact({
          schemaVersion: 1,
          checks: [],
          writes: [{ tag: 'put', val: ['last', JSON.stringify(input)] }],
          occurrences: [],
          wakes: [],
        });
        const saved = await sdk.state.get('last');
        const res = await ctx.fetch('https://example.com/health');
        const body = await res.json();
        const routes = await eventRouting.listRoutes();
        const changes = JSON.parse(await workspace.changes('/repo'));
        const folderEntries = await folders.list('fg-1');
        const harnessOut = await harnesses.run({ provider: 'codex', args: ['--version'] });
        return { saved: JSON.parse(saved.value), body, routes, changes, folderEntries, harnessExit: harnessOut.exitCode };
      },
    },
    lifecycle: {
      health_check: async () => ({ ok: true }),
    },
  });

  handlers.register();
  assert.deepEqual(registered.tools, ['ping']);
  assert.deepEqual(registered.lifecycle, ['health_check']);

  let cancelResolve;
  const cancel = {
    read: () => new Promise((r) => { cancelResolve = r; }),
    cancelRead: () => cancelResolve('done'),
    drop: () => {},
  };
  const out = JSON.parse(
    await handlers.callTool(
      'ping',
      JSON.stringify({ hello: 'node' }),
      {
        deadlineMs: BigInt(Date.now() + 5000),
        installationId: 'inst-1',
        roomId: null,
        operationId: null,
        agentId: null,
        taskId: null,
        turnId: null,
        actor: { kind: 'human', id: 'u1' },
      },
      cancel,
    ),
  );
  assert.deepEqual(out, {
    saved: { hello: 'node' },
    body: { ok: true },
    routes: [],
    changes: { files: [] },
    folderEntries: [{ name: 'a.txt', kind: 'file', size: 3 }],
    harnessExit: 0,
  });
});

test('the private App guide uses the SDK and the actual starter contract', async () => {
  const read = file => readFileSync(new URL('../template/' + file, import.meta.url), 'utf8');
  const guide = read('APP_GUIDE.md');
  const manifest = JSON.parse(read('app.json'));
  const { tools } = JSON.parse(read('bundle/' + manifest.tools));
  const view = read('view.js');
  const styles = read('view.css');
  const fields = new Set([
    ...Object.keys(manifest), ...manifest.agentActions.flatMap(Object.keys),
    ...tools.flatMap(Object.keys), ...tools.flatMap(t => Object.keys(t.inputSchema.properties ?? {})),
  ]);
  // Every code span must resolve to a real starter field, file, action or SDK reference.
  const refs = new Set([...guide.matchAll(/`([^`\n]+)`/g)].map(m => m[1]));
  for (const field of ['displayName', 'icon', 'appId', 'agentActions', 'actions', 'description', 'inputSchema', 'title']) {
    assert.ok(refs.has(field) && fields.has(field), field);
  }
  for (const ref of fields) refs.delete(ref);
  for (const file of ['app.ts', 'app.json', 'bundle/schemas/tools.json', 'bundle/ui/view.js', 'bundle/ui/view.css']) {
    assert.ok(read(file.replace(/^bundle\/ui\//, '')).length && refs.delete(file), file);
  }
  for (const token of ['--chariox-ink', '--chariox-paper']) {
    assert.ok(styles.includes('var(' + token + ')') && refs.delete(token), token);
  }
  assert.ok(view.includes('window.chariox.call(') && refs.delete('window.chariox.call'));
  assert.match(guide, /give every app a change function/i, 'Require a change function for corrections');
  assert.match(guide, /one transaction[^.]*original entry intact/i);
  assert.doesNotMatch(guide, /type="button"|handle Enter separately|host blocks form submission/i);
  for (const { name, description } of tools) {
    assert.ok(description.trim() && refs.delete("'" + name + "'"), name);
    assert.equal(manifest.agentActions.filter(g => g.actions.includes(name)).length, 1);
  }
  const sdk = await import('../src/node.js');
  for (const name of ['defineApp', 'state.get', 'state.transact']) {
    assert.equal(typeof name.split('.').reduce((value, key) => value[key], sdk), 'function');
    assert.ok(read('app.ts').includes(name + '(') && refs.delete(name), name);
  }
  assert.deepEqual([...refs], [], 'unknown references in the guide');
  const { handlers } = await import('../template/app.ts');
  const offset = testBroker.registered.tools.length;
  handlers.register();
  assert.deepEqual(testBroker.registered.tools.slice(offset), tools.map(t => t.name));
  const call = async (name, args) => {
    let finish;
    const cancel = { read: () => new Promise(resolve => { finish = resolve; }), cancelRead: () => finish(), drop() {} };
    return JSON.parse(await handlers.callTool(name, JSON.stringify(args), { deadlineMs: BigInt(Date.now() + 5000) }, cancel));
  };
  assert.deepEqual(await call('list', {}), []);
  const item = { title: 'Apple' };
  assert.deepEqual(await call('add', item), [item]);
  assert.deepEqual(await call('list', {}), [item]);
});
