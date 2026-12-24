import assert from 'node:assert/strict';
import fs from 'node:fs';
import { register } from 'node:module';
import path from 'node:path';
import test from 'node:test';
import { fileURLToPath, pathToFileURL } from 'node:url';

const cameraDir = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');

// The App runtime imports the host's camera module; stand in for it so the real runtime code runs here.
register('data:text/javascript,' + encodeURIComponent(`
export async function resolve(specifier, context, next) {
  if (specifier === 'chariox:app/device-camera@1.2.0') return { url: 'data:text/javascript,export default { call: (p) => globalThis.__camera(p), waitChange: async () => ({ changed: false }) }', shortCircuit: true };
  return next(specifier, context);
}`), import.meta.url);

const cameraState = (extra = {}) => ({ revision: 7, settings: { camera_id: 'back', flash: 'off', zoom_tenths: 10, mode: 'photo' }, ...extra });
globalThis.__camera = async () => ({ state: cameraState() });
const runtime = (await import(pathToFileURL(path.join(cameraDir, 'runtime/index.mjs')).href + '?open-view')).default;

test('camera_open_view records one request that every camera answer carries to the open window', async () => {
  assert.equal((await runtime.tools.camera_status()).state.view_request, undefined, 'no request, nothing to follow');
  assert.deepEqual(await runtime.tools.camera_open_view({ view: 'album' }), { ok: true, view: 'album' });
  for (const answer of [
    await runtime.tools.camera_status(),
    await runtime.tools.camera_preview_frame(),
    await runtime.tools.camera_viewfinder_start({}),
    await runtime.tools.camera_set_settings({ flash: 'on' }),
    await runtime.tools.camera_capture_photo({}),
  ]) {
    assert.deepEqual({ seq: answer.state.view_request.seq, view: answer.state.view_request.view }, { seq: 1, view: 'album' });
    assert.ok(answer.state.view_request.age_ms >= 0 && answer.state.view_request.age_ms < 5000, 'age on the runtime clock');
    assert.equal(answer.state.revision, 7, 'the kernel state is passed through unchanged');
  }
  await runtime.tools.camera_open_view({ view: 'viewfinder' });
  assert.equal((await runtime.tools.camera_status()).state.view_request.seq, 2, 'each request is a new sequence number');
  assert.equal((await runtime.tools.view_state()).state.view_request.view, 'viewfinder');
});

test('camera_open_view refuses any other view and changes nothing', async () => {
  const before = (await runtime.tools.camera_status()).state.view_request;
  for (const input of [undefined, {}, { view: '' }, { view: 'gallery' }, { view: 'settings' }, { view: 7 }]) {
    await assert.rejects(() => runtime.tools.camera_open_view(input), (err) => err.code === 'INVALID_INPUT', JSON.stringify(input));
  }
  assert.equal((await runtime.tools.camera_status()).state.view_request.seq, before.seq);
});

test('camera_open_view is declared for agents and the person with the same input, and answered by the runtime', () => {
  const tool = JSON.parse(fs.readFileSync(path.join(cameraDir, 'schemas/tools.json'), 'utf8')).tools.find((t) => t.name === 'camera_open_view');
  const action = JSON.parse(fs.readFileSync(path.join(cameraDir, 'schemas/ui-actions.json'), 'utf8')).uiActions.find((a) => a.name === 'camera_open_view');
  assert.ok(tool && action, 'declared in tools.json and ui-actions.json');
  assert.deepEqual(action.inputSchema, tool.inputSchema);
  assert.deepEqual(tool.inputSchema.properties.view.enum, ['viewfinder', 'album']);
  const group = JSON.parse(fs.readFileSync(path.join(cameraDir, 'app.json'), 'utf8')).agentActions.find((entry) => entry.actions.includes('camera_open_view'));
  assert.equal(group.does, 'change');
  assert.equal(typeof runtime.tools.camera_open_view, 'function');
});

test('the Camera window follows a view request: new ones show, an old one at first sight does not replay', async () => {
  const { createViewRequestFollower } = await import(pathToFileURL(path.join(cameraDir, 'ui/view-request.mjs')).href);
  const shown = [];
  const follow = createViewRequestFollower((view) => shown.push(view));
  follow(undefined);
  follow({ seq: 4, view: 'album', age_ms: 60_000 });
  assert.deepEqual(shown, [], 'a request made long before this window opened is not replayed');
  follow({ seq: 4, view: 'album', age_ms: 61_000 });
  follow({ seq: 5, view: 'viewfinder', age_ms: 10 });
  follow({ seq: 5, view: 'viewfinder', age_ms: 1010 });
  follow({ seq: 3, view: 'album', age_ms: 10 });
  follow({ seq: 6, view: 'settings', age_ms: 10 });
  follow({ seq: 7, view: 'album', age_ms: 10 });
  assert.deepEqual(shown, ['viewfinder', 'album'], 'each new sequence number once; unknown views and older numbers never');
  const recent = [];
  createViewRequestFollower((view) => recent.push(view))({ seq: 1, view: 'album', age_ms: 300 });
  assert.deepEqual(recent, ['album'], 'asked right after opening Camera: the first answer already carries it, and it still shows');
});

test('the Camera UI hands every camera state to the follower, and its buttons use the same showView', () => {
  const app = fs.readFileSync(path.join(cameraDir, 'ui/app.mjs'), 'utf8');
  assert.match(app, /createViewRequestFollower\(showView\)/);
  assert.match(app, /function applyCameraState\(camState\) \{[^}]*followViewRequest\(camState\.view_request\)/s);
  assert.match(app, /el\('btn-gallery'\)\.addEventListener\('click', \(\) => showView\('album'\)\)/);
  assert.match(app, /el\('btn-close-gallery'\)\.addEventListener\('click', \(\) => showView\('viewfinder'\)\)/);
});
