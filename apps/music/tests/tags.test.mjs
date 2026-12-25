// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from 'node:assert/strict';
import test from 'node:test';
import { nameTags, songTags } from '../runtime/tags.mjs';

// All made here: headers of our own around silence.
const be32 = (n) => { const b = Buffer.alloc(4); b.writeUInt32BE(n); return b; };
const le32 = (n) => { const b = Buffer.alloc(4); b.writeUInt32LE(n); return b; };
const sevens = (n) => Buffer.from([(n >> 21) & 127, (n >> 14) & 127, (n >> 7) & 127, n & 127]);
const tagsOf = (name, bytes) => {
  const reads = [];
  const read = async (at, n) => { reads.push(n); return new Uint8Array(bytes.subarray(at, at + n)); };
  return songTags(name, bytes.length, read).then((tags) => ({ ...tags, read: reads.reduce((a, b) => a + b, 0) }));
};
const pick = ({ title, artist, album, durationMs }) => [title, artist, album, durationMs];

test('a name says artist and title, without its number', () => {
  assert.deepEqual(nameTags('Album/03 - Anna Linden - Low tide.mp3'), { artist: 'Anna Linden', title: 'Low tide' });
  assert.deepEqual(nameTags('low_tide.ogg'), { title: 'low tide' });
  assert.deepEqual(nameTags('99.mp3'), { title: '99' });
});

function id3(frames) {
  const body = Buffer.concat(Object.entries(frames).map(([id, data]) => Buffer.concat([Buffer.from(id), be32(data.length), Buffer.alloc(2), data])));
  return Buffer.concat([Buffer.from('ID3\x03\0\0', 'latin1'), sevens(body.length), body]);
}
const frame = (n) => Buffer.concat([Buffer.from([0xff, 0xfb, 0x90, 0]), Buffer.alloc(n - 4)]); // 128 kbit/s, 44100 Hz

test('mp3: names in two alphabets, the length from its rate, also behind a large picture', async () => {
  const utf16 = Buffer.concat([Buffer.from([1, 0xff, 0xfe]), Buffer.from('Möwen', 'utf16le')]);
  const head = { TIT2: utf16, TPE1: Buffer.from('\0Anna', 'latin1'), TALB: Buffer.from('\x03Erstes Licht') };
  const song = Buffer.concat([id3(head), frame(160_000)]);
  assert.deepEqual(pick(await tagsOf('x.mp3', song)), ['Möwen', 'Anna', 'Erstes Licht', 10_000]);
  const covered = await tagsOf('x.mp3', Buffer.concat([id3({ ...head, APIC: Buffer.alloc(400_000, 1) }), frame(1_600_000)]));
  assert.deepEqual(pick(covered), ['Möwen', 'Anna', 'Erstes Licht', 100_000]);
  assert.ok(covered.read < 300_000, 'a small part of the file');
});

function comments(pairs) {
  const list = Object.entries(pairs).map(([k, v]) => Buffer.from(`${k}=${v}`));
  return Buffer.concat([le32(2), Buffer.from('me'), le32(list.length), ...list.flatMap((c) => [le32(c.length), c])]);
}
test('flac, ogg and opus', async () => {
  const info = Buffer.alloc(34);
  info.writeUInt32BE((44_100 << 12) | 0, 10);
  info.writeUInt32BE(44_100 * 12, 14);
  const words = comments({ TITLE: 'Low tide', artist: 'Anna', ALBUM: 'First light' });
  const block = (kind, data) => Buffer.concat([Buffer.from([kind, 0, data.length >> 8, data.length & 255]), data]);
  assert.deepEqual(pick(await tagsOf('x.flac', Buffer.concat([Buffer.from('fLaC'), block(0, info), block(0x84, words)]))), ['Low tide', 'Anna', 'First light', 12_000]);
  const page = (samples, data) => { const h = Buffer.alloc(27); h.write('OggS'); h.writeBigInt64LE(BigInt(samples), 6); return Buffer.concat([h, data]); };
  const vorbis = Buffer.concat([Buffer.from('\x01vorbis'), Buffer.alloc(5), le32(44_100), Buffer.alloc(14)]);
  const ogg = Buffer.concat([page(0, vorbis), page(0, Buffer.concat([Buffer.from('\x03vorbis'), words])), page(44_100 * 7, Buffer.alloc(200))]);
  assert.deepEqual(pick(await tagsOf('x.ogg', ogg)), ['Low tide', 'Anna', 'First light', 7_000]);
  const opus = Buffer.concat([page(0, Buffer.from('OpusHead' + '\0'.repeat(11))), page(0, Buffer.concat([Buffer.from('OpusTags'), words])), page(48_000 * 3, Buffer.alloc(200))]);
  assert.deepEqual(pick(await tagsOf('x.opus', opus)), ['Low tide', 'Anna', 'First light', 3_000]);
});

const box = (kind, ...data) => { const body = Buffer.concat(data); return Buffer.concat([be32(body.length + 8), Buffer.from(kind, 'latin1'), body]); };
test('m4a, with its table behind the sound, and wav', async () => {
  const name = (kind, value) => box(kind, box('data', be32(1), be32(0), Buffer.from(value)));
  const mvhd = box('mvhd', Buffer.alloc(12), be32(1000), be32(61_000), Buffer.alloc(80));
  const moov = box('moov', mvhd, box('udta', box('meta', Buffer.alloc(4), box('ilst', name('\xa9nam', 'Low tide'), name('\xa9ART', 'Anna'), name('\xa9alb', 'First light')))));
  const song = await tagsOf('x.m4a', Buffer.concat([box('ftyp', Buffer.from('M4A ')), box('mdat', Buffer.alloc(3_000_000)), moov]));
  assert.deepEqual(pick(song), ['Low tide', 'Anna', 'First light', 61_000]);
  assert.ok(song.read < 5_000);
  const fmt = Buffer.alloc(24); fmt.write('fmt '); fmt.writeUInt32LE(16, 4); fmt.writeUInt32LE(192_000, 16);
  assert.deepEqual(pick(await tagsOf('Anna - Low tide.wav', Buffer.concat([Buffer.from('RIFF\0\0\0\0WAVE'), fmt, Buffer.from('data'), le32(384_000), Buffer.alloc(400)]))), ['Low tide', 'Anna', '', 2_000]);
});

test('a broken file keeps its name and never throws', async () => {
  for (const kind of ['mp3', 'm4a', 'flac', 'ogg', 'opus', 'wav']) {
    for (const bytes of [Buffer.alloc(0), Buffer.from('ID3'), Buffer.alloc(500, 255), Buffer.from('OggS fLaC moov \x03vorbis \x01vorbis OpusTags')]) {
      assert.deepEqual(pick(await tagsOf(`Anna - Low tide.${kind}`, bytes)).slice(0, 3), ['Low tide', 'Anna', ''], kind);
    }
  }
});
