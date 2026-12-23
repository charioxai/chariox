// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { test } from 'node:test';
import { shuffled } from '../runtime/music.mjs';
import { machine, radio, setup } from './world.mjs';

const schemas = (name) => JSON.parse(readFileSync(new URL(`../schemas/${name}.json`, import.meta.url)));
const manifest = JSON.parse(readFileSync(new URL('../app.json', import.meta.url)));

async function withFolder(t, options) {
  const world = setup(t, options);
  const music = world.start();
  await music.tools.music_choose_folder();
  world.answer('granted');
  return { ...world, world, music };
}
const LAKE = 'Anna Linden/First light/01 Morning on the lake.mp3';
const TIDE = 'Anna Linden/First light/02 Low tide.mp3';
const ROOF = 'Ben Berg - Rain on the roof.flac';
const SONGS = { [LAKE]: 5_000, [TIDE]: 6_000, [ROOF]: 7_000, 'cover.jpg': 900, '.hidden.mp3': 10, 'Ben Berg/empty.mp3': 0 };

test('everything a person can press an agent can do, and each action stands in one group', (t) => {
  const tools = schemas('tools').tools.map(({ name }) => name);
  const actions = schemas('ui-actions').uiActions;
  assert.deepEqual(tools, ['view_actions', 'view_state', 'view_changes', ...actions.map(({ name }) => name)]);
  assert.deepEqual(manifest.agentActions.flatMap(({ actions: own }) => own).sort(), actions.map(({ name }) => name).sort());
  const reads = ['music_now', 'music_songs', 'music_stations', 'music_find_station'];
  for (const action of actions) {
    assert.deepEqual(Object.keys(action), ['name', 'description', 'inputSchema'], 'the signed contract takes no other field');
    assert.equal(manifest.agentActions.find(({ actions: own }) => own.includes(action.name)).does, reads.includes(action.name) ? 'read' : 'change', action.name);
  }
  // The machine compares this list with the signed one before each call of an agent: the plain list, nothing around it.
  assert.deepEqual(setup(t).start().tools.view_actions(), actions);
  const page = readFileSync(new URL('../ui/app.mjs', import.meta.url), 'utf8');
  for (const [, name] of page.matchAll(/invoke\('(\w+)'/g)) assert.ok(tools.includes('music_' + name), name);
});

test('the songs of a chosen folder, by name when a file says nothing about itself', async (t) => {
  const { music, world } = await withFolder(t, { files: SONGS });
  const { songs, total, folder } = await music.tools.music_songs();
  assert.deepEqual([total, folder], [3, true]);
  assert.deepEqual(
    songs.map(({ title }) => title).sort(),
    ['Low tide', 'Morning on the lake', 'Rain on the roof'],
  );
  assert.ok(songs.every((song) => !('path' in song)), 'a path is nothing for a person or an agent');
  const found = await music.tools.music_songs({ query: 'ben roof' });
  assert.deepEqual(found.songs.map(({ title, artist }) => [title, artist]), [['Rain on the roof', 'Ben Berg']]);
  delete world.files[ROOF];
  assert.equal((await music.tools.music_songs()).total, 3, 'the folder is not read again for each look');
  world.pass(6 * 60_000);
  assert.equal((await music.tools.music_songs()).total, 2);
  world.pass(6 * 60_000);
  world.files = null;
  assert.match((await music.tools.music_songs()).message, /not there any more/);
});

test('a song plays with the rest of its folder around it, and its last place is known after a restart', async (t) => {
  const { music, sound, world } = await withFolder(t, { files: SONGS });
  const { songs } = await music.tools.music_songs();
  const played = await music.tools.music_play({ songId: songs[1].id });
  assert.deepEqual([played.state, played.title], ['playing', songs[1].title]);
  assert.deepEqual([sound.list().items.length, sound.list().index], [3, 1]);
  assert.equal(sound.list().items[1].source.grantId, 'grant-1');
  assert.equal((await music.tools.music_next()).title, songs[2].title);
  assert.equal((await music.tools.music_pause()).state, 'paused');
  assert.equal((await music.tools.music_play()).state, 'playing', 'Play goes on with what was paused');
  assert.deepEqual(sound.calls.at(-1), { action: 'resume' });

  const { calls, call } = machine();
  Object.assign(sound, { calls, call }); // the machine was started again, too
  const again = await world.start().tools.music_play();
  assert.equal(again.title, songs[1].title);
  await assert.rejects(music.tools.music_play({ songId: 'gone' }), /not in the folder/);
});

test('an artist, or everything mixed', async (t) => {
  const { music, sound } = await withFolder(t, { files: SONGS });
  await music.tools.music_play({ query: 'anna' });
  assert.deepEqual(sound.list().items.map(({ title }) => title).sort(), ['Low tide', 'Morning on the lake']);
  await music.tools.music_play({ shuffle: true });
  assert.equal(sound.list().items.length, 3);
  await assert.rejects(music.tools.music_play({ query: 'nobody' }), /No song matches “nobody”/);
  assert.deepEqual(shuffled([1, 2, 3], () => 0), [2, 3, 1]);
});

test('"Play some music" with nothing there offers a station that one more call starts', async (t) => {
  const world = setup(t);
  const { tools } = world.start();
  const { message, offer, state } = await tools.music_play();
  assert.equal(state, 'stopped');
  assert.equal(message, 'There is no music yet. Shall I play a jazz station? You can also choose a folder with your songs in Music.');
  assert.equal(offer.name, 'Jazz by the river');
  assert.equal((await tools.music_play({ stationId: offer.id })).title, 'Jazz by the river');
  const offline = setup(t, { online: false }).start();
  assert.match((await offline.tools.music_play()).message, /^There is no music yet\. You can choose a folder/);
});

test('stations: only ones that can play, and the list learns nothing but the words', async (t) => {
  const world = setup(t, {
    stations: [radio('Night jazz'), radio('Plain', { url_resolved: 'http://radio.example.test/' }), radio('Pieces', { hls: 1 }), radio('Silent', { lastcheckok: 0 }), radio('  ')],
  });
  const { tools } = world.start();
  const { stations } = await tools.music_find_station({ query: 'Late Jazz' });
  assert.deepEqual(stations, [{ id: 'id-night-jazz', name: 'Night jazz', line: 'Jazz, swing · France · 128 kbit/s', starred: false }]);
  for (const [url, options] of world.asked) {
    assert.match(url, /^https:\/\/de1\.api\.radio-browser\.info\/json\/stations\/search\?(name|tag)=[Ll]ate%20[Jj]azz&/);
    assert.deepEqual(options.headers, { 'User-Agent': 'Chariox Music', Accept: 'application/json' });
  }
  const before = world.asked.length;
  await tools.music_play({ stationId: 'id-night-jazz' });
  await tools.music_star({ stationId: 'id-night-jazz' });
  assert.equal(world.asked.length, before, 'what is played is told to nobody');
  assert.equal((await tools.music_now()).starred, true);
  const again = world.start().tools;
  assert.deepEqual((await again.music_stations()).stations.map(({ name, starred }) => [name, starred]), [['Night jazz', true]]);
  assert.deepEqual((await again.music_star({ stationId: 'id-night-jazz', starred: false })).stations, []);
  const offline = setup(t, { online: false }).start();
  await assert.rejects(offline.tools.music_find_station({ query: 'jazz' }), /does not answer. Check the internet/);
});

test('Next goes through the starred stations', async (t) => {
  const world = setup(t, { stations: [radio('One'), radio('Two'), radio('Three')] });
  const { tools } = world.start();
  await tools.music_find_station({ query: 'x' });
  for (const id of ['id-one', 'id-two']) await tools.music_star({ stationId: id });
  await tools.music_play({ stationId: 'id-three' });
  assert.equal((await tools.music_next()).title, 'One');
  await tools.music_play({ stationId: 'id-two' });
  assert.equal((await tools.music_previous()).title, 'One');
});

test('volume in percent holds for what comes next; nothing to pause is said plainly', async (t) => {
  const { music, sound } = await withFolder(t, { files: SONGS });
  await assert.rejects(music.tools.music_pause(), /Nothing was played yet/);
  assert.equal((await music.tools.music_volume({ volume: 15 })).volume, 15);
  await music.tools.music_play({ shuffle: true });
  assert.equal(sound.list().volume, 0.15);
  await music.tools.music_volume({ volume: 10 });
  assert.equal(sound.status.volume, 0.1);
});

test('what goes wrong is one sentence with the next step', async (t) => {
  const world = setup(t, { stations: [radio('One'), radio('Two')] });
  const { tools } = world.start();
  await tools.music_find_station({ query: 'x' });
  await tools.music_star({ stationId: 'id-two' });
  await tools.music_play({ stationId: 'id-one' });
  world.sound.set({ state: 'failed', reason: 'no_answer' });
  const { message, others } = await tools.music_now();
  assert.deepEqual([message, others.map(({ name }) => name)], ['“One” does not answer.', ['Two']]);
  world.sound.set({ state: 'waiting', reason: 'connection_lost' });
  assert.equal((await tools.music_now()).message, '“One” is coming back in a moment.');
  world.sound.set({ state: 'paused', reason: 'in_call', inCall: true });
  assert.equal((await tools.music_now()).message, '“One” starts after the call.');
  world.sound.set({ state: 'paused', reason: 'no_screen', inCall: false });
  assert.equal((await tools.music_now()).message, '“One” is paused: the device it played on is closed. Press Play where you want to hear it.');
  for (const reason of ['file_missing', 'cannot_play', 'browser_stopped']) {
    world.sound.set({ state: 'failed', reason });
    const { message } = await tools.music_now();
    assert.ok(message && !/undefined|null|browser|_/.test(message), message);
  }
});

test('Play after a failure tries what failed, not what was chosen first', async (t) => {
  const world = setup(t, { stations: [radio('One'), radio('Two')] });
  const { tools } = world.start();
  await tools.music_find_station({ query: 'x' });
  for (const id of ['id-one', 'id-two']) await tools.music_star({ stationId: id });
  await tools.music_play({ stationId: 'id-one' });
  assert.equal((await tools.music_next()).title, 'Two');
  for (const reason of ['no_answer', 'connection_lost', 'browser_stopped', 'cannot_play']) {
    world.sound.set({ state: 'failed', reason });
    const { title, state } = await tools.music_play();
    assert.deepEqual([title, state], ['Two', 'playing'], reason);
    assert.deepEqual(world.sound.calls.at(-1), { action: 'resume' });
  }

  // The folder was gone: the new one is named in a new list, which begins with the song that failed.
  const own = await withFolder(t, { files: SONGS });
  const { songs } = await own.music.tools.music_songs();
  await own.music.tools.music_play({ songId: songs[0].id });
  await own.music.tools.music_next();
  own.sound.set({ state: 'failed', reason: 'file_missing' });
  assert.equal((await own.music.tools.music_play()).title, songs[1].title);
  assert.equal(own.sound.calls.at(-1).action, 'play');
});

test('two questions at once about the chosen folder keep its songs', async (t) => {
  const world = setup(t, { files: SONGS });
  const { tools } = world.start();
  await Promise.all([tools.music_choose_folder(), tools.music_choose_folder()]);
  assert.equal(world.picks.size, 1, 'two quick presses ask once');
  world.answer('granted');
  // The page follows changes while its list and an agent ask, too.
  let release;
  const slow = new Promise((resolve) => (release = resolve));
  world.late = [Promise.resolve(), slow];
  const first = tools.music_songs();
  const second = tools.view_changes({ since: 0 });
  // The second one hears of it while the first already looks through the folder.
  world.looks = async () => {
    release();
    await second;
  };
  assert.equal((await first).total, 3);
  assert.equal((await tools.music_songs()).total, 3);
});

test('another folder chosen while the first is still read brings its own songs', async (t) => {
  const { music, world } = await withFolder(t, { files: SONGS });
  world.looks = async () => {
    world.looks = null;
    await music.tools.music_choose_folder();
    world.answer('granted');
    world.files = { 'New one.mp3': 4_000 };
    await music.tools.music_now();
  };
  const before = (await music.tools.view_state()).folderKey;
  assert.deepEqual((await music.tools.music_songs()).songs.map(({ title }) => title), ['New one']);
  assert.deepEqual((await music.tools.music_songs()).songs.map(({ title }) => title), ['New one']);
  const { folderKey } = await music.tools.view_state();
  assert.ok(before && folderKey && before !== folderKey, 'the page sees that it is another folder');
  assert.ok(!folderKey.includes('grant'));
});

test('the page hears of every change once, also of a chosen or refused folder', async (t) => {
  const world = setup(t, { files: SONGS });
  const { tools } = world.start();
  const { revision } = await tools.view_state();
  assert.equal((await tools.view_changes({ since: revision })).latest, revision);
  assert.equal((await tools.music_choose_folder()).state, 'waiting');
  await tools.music_choose_folder();
  assert.equal(world.picks.size, 1, 'one question at a time');
  const asked = (await tools.view_state()).revision;
  assert.ok(asked > revision);
  assert.equal((await tools.view_changes({ since: asked })).latest, asked);
  assert.match((await tools.view_state()).message, /^Choose the folder in the question/, 'it stays while the question is open');
  world.answer('declined');
  assert.ok((await tools.view_changes({ since: asked })).latest > asked);
  assert.equal((await tools.view_state()).choosingFolder, false);
  assert.equal((await tools.view_state()).message, undefined);
  const before = (await tools.view_state()).revision;
  world.sound.set({ state: 'paused' });
  assert.ok((await tools.view_changes({ since: before })).latest > before);
});
