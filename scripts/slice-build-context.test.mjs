// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// MP-07 / MP-08 / MP-10 / MP-11: supplementary packaging regression checks.
import assert from 'node:assert/strict';
import { mkdir, mkdtemp, readFile, rm, symlink, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { dirname, join } from 'node:path';
import { test } from 'node:test';
import { SLICE_DOCKERFILE, sliceDockerfileInputs, sliceInputRoot, validateSliceBuildContext } from './slice-build-context.mjs';

test('preflight resolves shell/JSON COPY and ADD plus local bind mounts across stages', () => {
  const inputs = sliceDockerfileInputs(`
FROM scratch AS builder
  copy --chmod=0444 ["pins/public.env", "/pins"]
COPY "assets/with space.txt" assets/*.txt \\
  /assets/
ADD assets/archive.tar /archive/
COPY --from=builder --chown=1001:1001 /generated /generated
RUN --mount=type=bind,source=assets/compile.c,target=/compile.c cc /compile.c
RUN --mount=type=bind,from=builder,source=/out,target=/out true
RUN --mount=type=cache,target=/cache true
`);
  assert.deepEqual(inputs, ['pins/public.env', 'assets/with space.txt', 'assets/*.txt', 'assets/archive.tar', 'assets/compile.c']);
  assert.equal(sliceInputRoot('assets/nested/file*.txt'), 'assets/nested');
  assert.equal(sliceInputRoot('pins/public.env'), 'pins/public.env');
  assert.throws(() => sliceInputRoot('*.txt'), /explicit directory/);
  for (const source of ['$INPUT', '../outside', '<<EOF', 'https://example.com/archive', 'assets/**/nested', 'assets/{one,two}'])
    assert.throws(() => sliceDockerfileInputs(`COPY ${source} /`), /unsupported local input/);
  assert.throws(() => sliceDockerfileInputs('COPY --chmod=0555 ["one"]'), /sources and a destination/);
});

test('preflight rejects missing files, unmatched globs, ignored inputs and links', async t => {
  const root = await mkdtemp(join(tmpdir(), 'chariox-slice-inputs-'));
  t.after(() => rm(root, { recursive: true, force: true }));
  await mkdir(dirname(join(root, SLICE_DOCKERFILE)), { recursive: true });
  await mkdir(join(root, 'assets/nested'), { recursive: true });
  const setDockerfile = text => writeFile(join(root, SLICE_DOCKERFILE), `FROM scratch\n${text}\n`);
  await writeFile(join(root, 'assets/file.txt'), 'asset');
  await setDockerfile('COPY --chmod=0444 ["assets/file.txt", "/asset"]\nADD assets/nested /nested\nCOPY assets/*.txt /text/');
  assert.equal((await validateSliceBuildContext(root)).inputs, 3);
  await setDockerfile('COPY assets/*.missing /text/');
  await assert.rejects(validateSliceBuildContext(root), /missing Dockerfile input assets\/\*\.missing/);
  await setDockerfile('RUN --mount=type=bind,source=assets/missing.c,target=/source true');
  await assert.rejects(validateSliceBuildContext(root), /missing Dockerfile input assets\/missing\.c/);
  await setDockerfile('COPY assets/file.txt /asset');
  await rm(join(root, 'assets/file.txt'));
  await assert.rejects(validateSliceBuildContext(root), /missing Dockerfile input assets\/file\.txt/);
  await symlink('/outside', join(root, 'assets/file.txt'));
  await assert.rejects(validateSliceBuildContext(root), /link or special file/);
  await rm(join(root, 'assets/file.txt'));
  await writeFile(join(root, 'assets/file.txt'), 'asset');
  for (const path of ['.dockerignore', `${SLICE_DOCKERFILE}.dockerignore`]) {
    await writeFile(join(root, path), 'assets/file.txt');
    await assert.rejects(validateSliceBuildContext(root), /unsupported ignore file/);
    await rm(join(root, path));
  }
});

test('the slice image carries the licence texts of what is compiled into it', async () => {
  const dockerfile = await readFile(new URL(`../${SLICE_DOCKERFILE}`, import.meta.url), 'utf8');
  const image = dockerfile.slice(dockerfile.lastIndexOf('\nFROM '));
  assert.match(image, /^COPY LICENSE THIRD_PARTY_LICENSES\.md \/usr\/share\/doc\/chariox\/$/m);
  assert.match(image, /^COPY scripts\/licensing\/native\/selkies\.md scripts\/licensing\/native\/x264\.md scripts\/licensing\/native\/ffmpeg\.md \/usr\/share\/doc\/chariox-selkies\/$/m);
});

test('the notices cover the pinned Selkies programs and the x264 and FFmpeg inside them', async () => {
  const read = path => readFile(new URL(`../${path}`, import.meta.url), 'utf8');
  const { selkies, pixelflux, pcmflux } = JSON.parse(await read('apps/kernel/slice-linux-docker/selkies.lock.json'));
  const { x264, ffmpeg } = pixelflux.bundled_sources;
  const [all, programs, x264Notice, ffmpegNotice] = await Promise.all(['THIRD_PARTY_LICENSES.md', 'scripts/licensing/native/selkies.md', 'scripts/licensing/native/x264.md', 'scripts/licensing/native/ffmpeg.md'].map(read));
  for (const [notice, revision] of [[programs, selkies.revision], [programs, pixelflux.revision], [programs, pcmflux.revision], [x264Notice, x264.revision], [ffmpegNotice, ffmpeg.revision]]) {
    assert.ok(notice.includes(revision), `notice of ${revision}`);
    assert.ok(all.includes(revision), `THIRD_PARTY_LICENSES.md names ${revision}`);
  }
  for (const text of [all, x264Notice]) assert.match(text, /Copyright \(C\) 2003-2025 x264 project[\s\S]*GNU GENERAL PUBLIC LICENSE\s+Version 2, June 1991/);
  for (const text of [all, ffmpegNotice]) assert.match(text, /the FFmpeg developers[\s\S]*GNU LESSER GENERAL PUBLIC LICENSE\s+Version 2\.1, February 1999/);
});

// MP-08/MP-10/MP-11: Cargo reads every member even for a single-package build.
test('slice Rust builder includes every workspace member manifest', async () => {
  const root = new URL('../', import.meta.url);
  const manifest = await readFile(new URL('Cargo.toml', root), 'utf8');
  const dockerfile = await readFile(new URL(SLICE_DOCKERFILE, root), 'utf8');
  const builder = dockerfile.slice(dockerfile.indexOf(' AS rust-builder'), dockerfile.indexOf('FROM scratch AS managed-release-artifacts'));
  const inputs = sliceDockerfileInputs(builder);
  const members = manifest.match(/members = \[([\s\S]*?)\]/)[1].matchAll(/"([^"]+)"/g);
  for (const [, member] of members) {
    assert.ok(inputs.some(input => input === member || member.startsWith(`${input}/`)), `missing workspace member ${member}/Cargo.toml`);
  }
});
