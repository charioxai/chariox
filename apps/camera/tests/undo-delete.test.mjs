// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Row 1762: a deleted photo or video comes back with Undo, for the person and for an agent.
import assert from 'node:assert/strict';
import fs from 'node:fs';
import { register } from 'node:module';
import path from 'node:path';
import test from 'node:test';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { createUndoBar } from '../ui/undo-bar.mjs';

const cameraDir = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');

function makeBar() {
  const part = () => Object.assign(new EventTarget(), { hidden: true, textContent: '' });
  const [bar, text, undo, dismiss] = [part(), part(), part(), part()];
  const seen = { inView: true, undone: [], comesBack: true, timer: null };
  const undoBar = createUndoBar({
    bar, text, undo, dismiss,
    isInView: () => seen.inView,
    onUndo: async (item) => {
      seen.undone.push(item.path);
      return seen.comesBack;
    },
    setTimer: (run, ms) => (seen.timer = { run, ms }),
    clearTimer: () => { seen.timer = null; },
  });
  return { bar, text, undo, dismiss, seen, undoBar };
}
const deletion = (name, deleted_at_ms, kind = 'photo') => ({ path: `/c/${name}`, name, kind, deleted_at_ms });
const fire = (target, type) => target.dispatchEvent(new Event(type));

test('row 1762: the bar shows for each new deletion, by whoever, and brings back that one', () => {
  const { bar, text, undo, seen, undoBar } = makeBar();
  undoBar.follow([]);
  assert.equal(bar.hidden, true);
  undoBar.follow([deletion('a.jpg', 10)]);
  assert.deepEqual([bar.hidden, text.textContent, seen.timer.ms], [false, 'Photo deleted', 6000]);
  undoBar.follow([deletion('b.mp4', 20, 'video'), deletion('a.jpg', 10)]);
  assert.equal(text.textContent, 'Video deleted');
  fire(undo, 'click');
  assert.deepEqual([seen.undone, bar.hidden], [['/c/b.mp4'], true]);
  undoBar.follow([deletion('a.jpg', 10)]);
  assert.equal(bar.hidden, true, 'an older deletion is not offered again');
});

test('row 1762: after an Undo that failed the bar stays until it works or is dismissed', async () => {
  const { bar, undo, seen, undoBar } = makeBar();
  undoBar.follow([deletion('a.jpg', 10)]);
  seen.comesBack = false;
  fire(undo, 'click');
  await new Promise(setImmediate);
  fire(bar, 'pointerleave');
  assert.deepEqual([bar.hidden, seen.timer], [false, null]);
  seen.comesBack = true;
  fire(undo, 'click');
  await new Promise(setImmediate);
  assert.deepEqual([seen.undone, bar.hidden], [['/c/a.jpg', '/c/a.jpg'], true]);
});

test('row 1762: the bar waits under the pointer, the keyboard and out of view, and goes by itself, by × or when undone elsewhere', () => {
  const { bar, dismiss, seen, undoBar } = makeBar();
  seen.inView = false;
  undoBar.follow([deletion('a.jpg', 10)]);
  assert.equal(seen.timer, null, 'nobody can see it yet');
  seen.inView = true;
  undoBar.run();
  for (const [on, off] of [['pointerenter', 'pointerleave'], ['focusin', 'focusout']]) {
    fire(bar, on);
    assert.equal(seen.timer, null);
    fire(bar, off);
    assert.equal(seen.timer.ms, 6000);
  }
  seen.timer.run();
  assert.equal(bar.hidden, true);
  undoBar.follow([deletion('b.jpg', 20)]);
  fire(dismiss, 'click');
  assert.equal(bar.hidden, true);
  undoBar.follow([deletion('c.jpg', 30)]);
  undoBar.follow([deletion('b.jpg', 20)]);
  assert.equal(bar.hidden, true, 'an agent brought it back');
});

test('row 1762: the bar is still there when the person comes back after its time ran out unseen', () => {
  const { bar, seen, undoBar } = makeBar();
  undoBar.follow([deletion('a.jpg', 10)]);
  seen.inView = false;
  seen.timer.run();
  assert.equal(bar.hidden, false);
  seen.inView = true;
  undoBar.run();
  assert.equal(seen.timer.ms, 6000);
  seen.timer.run();
  assert.equal(bar.hidden, true);
});

test('row 1762: camera_undo_delete is declared for agents and the person and asks the machine for that file', async () => {
  register('data:text/javascript,' + encodeURIComponent(`
export async function resolve(specifier, context, next) {
  if (specifier === 'chariox:app/device-camera@1.2.0') return { url: 'data:text/javascript,export default { call: (p) => globalThis.__undoCamera(p) }', shortCircuit: true };
  return next(specifier, context);
}`), import.meta.url);
  const asked = [];
  globalThis.__undoCamera = async (payload) => { asked.push(payload); return { kind: 'restored' }; };
  const runtime = (await import(pathToFileURL(path.join(cameraDir, 'runtime/index.mjs')).href + '?undo-delete')).default;
  assert.deepEqual(await runtime.tools.camera_undo_delete({ path: '/c/a.jpg' }), { kind: 'restored' });
  assert.deepEqual(asked, [{ action: 'undo_delete', path: '/c/a.jpg' }]);
  const read = (file) => JSON.parse(fs.readFileSync(path.join(cameraDir, 'schemas', file), 'utf8'));
  const tool = read('tools.json').tools.find(({ name }) => name === 'camera_undo_delete');
  const action = read('ui-actions.json').uiActions.find(({ name }) => name === 'camera_undo_delete');
  assert.deepEqual(action.inputSchema, tool.inputSchema);
});
