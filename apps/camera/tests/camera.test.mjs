import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import test from 'node:test';
import { fileURLToPath } from 'node:url';

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const cameraDir = path.resolve(__dirname, '..');
const repoRoot = path.resolve(cameraDir, '../..');

test('apps/camera manifest and schemas are well-formed and declare deviceCamera capability', () => {
  const manifest = JSON.parse(fs.readFileSync(path.join(cameraDir, 'app.json'), 'utf8'));
  assert.equal(manifest.schema, 'chariox.app.v2');
  assert.equal(manifest.appId, 'com.chariox.camera');
  assert.equal(manifest.displayName, 'Camera');
  assert.equal(manifest.capabilities?.deviceCamera, true);

  const tools = JSON.parse(fs.readFileSync(path.join(cameraDir, 'schemas/tools.json'), 'utf8'));
  const uiActions = JSON.parse(fs.readFileSync(path.join(cameraDir, 'schemas/ui-actions.json'), 'utf8'));
  const events = JSON.parse(fs.readFileSync(path.join(cameraDir, 'schemas/events.json'), 'utf8'));

  assert.ok(Array.isArray(tools.tools) && tools.tools.length >= 12);
  assert.ok(Array.isArray(uiActions.uiActions) && uiActions.uiActions.length >= 10);
  assert.ok(Array.isArray(events.events));

  const toolNames = new Set(tools.tools.map((t) => t.name));
  for (const required of [
    'view_actions',
    'view_state',
    'view_changes',
    'camera_status',
    'camera_set_settings',
    'camera_viewfinder_start',
    'camera_viewfinder_stop',
    'camera_preview_frame',
    'camera_capture_photo',
    'camera_capture_video',
    'camera_gallery',
    'camera_read_media',
    'camera_delete_media',
    'camera_set_policy',
  ]) {
    assert.ok(toolNames.has(required), `missing tool ${required}`);
  }
});

test('apps/camera UI styles follow APP_THEME_CONTRACT (--chariox-* tokens and dark theme)', () => {
  const css = fs.readFileSync(path.join(cameraDir, 'ui/styles.css'), 'utf8');
  assert.ok(css.includes('data-chariox-theme="dark"'));
  for (const token of ['--chariox-paper', '--chariox-panel', '--chariox-ink', '--chariox-accent', '--chariox-line']) {
    assert.ok(css.includes(token), `styles.css must reference ${token}`);
  }
});

test('apps/camera hides viewfinder <img> whenever no active frame is streaming', () => {
  const html = fs.readFileSync(path.join(cameraDir, 'ui/index.html'), 'utf8');
  const css = fs.readFileSync(path.join(cameraDir, 'ui/styles.css'), 'utf8');
  const js = fs.readFileSync(path.join(cameraDir, 'ui/app.mjs'), 'utf8');

  assert.match(
    html,
    /<img[^>]*id="viewfinder-img"[^>]*class="[^"]*\bhidden\b[^"]*"/,
    'viewfinder-img must start hidden before the first frame arrives',
  );
  assert.ok(
    css.includes('.viewfinder-img:not([src])') &&
      css.includes('.viewfinder-img[src=""]') &&
      css.includes('.viewfinder-stage:has(.viewfinder-empty:not(.hidden)) .viewfinder-img'),
    'styles.css must hide viewfinder-img when src is empty/missing or viewfinder-empty is shown',
  );
  assert.ok(
    js.includes("el('viewfinder-img').classList.add('hidden')") &&
      js.includes("el('viewfinder-img').removeAttribute('src')"),
    'app.mjs error paths must hide viewfinder-img and clear src so no broken-image icon renders',
  );
});

test('scripts/pack-builtin-camera.mjs bundles a self-contained App view stage', () => {
  const stageDir = fs.mkdtempSync(path.join(os.tmpdir(), 'chariox-camera-stage-test-'));
  try {
    const out = execFileSync(
      process.execPath,
      [path.join(repoRoot, 'scripts/pack-builtin-camera.mjs'), '--bundle-only', '--stage-out', stageDir],
      { encoding: 'utf8' },
    );
    const parsed = JSON.parse(out.trim());
    assert.equal(parsed.ok, true);
    assert.ok(fs.existsSync(path.join(stageDir, 'runtime/index.mjs')));
    assert.ok(fs.existsSync(path.join(stageDir, 'ui/index.html')));
    assert.ok(fs.existsSync(path.join(stageDir, 'ui/icon.svg')));
    assert.ok(fs.existsSync(path.join(stageDir, 'schemas/tools.json')));
    const viewHtml = fs.readFileSync(path.join(stageDir, 'ui/index.html'), 'utf8');
    const match = /id="chariox-app-view">([^<]+)<\/script>/.exec(viewHtml);
    assert.ok(match, 'encoded chariox-app-view payload present');
    const decoded = JSON.parse(Buffer.from(match[1], 'base64').toString('utf8'));
    assert.equal(decoded.schema, 'chariox.app-view-source.v1');
    assert.equal(decoded.rootId, 'camera-root');
    assert.ok(decoded.style.includes('--chariox-paper'));
    assert.ok(decoded.script.includes('camera_capture_photo'));
  } finally {
    fs.rmSync(stageDir, { recursive: true, force: true });
  }
});
