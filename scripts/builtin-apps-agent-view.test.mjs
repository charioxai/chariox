// An agent works a built-in App through three answers of the App's own runtime: its actions, its state and its change
// feed. The kernel refuses an answer of another shape (`view_agent.rs` check_registered, `view_agent/backend.rs`
// checked_feed), and then no action of that App works through its window. So every built-in App is asked here.
import assert from 'node:assert/strict';
import fs from 'node:fs';
import { register } from 'node:module';
import os from 'node:os';
import path from 'node:path';
import test from 'node:test';
import { fileURLToPath, pathToFileURL } from 'node:url';

const appsDir = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '../apps');
const builtinApps = fs.readdirSync(appsDir).filter((name) => fs.existsSync(path.join(appsDir, name, 'app.json')));

// Stand-ins for the host modules: no network, no notices. The camera's revision is set by the test.
let cameraRevision = 3;
globalThis.__hostModule = {
  call: async () => ({ state: { revision: cameraRevision, settings: {} } }),
  waitChange: async (since) => ({ changed: cameraRevision > since, revision: cameraRevision }),
};
register('data:text/javascript,' + encodeURIComponent(`
export async function resolve(specifier, context, next) {
  if (specifier.startsWith('chariox:app/')) return { url: 'data:text/javascript,' + encodeURIComponent('export default new Proxy({}, { get: (_, name) => globalThis.__hostModule[name] ?? (() => undefined) })'), shortCircuit: true };
  return next(specifier, context);
}`), import.meta.url);

const dataDir = fs.mkdtempSync(path.join(os.tmpdir(), 'chariox-builtin-view-'));
globalThis[Symbol.for('chariox.app.broker.v1')] = { paths: { dataDir } };
const runtimes = new Map();
const runtimeOf = async (app) => {
  if (!runtimes.has(app)) {
    runtimes.set(app, (await import(pathToFileURL(path.join(appsDir, app, 'runtime/index.mjs')).href)).default);
  }
  return runtimes.get(app);
};
test.after(async () => {
  for (const runtime of runtimes.values()) await runtime.lifecycle?.shutdown?.();
  fs.rmSync(dataDir, { recursive: true, force: true });
});

/** What `checked_feed` in the kernel asks of a feed. */
function assertFeed(feed, since) {
  assert.ok(Number.isSafeInteger(feed.latest) && feed.latest >= 0, 'the head revision');
  assert.equal(typeof feed.dropped, 'boolean', 'whether changes were lost');
  assert.ok(Array.isArray(feed.changes) && feed.changes.length <= 128, 'the list of changes');
  let previous = since;
  for (const change of feed.changes) {
    assert.ok(Number.isSafeInteger(change.seq) && change.seq > previous && change.seq <= feed.latest, `revision of ${JSON.stringify(change)}`);
    previous = change.seq;
  }
}

test('the built-in Apps are found', () => {
  assert.deepEqual(builtinApps, ['calendar', 'camera', 'mail', 'music']);
});

for (const app of builtinApps) {
  test(`${app}: an agent gets the signed actions as a list, and every one of them has its tool`, async () => {
    const { tools } = await runtimeOf(app);
    const signed = JSON.parse(fs.readFileSync(path.join(appsDir, app, 'schemas/ui-actions.json'), 'utf8')).uiActions;
    assert.ok(signed.length > 0);
    assert.deepEqual(JSON.parse(JSON.stringify(await tools.view_actions({}))), signed);
    assert.deepEqual(signed.filter((action) => typeof tools[action.name] !== 'function').map((action) => action.name), []);
  });

  test(`${app}: an agent can read the state and follow the change feed`, async () => {
    const { tools } = await runtimeOf(app);
    const state = await tools.view_state({});
    assert.ok(state && typeof state === 'object' && !Array.isArray(state));
    const first = await tools.view_changes({ since: 0 });
    assertFeed(first, 0);
    const quiet = await tools.view_changes({ since: first.latest });
    assertFeed(quiet, first.latest);
    assert.deepEqual({ dropped: quiet.dropped, changes: quiet.changes }, { dropped: false, changes: [] }, 'nothing new at the head');
    const ahead = await tools.view_changes({ since: first.latest + 5 });
    assertFeed(ahead, first.latest + 5);
    assert.equal(ahead.dropped, true, 'a reader ahead of the head reads the state again');
  });
}

test('camera: a change of the camera reaches the feed once', async () => {
  const { tools } = await runtimeOf('camera');
  cameraRevision = 7;
  const feed = await tools.view_changes({ since: 3 });
  assertFeed(feed, 3);
  assert.deepEqual(feed, { latest: 7, dropped: false, changes: [{ seq: 7, delta: { kind: 'camera_state' } }] });
});
