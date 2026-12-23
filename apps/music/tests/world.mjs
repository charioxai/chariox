// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// A made-up machine for the tests of Music: its sound, a folder, the list of stations.
import assert from 'node:assert/strict';
import { mkdtempSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { createMusic } from '../runtime/music.mjs';

/** The machine's list, as far as the App sees it. */
export function machine() {
  const calls = [];
  let list = null;
  let revision = 1;
  const status = { state: 'stopped', reason: null, item: null, positionMs: 0, durationMs: null, volume: 1, inCall: false };
  const at = (index) => {
    const { id, title, line, source } = list.items[index];
    Object.assign(status, { index, count: list.items.length, item: { id, title, line, kind: source.kind }, state: 'playing', reason: null });
  };
  return {
    calls,
    status,
    list: () => list,
    set: (changes) => Object.assign(status, changes, { revision: ++revision }),
    async call(command) {
      calls.push(command);
      const { action } = command;
      if (action === 'play') {
        list = command.list;
        status.volume = list.volume;
        at(list.index);
      } else if (action !== 'status') {
        if (!list) throw Object.assign(new Error('nothing'), { code: 'NOTHING_PLAYS' });
        if (action === 'pause') status.state = 'paused';
        if (action === 'resume') status.state = 'playing';
        if (action === 'next') at(Math.min(status.index + 1, list.items.length - 1));
        if (action === 'previous') at(Math.max(status.index - 1, 0));
        if (action === 'volume') status.volume = command.volume;
      }
      if (action !== 'status') revision += 1;
      return { ...status, revision };
    },
  };
}
export const radio = (name, more = {}) => ({
  stationuuid: `id-${name.toLowerCase().replaceAll(' ', '-')}`,
  name,
  url_resolved: `https://radio.example.test/${encodeURIComponent(name)}`,
  tags: 'jazz,swing,old',
  country: 'France',
  bitrate: 128,
  hls: 0,
  lastcheckok: 1,
  ...more,
});

export function setup(t, { files = {}, stations = [radio('Jazz by the river')], online = true } = {}) {
  const dir = mkdtempSync(path.join(tmpdir(), 'chariox-music-'));
  t.after(() => rmSync(dir, { recursive: true, force: true }));
  const sound = machine();
  const asked = [];
  const picks = new Map();
  let clock = 1_000_000;
  const world = {
    sound,
    asked,
    files: { ...files },
    picks,
    online,
    late: [], // how long the machine takes for its next answers
    file: path.join(dir, 'music.json'),
    pass: (ms) => (clock += ms),
    answer: (state) => {
      for (const [id, pick] of picks) if (pick.state === 'pending') picks.set(id, state === 'granted' ? { state, grantId: id.replace('pick', 'grant') } : { state });
    },
    start: () =>
      createMusic({
        file: world.file,
        sound,
        now: () => clock,
        random: () => 0,
        folders: {
          async list(grantId, at) {
            assert.match(grantId, /^grant-\d$/);
            await world.looks?.();
            if (!world.files) throw Object.assign(new Error('gone'), { code: 'NOT_FOUND' });
            const inside = Object.keys(world.files).filter((name) => !at || name.startsWith(at + '/'));
            const names = new Map();
            for (const name of inside) {
              const [first, ...rest] = name.slice(at ? at.length + 1 : 0).split('/');
              names.set(first, rest.length ? { name: first, kind: 'directory' } : { name: first, kind: 'file', size: world.files[name] });
            }
            return [...names.values()];
          },
          read: async () => new Uint8Array(0),
        },
        host: {
          requestFolder: async () => {
            const operationId = `pick-${picks.size + 1}`;
            picks.set(operationId, { state: 'pending' });
            return { state: 'pending', operationId };
          },
          awaitFolder: async (id, waitMs) => {
            assert.equal(waitMs, 0, 'a page is never kept waiting for the person');
            await world.late.shift();
            return picks.get(id);
          },
        },
        fetch: async (url, options) => {
          asked.push([url, options]);
          if (!world.online) throw new Error('offline');
          return { ok: true, json: async () => stations };
        },
      }),
  };
  return world;
}
