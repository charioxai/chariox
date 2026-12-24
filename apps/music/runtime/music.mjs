// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { createHash } from 'node:crypto';
import { readFileSync, renameSync, writeFileSync } from 'node:fs';
import { songTags } from './tags.mjs';

const { uiActions } = JSON.parse(readFileSync(new URL('../schemas/ui-actions.json', import.meta.url)));
const SONG = /\.(mp3|m4a|m4b|flac|ogg|oga|opus|wav)$/i;
const MAX_SONGS = 5000;
// What the machine takes as one list.
const MAX_LIST = 500;
const LOOK_AGAIN_MS = 5 * 60_000;
// The public list of radio stations; any of its machines answers the same.
const LISTS = ['https://de1.api.radio-browser.info', 'https://de2.api.radio-browser.info', 'https://fi1.api.radio-browser.info'];
const NOTHING = 'There is no music yet.';
const CHOOSE = 'Choose the folder in the question that just appeared.';
const fail = (message) => Object.assign(new Error(message), { code: 'MUSIC' });
const songId = (path) => createHash('sha256').update(path).digest('hex').slice(0, 16);
const quoted = (name) => `“${name}”`;
const words = (query) => short(query).toLocaleLowerCase().split(' ').filter(Boolean);
/** A folder often names what the file itself does not: the artist, the album. */
function matching(songs, query) {
  const wanted = words(query);
  if (!wanted.length) return songs;
  return songs.filter(({ title, artist, album, path }) => {
    const all = `${title} ${artist} ${album} ${path}`.toLocaleLowerCase();
    return wanted.every((word) => all.includes(word));
  });
}
const short = (value, most = 120) => String(value ?? '').replace(/\s+/g, ' ').trim().slice(0, most);

function station(entry) {
  const url = String(entry?.url_resolved || entry?.url || '');
  const name = short(entry?.name);
  // Only secure addresses, and none that is sent in pieces: this Browser cannot play those.
  if (!name || !url.startsWith('https://') || url.length > 2048 || entry.hls === 1 || entry.lastcheckok === 0) return null;
  const kind = short(String(entry.tags ?? '').split(',').filter(Boolean).slice(0, 2).join(', '), 40);
  const line = [
    kind && kind[0].toUpperCase() + kind.slice(1),
    short(entry.country, 40),
    entry.bitrate > 0 && `${entry.bitrate} kbit/s`,
  ].filter(Boolean).join(' · ');
  return { id: String(entry.stationuuid), name, line, url };
}

export function shuffled(items, random = Math.random) {
  const list = [...items];
  for (let i = list.length - 1; i > 0; i--) {
    const j = Math.floor(random() * (i + 1));
    [list[i], list[j]] = [list[j], list[i]];
  }
  return list;
}

export function createMusic({ file, sound, folders, host, fetch, now = Date.now, random = Math.random }) {
  let saved = { folder: null, songs: [], stars: [], last: null, volume: 1 };
  try {
    saved = { ...saved, ...JSON.parse(readFileSync(file, 'utf8')) };
  } catch {}
  let own = now();
  let asked = null; // the question for a folder that is still open
  let asking = null;
  let looking = null;
  let lookedAt = 0;
  let folderGone = false;
  let soundRevision = 0;
  const found = new Map();

  function save(changes) {
    Object.assign(saved, changes);
    own += 1;
    writeFileSync(`${file}.new`, JSON.stringify(saved), { mode: 0o600 });
    renameSync(`${file}.new`, file);
  }
  const ask = async (command) => {
    const status = await sound.call(command);
    soundRevision = Math.max(soundRevision, status.revision ?? 0);
    return status;
  };
  const starred = (id) => saved.stars.some((s) => s.id === id);
  const shownStation = ({ id, name, line }) => ({ id, name, line, starred: starred(id) });
  const shownSong = ({ id, title, artist, album, durationMs }) => ({ id, title, artist, album, durationMs });

  /** The person's answer to the question for a folder, once it is there. */
  async function folderAnswer() {
    const question = asked;
    if (!question) return;
    const answer = await host.awaitFolder(question, 0).catch(() => ({ state: 'expired' }));
    // The page and an agent ask at the same time: only the first to hear the answer acts on it.
    if (answer.state === 'pending' || asked !== question) return;
    asked = null;
    own += 1;
    if (answer.state !== 'granted') return;
    folderGone = false;
    lookedAt = 0;
    save({ folder: { grantId: answer.grantId }, songs: [] });
  }

  async function look(folder) {
    const known = new Map(saved.songs.map((song) => [`${song.path} ${song.size}`, song]));
    const songs = [];
    const waiting = [''];
    while (waiting.length && songs.length < MAX_SONGS) {
      const at = waiting.shift();
      const entries = await folders.list(folder.grantId, at);
      for (const { name, kind, size } of entries.sort((a, b) => a.name.localeCompare(b.name, undefined, { numeric: true }))) {
        if (name.startsWith('.')) continue;
        const path = at ? `${at}/${name}` : name;
        if (kind === 'directory' && path.split('/').length < 8) waiting.push(path);
        if (kind === 'file' && SONG.test(name) && size > 0 && songs.length < MAX_SONGS) {
          songs.push(known.get(`${path} ${size}`) ?? { id: songId(path), path, size });
        }
      }
    }
    if (saved.folder !== folder) return;
    const fresh = songs.filter((song) => song.title === undefined);
    let next = 0;
    const reader = async () => {
      while (next < fresh.length) {
        const song = fresh[next++];
        Object.assign(song, await songTags(song.path, song.size, (offset, length) => folders.read(folder.grantId, song.path, { offset, length })));
      }
    };
    await Promise.all([reader(), reader(), reader(), reader()]);
    if (saved.folder !== folder) return;
    lookedAt = now();
    if (fresh.length || songs.length !== saved.songs.length) save({ songs });
  }

  /** The songs of the folder, looked up again when that was some minutes ago. */
  async function songs() {
    await folderAnswer();
    // Another folder may be chosen while this one is read: then that one is read, too.
    while (saved.folder && now() - lookedAt > LOOK_AGAIN_MS) {
      const folder = saved.folder;
      looking ??= look(folder).then(
        () => {
          if (saved.folder === folder) folderGone = false;
        },
        () => {
          if (saved.folder !== folder) return;
          folderGone = true;
          lookedAt = now();
        },
      ).finally(() => {
        looking = null;
      });
      await looking;
    }
    return saved.songs;
  }

  async function list(path) {
    for (const origin of LISTS) {
      try {
        const answer = await fetch(origin + path, { headers: { 'User-Agent': 'Chariox Music', Accept: 'application/json' } });
        if (answer.ok) return (await answer.json()).map(station).filter(Boolean);
      } catch {}
    }
    throw fail('The list of radio stations does not answer. Check the internet connection.');
  }

  async function search(query, limit = 40) {
    const text = short(query, 80);
    if (!text) throw fail('Say what kind of station you want.');
    const common = `limit=${limit}&hidebroken=true&is_https=true&order=clickcount&reverse=true`;
    const [byName, byKind] = await Promise.all([
      list(`/json/stations/search?name=${encodeURIComponent(text)}&${common}`),
      list(`/json/stations/search?tag=${encodeURIComponent(text.toLowerCase())}&${common}`),
    ]);
    const stations = [...new Map([...byKind, ...byName].map((s) => [s.id, s])).values()].slice(0, limit);
    for (const s of stations) found.set(s.id, s);
    return stations;
  }

  async function stationOf(id) {
    const known = found.get(id) ?? saved.stars.find((s) => s.id === id) ?? (saved.last?.station?.id === id ? saved.last.station : null);
    if (known) return known;
    if (!/^[\w-]{1,64}$/.test(id)) throw fail('That station is not known. Search for it again.');
    const [answer] = await list(`/json/stations/byuuid/${id}`);
    if (!answer) throw fail('That station is not known any more. Search for another one.');
    found.set(id, answer);
    return answer;
  }

  const soundSong = (song) => ({
    id: song.id,
    title: song.title,
    line: [song.artist, song.album].filter(Boolean).join(' · ').slice(0, 200),
    source: { kind: 'song', grantId: saved.folder.grantId, path: song.path },
  });
  const soundStation = (s) => ({ id: s.id, title: s.name, line: s.line, source: { kind: 'station', url: s.url } });

  async function playSongs(all, first) {
    const from = first ? all.indexOf(first) : 0;
    const items = all.slice(from, from + MAX_LIST);
    // The songs before it stay within reach of Previous.
    const before = all.slice(Math.max(0, from - (MAX_LIST - items.length)), from);
    save({ last: { songs: [...before, ...items].map((song) => song.id), songId: (first ?? items[0]).id } });
    return begin([...before, ...items].map(soundSong), before.length);
  }
  async function playStation(chosen) {
    const stations = starred(chosen.id) ? saved.stars : [chosen, ...saved.stars];
    save({ last: { station: chosen } });
    return begin(stations.map(soundStation), stations.findIndex((s) => s.id === chosen.id));
  }
  async function begin(items, index) {
    return told(await ask({ action: 'play', list: { items, index, volume: saved.volume } }), true);
  }

  /** What a person or an agent hears back: what plays, or one sentence with the next step. */
  function told(status, wanted = false) {
    const item = status.item ?? null;
    const answer = {
      state: status.state,
      title: item?.title ?? null,
      line: item?.line ?? '',
      kind: item?.kind ?? null,
      id: item?.id ?? null,
      positionMs: status.positionMs ?? 0,
      durationMs: status.durationMs ?? null,
      volume: Math.round((item ? status.volume : saved.volume) * 100),
      starred: item?.kind === 'station' && starred(item.id),
    };
    const name = item && quoted(item.title);
    if (status.reason === 'in_call' || (wanted && status.inCall && status.state === 'paused')) answer.message = `${name} starts after the call.`;
    else if (status.reason === 'no_screen') answer.message = `${name} is paused: the device it played on is closed. Press Play where you want to hear it.`;
    else if (status.state === 'waiting') answer.message = `${name} is coming back in a moment.`;
    else if (status.state === 'failed') {
      const others = item.kind === 'station' ? saved.stars.filter((s) => s.id !== item.id).slice(0, 3) : [];
      answer.reason = status.reason;
      if (others.length) answer.others = others.map(({ id, name }) => ({ id, name }));
      answer.message = {
        file_missing: 'The songs are not there any more. Choose the folder again.',
        cannot_play: `${name} cannot be played.`,
        browser_stopped: 'The sound of this machine stopped. Press Play to try again.',
      }[status.reason] ?? `${name} does not answer.${others.length ? '' : ' Try another station.'}`;
    }
    return answer;
  }

  async function playAnything() {
    const status = await ask({ action: 'status' });
    // What failed is tried again where it stands; only a folder that is gone needs a new list.
    const gone = status.state === 'failed' && status.reason === 'file_missing';
    if (status.item && !gone) return told(await ask({ action: 'resume' }), true);
    const all = await songs();
    if (saved.last?.station) return playStation(saved.last.station);
    const last = all.find((song) => song.id === status.item?.id) ?? all.find((song) => song.id === saved.last?.songId);
    if (last) {
      const byId = new Map(all.map((song) => [song.id, song]));
      return playSongs(saved.last.songs.map((id) => byId.get(id)).filter(Boolean), last);
    }
    if (all.length) return playSongs(shuffled(all, random));
    if (saved.stars.length) return playStation(saved.stars[0]);
    const nothing = { state: 'stopped', title: null, message: `${folderNote() ?? NOTHING} You can choose a folder with your songs in Music, or look for a radio station.` };
    const [offer] = await search('jazz', 10).catch(() => []);
    if (!offer) return nothing;
    return {
      ...nothing,
      message: `${folderNote() ?? NOTHING} Shall I play a jazz station? You can also choose a folder with your songs in Music.`,
      offer: shownStation(offer),
    };
  }

  function folderNote() {
    if (!saved.folder) return null;
    if (folderGone) return 'The folder with your songs is not there any more. Choose it again.';
    return saved.songs.length ? null : 'The folder has no songs that Music can play.';
  }

  async function press(action) {
    try {
      return told(await ask({ action }), true);
    } catch (error) {
      if (error?.code === 'NOTHING_PLAYS') throw fail('Nothing was played yet.');
      throw error;
    }
  }

  const now_ = async () => {
    await folderAnswer();
    const answer = told(await ask({ action: 'status' }));
    if (asked) answer.message = CHOOSE;
    return { ...answer, folder: Boolean(saved.folder), choosingFolder: Boolean(asked) };
  };
  const revision = () => own + soundRevision;

  return {
    tools: {
      view_actions: () => uiActions,
      view_state: async () => ({ ...(await now_()), folderKey: saved.folder ? songId(saved.folder.grantId) : null, revision: revision() }),
      view_changes: async ({ since = 0 } = {}) => {
        await folderAnswer();
        await ask({ action: 'status' });
        const latest = revision();
        return { latest, dropped: latest !== since, changes: [] };
      },
      music_now: now_,
      music_songs: async ({ query = '', offset = 0, limit = 100 } = {}) => {
        const all = matching(await songs(), query);
        const note = folderNote();
        return {
          songs: all.slice(offset, offset + limit).map(shownSong),
          total: all.length,
          folder: Boolean(saved.folder),
          ...(note ? { message: note } : {}),
        };
      },
      music_stations: () => ({ stations: saved.stars.map(shownStation) }),
      music_find_station: async ({ query }) => ({ stations: (await search(query)).map(shownStation) }),
      music_play: async ({ songId, stationId, query = '', shuffle = false } = {}) => {
        if (stationId) return playStation(await stationOf(stationId));
        if (!songId && !query && !shuffle) return playAnything();
        const wanted = matching(await songs(), query);
        const first = songId ? wanted.find((song) => song.id === songId) : null;
        if (songId && !first) throw fail('That song is not in the folder any more.');
        if (!wanted.length) throw fail(folderNote() ?? (saved.folder ? `No song matches ${quoted(short(query))}.` : `${NOTHING} Choose a folder with your songs in Music.`));
        return playSongs(shuffle ? shuffled(wanted, random) : wanted, shuffle ? null : first);
      },
      music_pause: () => press('pause'),
      music_next: () => press('next'),
      music_previous: () => press('previous'),
      music_volume: async ({ volume }) => {
        save({ volume: volume / 100 });
        const status = await ask({ action: 'status' });
        return told(status.item ? await ask({ action: 'volume', volume: volume / 100 }) : status);
      },
      music_star: async ({ stationId, starred: star = true }) => {
        if (!star) save({ stars: saved.stars.filter((s) => s.id !== stationId) });
        else if (!starred(stationId)) {
          if (saved.stars.length >= 200) throw fail('200 stations have a star. Take one away first.');
          const chosen = await stationOf(stationId);
          save({ stars: [...saved.stars, chosen] });
        }
        return { stations: saved.stars.map(shownStation) };
      },
      music_choose_folder: async () => {
        await folderAnswer();
        if (!asked) {
          asking ??= host.requestFolder({ reason: 'Music plays the songs in it. Nothing in it is changed.', mode: 'read_only' }).then(
            (answer) => {
              asked = answer.operationId;
              own += 1;
            },
          ).finally(() => {
            asking = null;
          });
          await asking;
        }
        return { state: 'waiting', message: CHOOSE };
      },
    },
  };
}
