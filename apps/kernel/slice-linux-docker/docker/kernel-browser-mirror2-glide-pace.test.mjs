// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import test from 'node:test';
import assert from 'node:assert/strict';
import { Mirror2 } from './kernel-browser-mirror2.mjs';

function makeMirror() {
  return new Mirror2({
    host: {
      pageSize: () => ({ width: 1280, height: 800 }),
      browser: { responseBodies: { settled: 0 } },
      displays: new Map(),
    },
  });
}

function makeStream(overrides = {}) {
  return {
    wire: 2,
    tab_id: 'tab-1',
    issued: 10,
    acked: 10,
    bulkSeq: 0,
    resetAt: 0,
    inputAt: 0,
    scrollInputAt: 0,
    movedAt: 0,
    tilesAt: 0,
    tileKeys: '',
    hasOpaque: true,
    tilesPending: true,
    scrollTilesPending: true,
    videoReadyGen: 1,
    pageWheel: true,
    frames: new Map(),
    deferredFrames: new Map(),
    frameSlots: new Map(),
    ownScrolls: new Map(),
    resources: new Map(),
    header: {
      snapshot_complete: 'true',
      font_failures: '[]',
      scroll: '[0,0]',
      focused: 'null',
      focus_visible: 'false',
      selection: 'null',
      fragment: 'null',
      page_wheel: 'true',
      media_playing: 'false',
    },
    ...overrides,
  };
}

test('row 3060 part 2: active pageWheel glide defers resourcesRide, videoReadyDue, tilesDue, and tile probes without affecting native scroll', async () => {
  const mirror = makeMirror();
  const now = Date.now();
  const stream = makeStream({ pageWheel: true, scrollInputAt: now, movedAt: now - 500, tilesAt: now - 5000 });
  const deltaSource = { ops: [], sheets: [], scroll: [0, 120], snapshot_complete: true, video_ready_gen: 2 };

  assert.equal(mirror.glidingPageWheel(stream), true);
  assert.equal(mirror.resourcesRide(stream, deltaSource), false);
  assert.equal(mirror.tilesDue(stream), false);
  assert.equal(mirror.videoReadyDue(stream, deltaSource), false);

  let evaluated = 0;
  mirror.evaluate = async () => { evaluated += 1; return []; };
  stream.tilesPending = false;
  const tiles = await mirror.tiles({}, { tab_id: 'tab-1' }, stream, false, false, false, false);
  assert.deepEqual(tiles, []);
  assert.equal(evaluated, 0, 'tile probe must not evaluate CDP during an active pageWheel glide');
  assert.equal(stream.tilesPending, true, 'deferred glide tiles stay marked pending for settle flush');

  // Native-scroll pages (pageWheel: false) must never defer resources or tiles during scroll.
  const nativeStream = makeStream({ pageWheel: false, scrollInputAt: now, movedAt: now - 500, tilesAt: now - 5000 });
  assert.equal(mirror.glidingPageWheel(nativeStream), false);
  assert.equal(mirror.resourcesRide(nativeStream, deltaSource), true);
  assert.equal(mirror.tilesDue(nativeStream), true);
  assert.equal(mirror.videoReadyDue(nativeStream, deltaSource), true);
});

test('row 3060 part 2: resources, tiles, and videoReady resume immediately after GLIDE_QUIET_MS', () => {
  const mirror = makeMirror();
  const settledAt = Date.now() - 400;
  const stream = makeStream({ pageWheel: true, scrollInputAt: settledAt, movedAt: settledAt, tilesAt: settledAt - 2000 });
  const deltaSource = { ops: [], sheets: [], scroll: [0, 800], snapshot_complete: true, video_ready_gen: 3 };

  assert.equal(mirror.glidingPageWheel(stream), false);
  assert.equal(mirror.resourcesRide(stream, deltaSource), true);
  assert.equal(mirror.tilesDue(stream), true);
  assert.equal(mirror.videoReadyDue(stream, deltaSource), true);
});
