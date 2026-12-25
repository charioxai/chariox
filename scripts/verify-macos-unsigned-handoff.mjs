#!/usr/bin/env node
// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Verifies the Mac-built unsigned darwin-arm64 release handoff before GitHub's
// `macos` job signs and notarizes it. Refuses missing files, mismatched sizes
// or SHA-256 sums, wrong versions, wrong commits, symlinks, and unexpected
// archive entries.
import { spawnSync } from 'node:child_process';
import { lstat, mkdir, readFile, readdir, rm } from 'node:fs/promises';
import { join, relative, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

import {
  ARCHIVE_NAME,
  HANDOFF_PLATFORM,
  HANDOFF_SCHEMA,
  MACOS_RELEASE_BINARIES,
  MANIFEST_NAME,
  fileDigest,
} from './build-macos-release.mjs';
import { relativeFile } from './release-files.mjs';

const ALLOWED_FLAGS = new Set(['--dir', '--version', '--commit', '--extract']);
const fail = message => {
  throw new Error(message);
};

export function parseArgs(argv) {
  const options = {};
  for (let i = 0; i < argv.length; i += 2) {
    const flag = argv[i];
    const value = argv[i + 1];
    if (!ALLOWED_FLAGS.has(flag) || value === undefined || value.startsWith('--')) {
      fail(`unsupported or incomplete argument ${flag ?? '(missing)'}; expected --dir <handoff-dir> --version <semver> --commit <40-hex> --extract <dir>`);
    }
    const key = flag.slice(2);
    if (key in options) fail(`duplicate argument ${flag}`);
    options[key] = value;
  }
  if (!options.dir) fail('--dir is required');
  if (!/^\d+\.\d+\.\d+(?:-[0-9A-Za-z.-]+)?$/.test(options.version ?? '')) {
    fail('--version must be a semantic version without a leading v');
  }
  if (!/^[0-9a-f]{40}$/.test(options.commit ?? '')) {
    fail('--commit must be a 40-character lowercase hexadecimal Git commit');
  }
  if (!options.extract) fail('--extract is required');
  return {
    dir: resolve(options.dir),
    version: options.version,
    commit: options.commit,
    extract: resolve(options.extract),
  };
}

function runTar(args) {
  const result = spawnSync('tar', args, { encoding: 'utf8', maxBuffer: 16 << 20 });
  if (result.error) fail(`tar failed to start: ${result.error.message}`);
  if (result.status !== 0) {
    fail(`tar ${args[0]} failed: ${(result.stderr || result.stdout || '').trim()}`);
  }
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

async function listRegularFiles(root) {
  const found = [];
  async function walk(directory) {
    for (const name of (await readdir(directory)).sort()) {
      const fullPath = join(directory, name);
      const metadata = await lstat(fullPath);
      const rel = relative(root, fullPath).split('\\').join('/');
      if (metadata.isDirectory()) {
        await walk(fullPath);
      } else if (metadata.isFile()) {
        found.push({ path: relativeFile(rel), mode: metadata.mode });
      } else {
        fail(`extracted archive entry "${rel}" is a symlink or special file`);
      }
    }
  }
  await walk(root);
  return found;
}

export async function verifyMacosUnsignedHandoff(options) {
  const dir = resolve(options.dir);
  const extract = resolve(options.extract);
  if (await lstat(extract).then(() => true, () => false)) {
    fail(`extraction target already exists: ${extract}`);
  }

  const manifestPath = join(dir, MANIFEST_NAME);
  const manifestStat = await lstat(manifestPath).catch(() =>
    fail(`missing Mac handoff manifest ${MANIFEST_NAME} in ${dir}; build and upload the darwin-arm64 handoff for commit ${options.commit} first`),
  );
  if (!manifestStat.isFile()) fail(`${MANIFEST_NAME} must be a regular file`);

  let manifest;
  try {
    manifest = JSON.parse(await readFile(manifestPath, 'utf8'));
  } catch (error) {
    fail(`${MANIFEST_NAME} is not valid JSON: ${error.message}`);
  }
  if (!manifest || typeof manifest !== 'object' || Array.isArray(manifest)) {
    fail(`${MANIFEST_NAME} must be a JSON object`);
  }
  if (manifest.schema !== HANDOFF_SCHEMA) {
    fail(`${MANIFEST_NAME} has schema "${manifest.schema}", expected "${HANDOFF_SCHEMA}"`);
  }
  if (manifest.platform !== HANDOFF_PLATFORM) {
    fail(`${MANIFEST_NAME} is for platform "${manifest.platform}", expected "${HANDOFF_PLATFORM}"`);
  }
  if (manifest.version !== options.version) {
    fail(`${MANIFEST_NAME} is for version "${manifest.version}", expected "${options.version}"`);
  }
  if (manifest.commit !== options.commit) {
    fail(`${MANIFEST_NAME} is for commit ${manifest.commit}, expected ${options.commit}; rebuild on ${options.commit} and upload the new handoff`);
  }
  if (
    manifest.archive?.name !== ARCHIVE_NAME ||
    !Number.isSafeInteger(manifest.archive?.size) ||
    manifest.archive.size <= 0 ||
    !/^[0-9a-f]{64}$/.test(manifest.archive?.sha256 ?? '')
  ) {
    fail(`${MANIFEST_NAME} has an invalid archive descriptor`);
  }
  if (!Array.isArray(manifest.files) || manifest.files.length === 0) {
    fail(`${MANIFEST_NAME} lists no files`);
  }

  const archivePath = join(dir, ARCHIVE_NAME);
  const archiveStat = await lstat(archivePath).catch(() =>
    fail(`missing Mac handoff archive ${ARCHIVE_NAME} in ${dir}; upload both ${ARCHIVE_NAME} and ${MANIFEST_NAME} for commit ${options.commit}`),
  );
  if (!archiveStat.isFile()) fail(`${ARCHIVE_NAME} must be a regular file`);

  const actualArchive = await fileDigest(archivePath);
  if (actualArchive.size !== manifest.archive.size) {
    fail(`${ARCHIVE_NAME} size is ${actualArchive.size} bytes, manifest expects ${manifest.archive.size}`);
  }
  if (actualArchive.sha256 !== manifest.archive.sha256) {
    fail(`${ARCHIVE_NAME} SHA-256 mismatch: got ${actualArchive.sha256}, manifest expects ${manifest.archive.sha256}`);
  }

  const expectedByPath = new Map();
  for (const entry of manifest.files) {
    if (
      typeof entry?.path !== 'string' ||
      !Number.isSafeInteger(entry.size) ||
      entry.size <= 0 ||
      !/^[0-9a-f]{64}$/.test(entry.sha256 ?? '')
    ) {
      fail(`${MANIFEST_NAME} contains an invalid file entry`);
    }
    const cleanPath = relativeFile(entry.path);
    if (expectedByPath.has(cleanPath)) fail(`${MANIFEST_NAME} lists duplicate file ${cleanPath}`);
    expectedByPath.set(cleanPath, entry);
  }
  const requiredPaths = MACOS_RELEASE_BINARIES.map(name => `bin/${name}`).sort();
  for (const path of requiredPaths) {
    if (!expectedByPath.has(path)) {
      fail(`${MANIFEST_NAME} is missing required executable ${path}`);
    }
  }
  for (const path of expectedByPath.keys()) {
    if (!requiredPaths.includes(path)) {
      fail(`${MANIFEST_NAME} lists unexpected file ${path}`);
    }
  }

  assertSafeTarEntries(runTar(['-tzf', archivePath]), runTar(['-tvzf', archivePath]));
  await mkdir(extract, { recursive: true, mode: 0o755 });
  try {
    runTar(['-xzf', archivePath, '-C', extract]);
    const extracted = await listRegularFiles(extract);
    const extractedMap = new Map(extracted.map(item => [item.path, item]));
    for (const path of requiredPaths) {
      const item = extractedMap.get(path);
      if (!item) fail(`${ARCHIVE_NAME} is missing required executable ${path}`);
      if (!(item.mode & 0o100)) fail(`extracted ${path} is not executable`);
      const digest = await fileDigest(join(extract, path));
      const expected = expectedByPath.get(path);
      if (digest.size !== expected.size) {
        fail(`${path} size is ${digest.size} bytes, manifest expects ${expected.size}`);
      }
      if (digest.sha256 !== expected.sha256) {
        fail(`${path} SHA-256 mismatch: got ${digest.sha256}, manifest expects ${expected.sha256}`);
      }
    }
    const unexpected = extracted.map(item => item.path).filter(path => !expectedByPath.has(path));
    if (unexpected.length) {
      fail(`${ARCHIVE_NAME} contains unexpected files: ${unexpected.join(', ')}`);
    }
    return {
      version: manifest.version,
      commit: manifest.commit,
      platform: manifest.platform,
      extract,
      files: requiredPaths.length,
      archiveSha256: actualArchive.sha256,
    };
  } catch (error) {
    await rm(extract, { recursive: true, force: true });
    throw error;
  }
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  verifyMacosUnsignedHandoff(parseArgs(process.argv.slice(2)))
    .then(result => {
      process.stdout.write(`${JSON.stringify(result, null, 2)}\n`);
    })
    .catch(error => {
      process.stderr.write(`verify-macos-unsigned-handoff failed: ${error instanceof Error ? error.message : String(error)}\n`);
      process.exitCode = 1;
    });
}
