// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Title, artist, album and length of a song, from the few parts of its file that hold them.
// `read(offset, length)` returns bytes. Whatever is missing or broken stays out; nothing here throws for a bad file.
const HEAD = 256 * 1024;
const text = (bytes, encoding = 'utf-8') => new TextDecoder(encoding).decode(bytes).replace(/\0[\s\S]*$/, '').trim();
const ascii = (b, at, n) => String.fromCharCode(...b.subarray(at, at + n));
const view = (b) => new DataView(b.buffer, b.byteOffset, b.byteLength);

/** "Artist - Title.mp3", with a track number in front or not. */
export function nameTags(file) {
  const name = file
    .split('/')
    .at(-1)
    .replace(/\.[^.]+$/, '')
    .replace(/_/g, ' ')
    .replace(/^\d{1,3}[ .-]+(?=\S)/, '')
    .trim();
  const [, artist, title] = /^(.+?) [-–] (.+)$/.exec(name) ?? [];
  return title ? { artist, title } : { title: name || file.split('/').at(-1) };
}

function id3Text(bytes) {
  const [encoding] = bytes;
  const body = bytes.subarray(1);
  return text(
    encoding === 1 || encoding === 2 ? body.subarray(0, body.length & ~1) : body,
    encoding === 1 ? (body[0] === 0xfe ? 'utf-16be' : 'utf-16le') : encoding === 2 ? 'utf-16be' : encoding === 3 ? 'utf-8' : 'latin1',
  )
    .replace(/^\ufeff/, '')
    .trim();
}

const BITRATES = {
  1: [0, 32, 40, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320],
  2: [0, 8, 16, 24, 32, 40, 48, 56, 64, 80, 96, 112, 128, 144, 160],
};

function mp3(b, size) {
  const tags = {};
  let audio = 0;
  if (ascii(b, 0, 3) === 'ID3') {
    const major = b[3];
    const synchsafe = (at) => (b[at] << 21) | (b[at + 1] << 14) | (b[at + 2] << 7) | b[at + 3];
    audio = 10 + synchsafe(6);
    const names = { TIT2: 'title', TPE1: 'artist', TALB: 'album', TT2: 'title', TP1: 'artist', TAL: 'album' };
    const short = major < 3;
    for (let at = 10; at + 10 < Math.min(audio, b.length); ) {
      const id = ascii(b, at, short ? 3 : 4);
      if (!/^[A-Z0-9]+$/.test(id)) break;
      const length = short ? (b[at + 3] << 16) | (b[at + 4] << 8) | b[at + 5] : major > 3 ? synchsafe(at + 4) : view(b).getUint32(at + 4);
      const from = at + (short ? 6 : 10);
      if (names[id] && from + length <= b.length && length < 4096) tags[names[id]] = id3Text(b.subarray(from, from + length));
      at = from + length;
    }
  }
  for (let at = audio; at + 200 < b.length; at++) {
    if (b[at] !== 0xff || (b[at + 1] & 0xe6) !== 0xe2) continue;
    const version = (b[at + 1] >> 3) & 3; // 3: MPEG 1, 2: MPEG 2, 0: MPEG 2.5
    const rate = BITRATES[version === 3 ? 1 : 2][b[at + 2] >> 4];
    const hz = [44100, 48000, 32000][(b[at + 2] >> 2) & 3] / { 3: 1, 2: 2, 0: 4 }[version];
    if (!rate || !(hz > 0)) continue;
    const mono = b[at + 3] >> 6 === 3;
    const table = at + 4 + (version === 3 ? (mono ? 17 : 32) : mono ? 9 : 17);
    const frames = ['Xing', 'Info'].includes(ascii(b, table, 4)) && b[table + 7] & 1 ? view(b).getUint32(table + 8) : 0;
    tags.durationMs = Math.round(frames ? (frames * (version === 3 ? 1152 : 576) * 1000) / hz : ((size - at) * 8) / rate);
    break;
  }
  return tags;
}

function comments(b, at) {
  const names = { title: 'title', artist: 'artist', album: 'album' };
  const v = view(b);
  const tags = {};
  at += 4 + v.getUint32(at, true);
  const count = v.getUint32(at, true);
  at += 4;
  for (let i = 0; i < Math.min(count, 200); i++) {
    const length = v.getUint32(at, true);
    if (at + 4 + length > b.length) break;
    const [, key, value] = /^([^=]+)=([\s\S]*)$/.exec(text(b.subarray(at + 4, at + 4 + Math.min(length, 1024)))) ?? [];
    const name = names[key?.toLowerCase()];
    if (name) tags[name] ??= value.trim();
    at += 4 + length;
  }
  return tags;
}

function flac(b) {
  let tags = {};
  for (let at = 4, last = false; !last && at + 4 < b.length; ) {
    last = b[at] > 127;
    const kind = b[at] & 127;
    const length = (b[at + 1] << 16) | (b[at + 2] << 8) | b[at + 3];
    if (kind === 0) {
      const hz = (b[at + 14] << 12) | (b[at + 15] << 4) | (b[at + 16] >> 4);
      const samples = (b[at + 17] & 15) * 2 ** 32 + view(b).getUint32(at + 18);
      if (hz && samples) tags.durationMs = Math.round((samples * 1000) / hz);
    }
    if (kind === 4) tags = { ...tags, ...comments(b, at + 4) };
    at += 4 + length;
  }
  return tags;
}

function find(b, word, from = 0) {
  const bytes = new TextEncoder().encode(word);
  for (let at = from; at + bytes.length <= b.length; at++) if (bytes.every((byte, i) => b[at + i] === byte)) return at;
  return -1;
}

async function ogg(b, size, read) {
  const opus = find(b.subarray(0, 512), 'OpusTags'.slice(0, 4) + 'Head') >= 0;
  const head = opus ? find(b, 'OpusTags') : find(b, '\u0003vorbis');
  const tags = head < 0 ? {} : comments(b, head + (opus ? 8 : 7));
  const rate = opus ? 48_000 : view(b).getUint32(find(b, '\u0001vorbis') + 12, true);
  const from = Math.max(0, size - 64 * 1024);
  const tail = await read(from, size - from);
  for (let at = tail.length - 14; at >= 0; at--) {
    if (tail[at] !== 0x4f || ascii(tail, at, 4) !== 'OggS') continue;
    const samples = Number(view(tail).getBigInt64(at + 6, true));
    if (rate && samples > 0) tags.durationMs = Math.round((samples * 1000) / rate);
    break;
  }
  return tags;
}

function wav(b) {
  const v = view(b);
  let rate = 0;
  for (let at = 12; at + 8 < b.length; ) {
    const length = v.getUint32(at + 4, true);
    if (ascii(b, at, 4) === 'fmt ') rate = v.getUint32(at + 16, true);
    if (ascii(b, at, 4) === 'data') return rate ? { durationMs: Math.round((length * 1000) / rate) } : {};
    at += 8 + length + (length & 1);
  }
  return {};
}

async function mp4(size, read) {
  // The table with everything about the song may stand behind the sound itself.
  for (let at = 0, boxes = 0; at + 8 < size && boxes < 64; boxes++) {
    const head = await read(at, 16);
    let length = view(head).getUint32(0);
    if (length === 1) length = Number(view(head).getBigUint64(8));
    if (length < 8) break;
    if (ascii(head, 4, 4) === 'moov') return moov(await read(at, Math.min(length, 512 * 1024)));
    at += length;
  }
  return {};
}

function moov(b) {
  const tags = {};
  const v = view(b);
  const names = { '\u00a9nam': 'title', '\u00a9ART': 'artist', '\u00a9alb': 'album' };
  const inside = (from, to) => {
    for (let at = from; at + 8 <= to; ) {
      const length = v.getUint32(at);
      const kind = ascii(b, at + 4, 4);
      const end = at + length;
      if (length < 8 || end > to) return;
      if (kind === 'mvhd') {
        const wide = b[at + 8] === 1;
        const scale = v.getUint32(at + (wide ? 28 : 20));
        const units = wide ? Number(v.getBigUint64(at + 32)) : v.getUint32(at + 24);
        if (scale) tags.durationMs = Math.round((units * 1000) / scale);
      } else if (kind === 'udta' || kind === 'ilst') inside(at + 8, end);
      else if (kind === 'meta') inside(at + 12, end);
      else if (names[kind] && length > 24) tags[names[kind]] = text(b.subarray(at + 24, Math.min(end, at + 1048)));
      at = end;
    }
  };
  inside(8, b.length);
  return tags;
}

export async function songTags(file, size, read) {
  let tags = {};
  try {
    const kind = file.split('.').at(-1).toLowerCase();
    if (['m4a', 'm4b', 'mp4'].includes(kind)) tags = await mp4(size, read);
    else {
      let head = await read(0, Math.min(size, HEAD));
      if (kind === 'flac') tags = flac(head);
      else if (['ogg', 'oga', 'opus'].includes(kind)) tags = await ogg(head, size, read);
      else if (kind === 'wav') tags = wav(head);
      else {
        tags = mp3(head, size);
        // A cover picture in front of the sound: the length stands behind it.
        const audio = 10 + ((head[6] << 21) | (head[7] << 14) | (head[8] << 7) | head[9]);
        if (!tags.durationMs && ascii(head, 0, 3) === 'ID3' && audio < size) {
          tags.durationMs = mp3(await read(audio, Math.min(8192, size - audio)), size - audio).durationMs;
        }
      }
    }
  } catch {}
  const clean = (value) => (typeof value === 'string' ? value.replace(/[\u0000-\u001f\u007f]+/g, ' ').trim().slice(0, 200) : '');
  const named = nameTags(file);
  const title = clean(tags.title) || clean(named.title);
  return {
    title,
    artist: clean(tags.artist) || (clean(tags.title) ? '' : clean(named.artist)),
    album: clean(tags.album),
    durationMs: Number.isSafeInteger(tags.durationMs) && tags.durationMs > 0 ? tags.durationMs : null,
  };
}
