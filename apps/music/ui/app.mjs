// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
const el = (id) => document.getElementById(id);
const invoke = (name, input = {}) => window.chariox.call('music_' + name, input);
const PAGE = 100;
const PLAY = 'M7 4l13 8-13 8z';
const PAUSE = 'M8 4v16M16 4v16';
const SPEAKER = 'M4 9v6h4l5 4V5L8 9zM16.5 9a4 4 0 010 6';
const STAR = 'M12 3.5l2.6 5.4 5.9.8-4.3 4.1 1 5.9-5.2-2.8-5.2 2.8 1-5.9L3.5 9.7l5.9-.8z';
let view = 'songs';
let playing = null; // what the machine said last, and when
let shownFolder;
let ownFault = false; // the line above the player tells what a press here ran into
let machineSays; // what the machine last had to say there
let request = 0;

function node(tag, text, cls) {
  const item = document.createElement(tag);
  if (text) item.textContent = text;
  if (cls) item.className = cls;
  return item;
}
function icon(shape, cls) {
  const svg = document.createElementNS('http://www.w3.org/2000/svg', 'svg');
  svg.setAttribute('viewBox', '0 0 24 24');
  svg.append(document.createElementNS(svg.namespaceURI, 'path'));
  svg.firstChild.setAttribute('d', shape);
  if (cls) svg.setAttribute('class', cls);
  return svg;
}
function clock(ms) {
  const seconds = Math.floor(ms / 1000);
  const hours = Math.floor(seconds / 3600);
  const minutes = Math.floor(seconds / 60) % 60;
  return (hours ? hours + ':' + String(minutes).padStart(2, '0') : minutes) + ':' + String(seconds % 60).padStart(2, '0');
}
/** One line above the player, with the way on when what should play does not. */
function say(text, { again = false, other = null } = {}) {
  el('said').textContent = text ?? '';
  el('again').hidden = !again;
  el('other').hidden = !other;
  el('status').hidden = !text;
  if (!other) return;
  el('other').textContent = 'Play ' + other.name;
  el('other').onclick = () => press(async () => showPlayer(await invoke('play', { stationId: other.id })));
}
/** Runs what was pressed; a failure is said in the one line above the player. */
async function press(work) {
  try {
    await work();
    if (ownFault) sayAgain();
  } catch (error) {
    ownFault = true;
    say(error?.message || 'Music got no answer from this machine.');
  }
}
function sayAgain() {
  ownFault = false;
  say(...(machineSays ?? ['']));
}
const running = () => ['starting', 'playing', 'waiting'].includes(playing?.state);

function showPlayer(state) {
  const was = playing?.id;
  playing = { ...state, readAt: performance.now() };
  el('bar').hidden = !state.title;
  if (state.title) {
    el('title').textContent = state.title;
    el('line').textContent = state.kind === 'station' && !state.line ? 'Radio' : state.line;
    el('play').setAttribute('aria-label', running() ? 'Pause' : 'Play');
    el('playShape').setAttribute('d', running() ? PAUSE : PLAY);
    if (document.activeElement !== el('volume')) el('volume').value = state.volume;
    showTime();
  }
  const failed = !state.choosingFolder && state.state === 'failed' && !['file_missing', 'cannot_play'].includes(state.reason);
  const line = [state.message, { again: failed, other: failed && state.others?.[0] }];
  // The machine is heard of at least every 25 seconds: only news of it take the place of a fault told here.
  if (JSON.stringify(line) !== JSON.stringify(machineSays)) {
    machineSays = line;
    sayAgain();
  }
  if (was !== state.id) mark();
}
function showTime() {
  if (!playing?.title) return;
  const live = playing.kind === 'station';
  const at = playing.positionMs + (playing.state === 'playing' ? performance.now() - playing.readAt : 0);
  const length = playing.durationMs;
  el('progress').hidden = live || !length;
  el('length').hidden = live || !length;
  el('time').classList.toggle('alone', live || !length);
  el('at').textContent = live ? (running() ? 'Live' : 'Radio') : clock(length ? Math.min(at, length) : at);
  if (length) {
    el('progress').max = length;
    el('progress').value = at;
    el('length').textContent = clock(length);
  }
}
function mark() {
  for (const row of el('list').querySelectorAll('.row')) {
    if (row.dataset.id === playing?.id) row.setAttribute('aria-current', 'true');
    else row.removeAttribute('aria-current');
  }
}

function songRow(song) {
  const row = node('div', '', 'row');
  row.dataset.id = song.id;
  const play = node('button');
  play.append(
    icon(SPEAKER, 'sign'),
    node('span', song.title, 'name'),
    node('span', song.artist, 'by muted'),
    node('span', song.album, 'album muted'),
    node('span', song.durationMs ? clock(song.durationMs) : '', 'length muted'),
  );
  play.onclick = () => press(async () => showPlayer(await invoke('play', { songId: song.id })));
  row.append(play);
  return row;
}
function stationRow(station) {
  const row = node('div', '', 'row radio');
  row.dataset.id = station.id;
  const play = node('button');
  play.append(icon(SPEAKER, 'sign'), node('span', station.name, 'name'), node('span', station.line, 'by muted'));
  play.onclick = () => press(async () => showPlayer(await invoke('play', { stationId: station.id })));
  const star = node('button', '', 'star');
  star.append(icon(STAR));
  const shown = (on) => {
    station.starred = on;
    star.setAttribute('aria-pressed', String(on));
    star.setAttribute('aria-label', (on ? 'Take the star from ' : 'Star ') + station.name);
  };
  shown(station.starred);
  star.onclick = () =>
    press(async () => {
      await invoke('star', { stationId: station.id, starred: !station.starred });
      shown(!station.starred);
    });
  row.append(play, star);
  return row;
}

function show(rows, empty) {
  el('list').replaceChildren(...rows);
  el('list').hidden = !rows.length;
  el('empty').hidden = Boolean(rows.length);
  if (empty) {
    el('emptyTitle').textContent = empty.title;
    el('emptyText').textContent = empty.text ?? '';
    el('choose').hidden = !empty.folder;
    el('station').hidden = !empty.station;
  }
  mark();
}
async function songs(mine, offset = 0) {
  const query = el('search').value.trim();
  const answer = await invoke('songs', { query, offset, limit: PAGE });
  if (mine !== request) return;
  el('folder').hidden = !answer.folder;
  const rows = answer.songs.map(songRow);
  if (offset) {
    el('more')?.remove();
    el('list').append(...rows);
  } else if (rows.length) show(rows);
  else if (query && !answer.message) show([], { title: `Nothing matches “${query}”.` });
  else {
    show([], {
      title: 'No music yet.',
      text: answer.message ?? 'Choose a folder with your songs, or look for a radio station.',
      folder: true,
      station: true,
    });
  }
  if (offset + answer.songs.length < answer.total) {
    const more = node('button', 'More songs', 'framed');
    more.id = 'more';
    more.onclick = () => press(() => songs(request, offset + answer.songs.length));
    el('list').append(more);
  }
  mark();
}
async function stations(mine) {
  const query = el('search').value.trim();
  el('folder').hidden = true;
  const answer = query ? await invoke('find_station', { query }) : await invoke('stations');
  if (mine !== request) return;
  show(answer.stations.map(stationRow), {
    title: query ? `Nothing matches “${query}”.` : 'No starred station yet.',
    text: query ? 'Try another word, for example jazz.' : 'Search for a name or a kind of music, for example jazz.',
  });
}
function render() {
  const mine = ++request;
  el('clear').hidden = !el('search').value;
  el('songsTab').setAttribute('aria-pressed', String(view === 'songs'));
  el('radioTab').setAttribute('aria-pressed', String(view === 'radio'));
  el('search').placeholder = view === 'songs' ? 'Search songs' : 'Search stations';
  el('search').setAttribute('aria-label', el('search').placeholder);
  return press(() => (view === 'songs' ? songs(mine) : stations(mine)));
}
function open(next) {
  if (view === next) return;
  view = next;
  el('search').value = '';
  sayAgain();
  render();
}
const chooseFolder = () =>
  press(async () => {
    // Counts as said by the machine: its next answer takes this place, also when the question is closed by then.
    machineSays = [(await invoke('choose_folder')).message, {}];
    sayAgain();
  });

el('songsTab').onclick = () => open('songs');
el('radioTab').onclick = () => open('radio');
el('folder').onclick = chooseFolder;
el('choose').onclick = chooseFolder;
el('station').onclick = () => {
  open('radio');
  el('search').focus();
};
let typing;
el('clear').onclick = () => {
  clearTimeout(typing);
  el('search').value = '';
  el('search').focus();
  render();
};
el('search').oninput = () => {
  clearTimeout(typing);
  el('clear').hidden = !el('search').value;
  // The list of stations is asked once the person stops typing.
  typing = setTimeout(render, view === 'songs' ? 150 : 500);
};
for (const key of ['previous', 'next']) el(key).onclick = () => press(async () => showPlayer(await invoke(key)));
el('again').onclick = () => press(async () => showPlayer(await invoke('play')));
el('play').onclick = () => press(async () => showPlayer(await invoke(running() ? 'pause' : 'play')));
el('volume').onchange = () => press(async () => showPlayer(await invoke('volume', { volume: Number(el('volume').value) })));
setInterval(() => {
  if (!document.hidden) showTime();
}, 500);

async function follow() {
  let revision = 0;
  for (;;) {
    try {
      const state = await window.chariox.call('view_state', {});
      revision = state.revision;
      showPlayer(state);
      // A folder was chosen: its songs come now.
      if (shownFolder !== undefined && (state.folderKey !== shownFolder || waitingForFolder && !state.choosingFolder)) render();
      shownFolder = state.folderKey;
      waitingForFolder = state.choosingFolder;
      await window.chariox.changes(revision, 25_000);
    } catch {
      await new Promise((resolve) => setTimeout(resolve, 2_000));
    }
  }
}
let waitingForFolder = false;
render();
follow();
