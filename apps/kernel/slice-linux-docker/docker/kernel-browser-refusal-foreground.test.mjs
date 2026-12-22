import assert from 'node:assert/strict';
import test from 'node:test';
import {
  AgentToolRefusal,
  CaptureRefusal,
  PointerOutsideViewport,
  ResizeRefusal,
  isTransientTabGroupsError,
} from './kernel-browser-refusal.mjs';
import { WindowForeground } from './kernel-browser-foreground.mjs';
import { applyCanonicalDisplay } from './browser-controller-display.mjs';
import { unexpectedDifferences, unexpectedHeaderDifferences } from './kernel-browser-signals.mjs';

test('CaptureRefusal rejects unknown/prototype reasons, PointerOutsideViewport guards finite dims, and refusals are non-transient', () => {
  assert.equal(new CaptureRefusal('view_resized').code, 'capture_view_resized');
  for (const bad of ['unknown', 'toString', 'constructor', '__proto__', null, undefined]) {
    assert.throws(() => new CaptureRefusal(bad), TypeError);
  }
  assert.match(new PointerOutsideViewport({ css_width: 1280, css_height: 800 }).message, /1280x800/);
  assert.doesNotMatch(new PointerOutsideViewport({ css_width: Number.NaN, css_height: 800 }).message, /NaN/);
  assert.doesNotMatch(new PointerOutsideViewport({ css_width: 1280, css_height: Number.POSITIVE_INFINITY }).message, /Infinity/);
  for (const err of [
    new AgentToolRefusal('clip_invalid'),
    new ResizeRefusal('viewport_bounds'),
    new CaptureRefusal('view_resized'),
    new PointerOutsideViewport({ css_width: 1280, css_height: 800 }),
  ]) {
    assert.equal(isTransientTabGroupsError(err, { stale: true }), false);
  }
});

test('WindowForeground rejects empty/non-string tabId claims and requires positive integer epochs', () => {
  const fg = new WindowForeground();
  for (const bad of [null, undefined, '', 123]) {
    assert.throws(() => fg.claim(bad), TypeError);
  }
  const claim = fg.claim('tab-1');
  assert.equal(fg.holds('tab-1', claim), true);
  assert.equal(fg.holds('tab-1', 0), false);
  assert.equal(fg.holds('', claim), false);
  fg.reset();
  assert.equal(fg.holds('tab-1', claim), false);
  assert.equal(fg.holds(null, fg.epoch), false);
});

test('applyCanonicalDisplay rejects non-positive or non-integer viewport dimensions before spawning', async () => {
  for (const bad of [null, {}, { desktop_pixel_width: 0, desktop_pixel_height: 800 }, { desktop_pixel_width: 1280, desktop_pixel_height: -1 }, { desktop_pixel_width: 1280.5, desktop_pixel_height: 800 }]) {
    await assert.rejects(applyCanonicalDisplay(bad, {}), /canonical physical display apply failed/);
  }
});

test('browser signals comparison uses own properties and rejects inherited keys in knownDifferences', () => {
  const diff = unexpectedDifferences({}, { toString: 'custom' });
  assert.deepEqual(diff, [{ key: 'toString', stock: undefined, kernel: 'custom' }]);
  const hdrDiff = unexpectedHeaderDifferences([{ headers: {} }], [{ headers: { constructor: 'x' } }]);
  assert.deepEqual(hdrDiff, [{ key: 'constructor', stock: undefined, kernel: 'x' }]);
});
