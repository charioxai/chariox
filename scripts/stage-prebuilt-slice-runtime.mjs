#!/usr/bin/env node
// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Writes checksum manifests for unsigned Linux release artifacts and stages the
// verified linux-x64 runtime binaries and display codec libraries from the same
// workflow run and commit into an exported slice build context for
// CHARIOX_PREBUILT_RUNTIME=1.
import { spawnSync } from 'node:child_process';
import { chmod, copyFile, lstat, mkdir, mkdtemp, readFile, readdir, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { basename, join, relative, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

import { fileDigest } from './build-macos-release.mjs';
import { relativeFile, stableJson } from './release-files.mjs';

export const UNSIGNED_HANDOFF_SCHEMA = 'chariox.unsigned-release-handoff.v1';
export const SLICE_PREBUILT_FILES = [
  { source: 'bin/chariox-kernel', target: 'chariox-kernel', mode: 0o755, executable: true },
  { source: 'bin/chariox-relay', target: 'chariox-relay', mode: 0o755, executable: true },
  { source: 'bin/chariox', target: 'chariox', mode: 0o755, executable: true },
  { source: 'lib/chariox/display-codecs/libavcodec.so.61', target: 'libavcodec.so.61', mode: 0o644, executable: false },
  { source: 'lib/chariox/display-codecs/libavutil.so.59', target: 'libavutil.so.59', mode: 0o644, executable: false },
  { source: 'lib/chariox/display-codecs/libva.so.2', target: 'libva.so.2', mode: 0o644, executable: false },
  { source: 'lib/chariox/display-codecs/libva-drm.so.2', target: 'libva-drm.so.2', mode: 0o644, executable: false },
  { source: 'lib/chariox/display-codecs/libdrm.so.2', target: 'libdrm.so.2', mode: 0o644, executable: false },
  { source: 'lib/chariox/display-codecs/COPYING.LGPLv2.1', target: 'COPYING.LGPLv2.1', mode: 0o644, executable: false },
  { source: 'lib/chariox/display-codecs/COPYING.VAAPI-MIT', target: 'COPYING.VAAPI-MIT', mode: 0o644, executable: false },
  { source: 'lib/chariox/display-codecs/FFMPEG-NOTICE.txt', target: 'FFMPEG-NOTICE.txt', mode: 0o644, executable: false },
];

const fail = message => {
  throw new Error(message);
};

async function walkRegularFiles(root) {
  const found = [];
  async function walk(directory) {
    for (const name of (await readdir(directory)).sort()) {
      const fullPath = join(directory, name);
      const metadata = await lstat(fullPath);
      const rel = relative(root, fullPath).split('\\').join('/');
      if (metadata.isDirectory()) await walk(fullPath);
      else if (metadata.isFile()) found.push(relativeFile(rel));
      else fail(`unsigned directory contains link or special file: ${rel}`);
    }
  }
  await walk(root);
  return found;
}

function runTar(args) {
  const result = spawnSync('tar', args, { encoding: 'utf8', maxBuffer: 16 << 20 });
  if (result.error) fail(`tar failed to start: ${result.error.message}`);
  if (result.status !== 0) fail(`tar ${args[0]} failed: ${(result.stderr || result.stdout || '').trim()}`);
  return result.stdout ?? '';
}

function assertSafeTarEntries(listing, verboseListing) {
  for (const rawLine of verboseListing.split(/\r?\n/)) {
    const line = rawLine.trim();
    if (!line) continue;
    if (!/^[-d]/.test(line)) {
      fail(`archive contains non-regular/non-directory entry (${line.slice(0, 10)})`);
    }
  }
  for (const rawLine of listing.split(/\r?\n/)) {
    const entry = rawLine.trim();
    if (!entry) continue;
    const normalized = entry.replace(/^\.\//, '').replace(/\/$/, '');
    if (!normalized || normalized === '.') continue;
    if (entry.startsWith('/') || normalized.split('/').some(part => !part || part === '.' || part === '..')) {
      fail(`archive contains unsafe path "${entry}"`);
    }
    relativeFile(normalized);
  }
}

export async function writeUnsignedManifest(options) {
  if (!['linux-x64', 'linux-arm64'].includes(options.platform ?? '')) {
    fail('--platform must be linux-x64 or linux-arm64');
  }
  if (!/^\d+\.\d+\.\d+(?:-[0-9A-Za-z.-]+)?$/.test(options.version ?? '')) {
    fail('--version must be a semantic version');
  }
  if (!/^[0-9a-f]{40}$/.test(options.commit ?? '')) {
    fail('--commit must be a 40-character lowercase hexadecimal Git commit');
  }
  if (!/^[A-Za-z0-9_.-]{1,64}$/.test(String(options.runId ?? ''))) {
    fail('--run-id must be a non-empty workflow run identifier');
  }
  const dir = resolve(options.dir ?? fail('--dir is required'));
  const archive = resolve(options.archive ?? fail('--archive is required'));
  const output = resolve(options.output ?? fail('--output is required'));

  const archiveDigest = await fileDigest(archive);
  const files = [];
  for (const rel of await walkRegularFiles(dir)) {
    const digest = await fileDigest(join(dir, rel));
    files.push({ path: rel, size: digest.size, sha256: digest.sha256 });
  }
  if (!files.length) fail(`no files found in ${dir}`);

  const manifest = {
    schema: UNSIGNED_HANDOFF_SCHEMA,
    platform: options.platform,
    version: options.version,
    commit: options.commit,
    runId: String(options.runId),
    archive: {
      name: basename(archive),
      size: archiveDigest.size,
      sha256: archiveDigest.sha256,
    },
    files,
  };
  await writeFile(output, `${JSON.stringify(JSON.parse(stableJson(manifest)), null, 2)}\n`, { mode: 0o644 });
  return manifest;
}

export async function stagePrebuiltSliceRuntime(options) {
  if (!/^[0-9a-f]{40}$/.test(options.commit ?? '')) {
    fail('--commit must be a 40-character lowercase hexadecimal Git commit');
  }
  if (!/^[A-Za-z0-9_.-]{1,64}$/.test(String(options.runId ?? ''))) {
    fail('--run-id must be a non-empty workflow run identifier');
  }
  const dir = resolve(options.dir ?? fail('--dir is required'));
  const sliceContext = resolve(options.sliceContext ?? fail('--slice-context is required'));
  const prebuiltDir = join(sliceContext, 'apps/kernel/slice-linux-docker/prebuilt');
  const prebuiltStat = await lstat(prebuiltDir).catch(() => fail(`slice build context has no prebuilt directory: ${prebuiltDir}`));
  if (!prebuiltStat.isDirectory()) fail(`prebuilt path is not a directory: ${prebuiltDir}`);

  const manifestPath = join(dir, 'unsigned-linux-x64.manifest.json');
  const manifestStat = await lstat(manifestPath).catch(() =>
    fail(`missing unsigned-linux-x64.manifest.json in ${dir}`),
  );
  if (!manifestStat.isFile()) fail('unsigned-linux-x64.manifest.json must be a regular file');

  let manifest;
  try {
    manifest = JSON.parse(await readFile(manifestPath, 'utf8'));
  } catch (error) {
    fail(`unsigned-linux-x64.manifest.json is not valid JSON: ${error.message}`);
  }
  if (manifest?.schema !== UNSIGNED_HANDOFF_SCHEMA) {
    fail(`unsigned-linux-x64.manifest.json has schema "${manifest?.schema}", expected "${UNSIGNED_HANDOFF_SCHEMA}"`);
  }
  if (manifest.platform !== 'linux-x64') {
    fail(`unsigned-linux-x64.manifest.json is for platform "${manifest.platform}", expected "linux-x64"`);
  }
  if (manifest.commit !== options.commit) {
    fail(`unsigned-linux-x64.manifest.json is for commit ${manifest.commit}, expected ${options.commit}`);
  }
  if (String(manifest.runId) !== String(options.runId)) {
    fail(`unsigned-linux-x64.manifest.json is from run ${manifest.runId}, expected current run ${options.runId}`);
  }
  if (
    manifest.archive?.name !== 'unsigned-linux-x64.tar.gz' ||
    !Number.isSafeInteger(manifest.archive?.size) ||
    manifest.archive.size <= 0 ||
    !/^[0-9a-f]{64}$/.test(manifest.archive?.sha256 ?? '')
  ) {
    fail('unsigned-linux-x64.manifest.json has an invalid archive descriptor');
  }

  const archivePath = join(dir, manifest.archive.name);
  const archiveDigest = await fileDigest(archivePath).catch(() =>
    fail(`missing ${manifest.archive.name} in ${dir}`),
  );
  if (archiveDigest.size !== manifest.archive.size) {
    fail(`${manifest.archive.name} size is ${archiveDigest.size}, manifest expects ${manifest.archive.size}`);
  }
  if (archiveDigest.sha256 !== manifest.archive.sha256) {
    fail(`${manifest.archive.name} SHA-256 mismatch: got ${archiveDigest.sha256}, manifest expects ${manifest.archive.sha256}`);
  }

  const expectedByPath = new Map();
  for (const entry of manifest.files ?? []) {
    if (
      typeof entry?.path !== 'string' ||
      !Number.isSafeInteger(entry.size) ||
      entry.size <= 0 ||
      !/^[0-9a-f]{64}$/.test(entry.sha256 ?? '')
    ) {
      fail('unsigned-linux-x64.manifest.json contains an invalid file entry');
    }
    const clean = relativeFile(entry.path);
    if (expectedByPath.has(clean)) fail(`unsigned-linux-x64.manifest.json lists duplicate file ${clean}`);
    expectedByPath.set(clean, entry);
  }
  for (const spec of SLICE_PREBUILT_FILES) {
    if (!expectedByPath.has(spec.source)) {
      fail(`unsigned-linux-x64.manifest.json is missing required slice runtime file ${spec.source}`);
    }
  }

  assertSafeTarEntries(runTar(['-tzf', archivePath]), runTar(['-tvzf', archivePath]));
  const scratch = await mkdtemp(join(tmpdir(), 'chariox-stage-slice-'));
  const placed = [];
  try {
    runTar(['-xzf', archivePath, '-C', scratch]);
    for (const spec of SLICE_PREBUILT_FILES) {
      const sourcePath = join(scratch, spec.source);
      const sourceStat = await lstat(sourcePath).catch(() => fail(`${manifest.archive.name} is missing ${spec.source}`));
      if (!sourceStat.isFile()) fail(`${spec.source} in archive must be a regular file`);
      if (spec.executable && !(sourceStat.mode & 0o100)) fail(`${spec.source} in archive is not executable`);
      const sourceDigest = await fileDigest(sourcePath);
      const expected = expectedByPath.get(spec.source);
      if (sourceDigest.size !== expected.size) {
        fail(`${spec.source} size is ${sourceDigest.size}, manifest expects ${expected.size}`);
      }
      if (sourceDigest.sha256 !== expected.sha256) {
        fail(`${spec.source} SHA-256 mismatch: got ${sourceDigest.sha256}, manifest expects ${expected.sha256}`);
      }

      const targetPath = join(prebuiltDir, spec.target);
      if (await lstat(targetPath).then(() => true, () => false)) {
        fail(`prebuilt target already exists: ${targetPath}`);
      }
      await copyFile(sourcePath, targetPath);
      await chmod(targetPath, spec.mode);
      placed.push(targetPath);

      const stagedDigest = await fileDigest(targetPath);
      if (stagedDigest.sha256 !== expected.sha256 || stagedDigest.size !== expected.size) {
        fail(`staged ${spec.target} did not match verified source digest`);
      }
    }

    const markerPath = join(prebuiltDir, '.managed-release');
    if (await lstat(markerPath).then(() => true, () => false)) {
      fail(`prebuilt marker already exists: ${markerPath}`);
    }
    await writeFile(markerPath, `commit=${options.commit} run=${options.runId}\n`, { mode: 0o644 });
    placed.push(markerPath);

    return {
      commit: options.commit,
      runId: String(options.runId),
      prebuiltDir,
      stagedFiles: SLICE_PREBUILT_FILES.length,
      archiveSha256: archiveDigest.sha256,
    };
  } catch (error) {
    for (const path of placed) {
      await rm(path, { force: true });
    }
    throw error;
  } finally {
    await rm(scratch, { recursive: true, force: true });
  }
}

function parseCli(argv) {
  const [command, ...rest] = argv;
  const options = {};
  for (let i = 0; i < rest.length; i += 2) {
    const flag = rest[i];
    const value = rest[i + 1];
    if (!flag?.startsWith('--') || value === undefined || value.startsWith('--')) {
      fail(`invalid argument ${flag ?? '(missing)'}`);
    }
    options[flag.slice(2)] = value;
  }
  return { command, options };
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  Promise.resolve()
    .then(async () => {
      const { command, options } = parseCli(process.argv.slice(2));
      if (command === 'manifest') {
        const result = await writeUnsignedManifest({
          dir: options.dir,
          archive: options.archive,
          platform: options.platform,
          version: options.version,
          commit: options.commit,
          runId: options['run-id'],
          output: options.output,
        });
        process.stdout.write(`${JSON.stringify({ schema: result.schema, platform: result.platform, commit: result.commit, runId: result.runId, files: result.files.length, archiveSha256: result.archive.sha256 }, null, 2)}\n`);
        return;
      }
      if (command === 'stage') {
        const result = await stagePrebuiltSliceRuntime({
          dir: options.dir,
          commit: options.commit,
          runId: options['run-id'],
          sliceContext: options['slice-context'],
        });
        process.stdout.write(`${JSON.stringify(result, null, 2)}\n`);
        return;
      }
      fail('usage: stage-prebuilt-slice-runtime.mjs <manifest|stage> ...');
    })
    .catch(error => {
      process.stderr.write(`stage-prebuilt-slice-runtime failed: ${error instanceof Error ? error.message : String(error)}\n`);
      process.exitCode = 1;
    });
}
