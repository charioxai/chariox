#!/usr/bin/env node
// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Builds the unsigned darwin-arm64 release executables on the owner's Mac from
// one exact clean Git commit, checks every finished program with
// scripts/check-program-processor.mjs, and writes the handoff archive, manifest
// and SHA256SUMS that release-bundle.yml's `macos` signing job verifies.
//
// No signing keys are read, accepted or written here; Developer ID signing and
// notarization stay in the release signing step.
import { spawnSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { createReadStream } from 'node:fs';
import { chmod, copyFile, lstat, mkdir, mkdtemp, readdir, rm, stat, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

import { stableJson } from './release-files.mjs';

export const HANDOFF_SCHEMA = 'chariox.macos-unsigned-handoff.v1';
export const HANDOFF_PLATFORM = 'darwin-arm64';
export const ARCHIVE_NAME = 'unsigned-darwin-arm64.tar.gz';
export const MANIFEST_NAME = 'unsigned-darwin-arm64.manifest.json';
export const SUMS_NAME = 'unsigned-darwin-arm64.SHA256SUMS';
export const RUST_BINARIES = [
  'chariox-kernel',
  'chariox-relay',
  'chariox-app-package',
  'chariox-app-wasm-worker',
  'chariox-app-node-worker',
  'chariox-claude-hook',
];
export const MACOS_RELEASE_BINARIES = [
  'chariox',
  'chariox-app-node-worker',
  'chariox-app-package',
  'chariox-app-wasm-worker',
  'chariox-claude-hook',
  'chariox-kernel',
  'chariox-relay',
  'chariox-setup',
];

const REPO_ROOT = resolve(dirname(fileURLToPath(import.meta.url)), '..');
const ALLOWED_FLAGS = new Set([
  '--commit',
  '--version',
  '--public-key',
  '--output',
  '--release-base',
  '--control-plane-url',
]);

const fail = message => {
  throw new Error(message);
};

export function parseArgs(argv, env = process.env) {
  const options = {};
  for (let i = 0; i < argv.length; i += 2) {
    const flag = argv[i];
    const value = argv[i + 1];
    if (!ALLOWED_FLAGS.has(flag) || value === undefined || value.startsWith('--')) {
      fail(`unsupported or incomplete argument ${flag ?? '(missing)'}; expected --commit <40-hex> --version <semver> --public-key <64-hex> --output <dir>`);
    }
    const key = flag.slice(2);
    if (key in options) fail(`duplicate argument ${flag}`);
    options[key] = value;
  }
  const commit = options.commit;
  const version = options.version;
  const publicKey = options['public-key'] ?? env.CHARIOX_RELEASE_PUBLIC_KEY;
  const output = options.output;
  if (!/^[0-9a-f]{40}$/.test(commit ?? '')) {
    fail('--commit must be a 40-character lowercase hexadecimal Git commit');
  }
  if (!/^\d+\.\d+\.\d+(?:-[0-9A-Za-z.-]+)?$/.test(version ?? '')) {
    fail('--version must be a semantic version without a leading v (for example 0.1.1)');
  }
  if (!/^[0-9a-f]{64}$/.test(publicKey ?? '')) {
    fail('--public-key (or CHARIOX_RELEASE_PUBLIC_KEY) must be the 64-character lowercase hexadecimal published release public key; never pass a private key');
  }
  if (!output) fail('--output is required');
  return {
    commit,
    version,
    publicKey,
    output: resolve(output),
    releaseBase: options['release-base'],
    controlPlaneUrl: options['control-plane-url'],
  };
}

export async function fileDigest(path) {
  const metadata = await lstat(path);
  if (!metadata.isFile()) fail(`expected regular file: ${path}`);
  const hash = createHash('sha256');
  await new Promise((done, failed) => {
    const stream = createReadStream(path);
    stream.on('data', chunk => hash.update(chunk));
    stream.on('error', failed);
    stream.on('end', done);
  });
  return { size: metadata.size, sha256: hash.digest('hex') };
}

function defaultRun(command, args, options = {}) {
  const result = spawnSync(command, args, {
    cwd: options.cwd,
    env: options.env ?? process.env,
    encoding: 'utf8',
    stdio: options.capture ? ['ignore', 'pipe', 'pipe'] : 'inherit',
    maxBuffer: 32 << 20,
  });
  if (result.error) fail(`${command} failed to start: ${result.error.message}`);
  if (result.status !== 0) {
    const detail = options.capture ? (result.stderr || result.stdout || '').trim() : `exit ${result.status}`;
    fail(`${command} ${args.join(' ')} failed${detail ? `: ${detail}` : ''}`);
  }
  return result.stdout ?? '';
}

export async function buildMacosRelease(options, deps = {}) {
  const platform = deps.platform ?? process.platform;
  const arch = deps.arch ?? process.arch;
  const repoRoot = resolve(deps.repoRoot ?? REPO_ROOT);
  const run = deps.run ?? defaultRun;
  const nodeBin = deps.nodeBin ?? process.execPath;
  const baseEnv = deps.env ?? process.env;

  if (platform !== 'darwin' || arch !== 'arm64') {
    fail(`macOS release builds must run on an Apple Silicon Mac (darwin/arm64), not ${platform}/${arch}; run this script on the Mac builder`);
  }

  const head = run('git', ['-C', repoRoot, 'rev-parse', 'HEAD'], { capture: true }).trim();
  if (head !== options.commit) {
    fail(`repository HEAD is ${head}, expected ${options.commit}; check out ${options.commit} before running this script`);
  }
  const status = run('git', ['-C', repoRoot, 'status', '--porcelain', '--untracked-files=all'], { capture: true }).trim();
  if (status) {
    fail(`repository working tree is not clean; commit or remove local changes before building a release:\n${status}`);
  }

  const processorCheck = join(repoRoot, 'scripts/check-program-processor.mjs');
  const processorCheckStat = await lstat(processorCheck).catch(() => null);
  if (!processorCheckStat?.isFile()) {
    fail(`missing ${processorCheck}; run from a commit that includes scripts/check-program-processor.mjs`);
  }

  const output = resolve(options.output);
  for (const name of [ARCHIVE_NAME, MANIFEST_NAME, SUMS_NAME]) {
    const existing = await lstat(join(output, name)).catch(() => null);
    if (existing) {
      fail(`output already contains ${join(output, name)}; choose a fresh --output directory or remove the previous handoff first`);
    }
  }
  await mkdir(output, { recursive: true, mode: 0o755 });

  const stage = await mkdtemp(join(tmpdir(), 'chariox-macos-release-'));
  const unsignedDir = join(stage, 'unsigned');
  const binDir = join(unsignedDir, 'bin');
  const setupDir = join(stage, 'setup');
  await mkdir(binDir, { recursive: true, mode: 0o755 });

  try {
    // macOS release kernels stay featureless (no Linux native-display feature).
    const cargoArgs = [
      'build',
      '--release',
      '--locked',
      '-p', 'chariox-kernel',
      '-p', 'chariox-relay',
      '-p', 'chariox-app-package',
      '-p', 'chariox-app-wasm-worker',
      '-p', 'chariox-app-node-worker',
      '-p', 'chariox-claude-hook',
      ...RUST_BINARIES.map(name => `--bin=${name}`),
    ];
    const cargoTargetDir = baseEnv.CARGO_TARGET_DIR
      ? resolve(repoRoot, baseEnv.CARGO_TARGET_DIR)
      : join(repoRoot, 'target');
    run('cargo', cargoArgs, {
      cwd: repoRoot,
      env: {
        ...baseEnv,
        CARGO_TARGET_DIR: cargoTargetDir,
        CHARIOX_RELEASE_VERSION: options.version,
        CHARIOX_SOURCE_COMMIT: options.commit,
      },
    });

    for (const name of RUST_BINARIES) {
      const src = join(cargoTargetDir, 'release', name);
      const dst = join(binDir, name);
      await copyFile(src, dst);
      await chmod(dst, 0o755);
    }

    const kernelVersion = run(join(binDir, 'chariox-kernel'), ['--version'], { capture: true }).trim();
    if (kernelVersion !== `chariox-kernel ${options.version}`) {
      fail(`built chariox-kernel --version was "${kernelVersion}", expected "chariox-kernel ${options.version}"`);
    }
    const kernelCommit = run(join(binDir, 'chariox-kernel'), ['--source-commit'], { capture: true }).trim();
    if (kernelCommit !== options.commit) {
      fail(`built chariox-kernel --source-commit was "${kernelCommit}", expected "${options.commit}"`);
    }

    const wasmIdentity = run(join(binDir, 'chariox-app-wasm-worker'), ['identity'], { capture: true });
    if (!wasmIdentity.includes('"workerBuild"')) {
      fail('chariox-app-wasm-worker identity did not report "workerBuild"');
    }
    const nodeIdentity = run(join(binDir, 'chariox-app-node-worker'), ['identity', '--node', nodeBin], { capture: true });
    if (!nodeIdentity.includes('"worker_build"')) {
      fail('chariox-app-node-worker identity did not report "worker_build"');
    }

    run('pnpm', ['install', '--frozen-lockfile'], { cwd: repoRoot });
    run('pnpm', ['--filter', '@chariox/cli', 'run', 'build'], { cwd: repoRoot });
    run('pnpm', ['--filter', '@chariox/cli', 'run', 'test:compile'], { cwd: repoRoot });
    run('bun', [
      'apps/cli/scripts/compile.mjs',
      '--target', HANDOFF_PLATFORM,
      '--outfile', join(binDir, 'chariox'),
      '--version', options.version,
    ], { cwd: repoRoot });

    // bun writes linked source maps beside the executable; move them out of bin/
    // via copy+remove so crossing filesystems between tmpdir and --output never fails with EXDEV.
    const sourcemapsDir = join(output, 'sourcemaps');
    for (const entry of await readdir(binDir)) {
      if (entry.endsWith('.map')) {
        await mkdir(sourcemapsDir, { recursive: true, mode: 0o755 });
        await copyFile(join(binDir, entry), join(sourcemapsDir, entry));
        await rm(join(binDir, entry), { force: true });
      }
    }
    run(nodeBin, ['apps/cli/scripts/release-smoke.mjs', join(binDir, 'chariox'), options.version], { cwd: repoRoot });

    const setupArgs = [
      'scripts/build-chariox-setup.mjs',
      '--version', options.version,
      '--public-key', options.publicKey,
      '--target', HANDOFF_PLATFORM,
      '--output', setupDir,
    ];
    if (options.releaseBase) setupArgs.push('--release-base', options.releaseBase);
    if (options.controlPlaneUrl) setupArgs.push('--control-plane-url', options.controlPlaneUrl);
    run(nodeBin, setupArgs, { cwd: repoRoot });
    await copyFile(join(setupDir, 'chariox-setup'), join(binDir, 'chariox-setup'));
    await chmod(join(binDir, 'chariox-setup'), 0o755);

    const setupVersion = run(join(binDir, 'chariox-setup'), ['--version'], { capture: true }).trim();
    if (setupVersion !== `Chariox Setup ${options.version}`) {
      fail(`built chariox-setup --version was "${setupVersion}", expected "Chariox Setup ${options.version}"`);
    }

    const builtNames = (await readdir(binDir)).sort();
    const expectedNames = [...MACOS_RELEASE_BINARIES].sort();
    if (builtNames.length !== expectedNames.length || builtNames.some((name, idx) => name !== expectedNames[idx])) {
      fail(`unsigned/bin contains [${builtNames.join(', ')}], expected [${expectedNames.join(', ')}]`);
    }

    // Check every finished executable before packing; nothing enters unsigned/ afterwards.
    run(nodeBin, [processorCheck, ...builtNames.map(name => join(binDir, name))], { cwd: repoRoot });

    const files = [];
    for (const name of builtNames) {
      const fullPath = join(binDir, name);
      const info = await stat(fullPath);
      if (!(info.mode & 0o100)) fail(`bin/${name} is not executable`);
      const digest = await fileDigest(fullPath);
      files.push({ path: `bin/${name}`, size: digest.size, sha256: digest.sha256 });
    }

    const archivePath = join(output, ARCHIVE_NAME);
    run('tar', ['-czf', archivePath, '-C', unsignedDir, '.'], {
      cwd: repoRoot,
      env: { ...baseEnv, COPYFILE_DISABLE: '1' },
    });
    const archiveDigest = await fileDigest(archivePath);

    const manifest = {
      schema: HANDOFF_SCHEMA,
      platform: HANDOFF_PLATFORM,
      version: options.version,
      commit: options.commit,
      archive: {
        name: ARCHIVE_NAME,
        size: archiveDigest.size,
        sha256: archiveDigest.sha256,
      },
      files,
    };
    const manifestPath = join(output, MANIFEST_NAME);
    await writeFile(manifestPath, `${JSON.stringify(JSON.parse(stableJson(manifest)), null, 2)}\n`, { mode: 0o644 });
    const manifestDigest = await fileDigest(manifestPath);

    const sumsPath = join(output, SUMS_NAME);
    await writeFile(
      sumsPath,
      `${archiveDigest.sha256}  ${ARCHIVE_NAME}\n${manifestDigest.sha256}  ${MANIFEST_NAME}\n`,
      { mode: 0o644 },
    );

    return {
      output,
      archivePath,
      manifestPath,
      sumsPath,
      manifest,
      manifestDigest,
    };
  } finally {
    await rm(stage, { recursive: true, force: true });
  }
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  buildMacosRelease(parseArgs(process.argv.slice(2)))
    .then(result => {
      const { version, commit, archive, files } = result.manifest;
      const lines = [
        `OK: built unsigned ${HANDOFF_PLATFORM} release handoff for v${version} (${commit}) in ${result.output}`,
        `  ${ARCHIVE_NAME}  size=${archive.size}  sha256=${archive.sha256}`,
        `  ${MANIFEST_NAME}  size=${result.manifestDigest.size}  sha256=${result.manifestDigest.sha256}`,
        ...files.map(file => `  ${file.path}  size=${file.size}  sha256=${file.sha256}`),
        `Next step: upload the handoff to the private draft release before dispatching release-bundle.yml:`,
        `  gh release create "macos-unsigned-v${version}" --repo charioxai/chariox --draft --target "${commit}" --title "Unsigned macOS handoff v${version}" "${result.archivePath}" "${result.manifestPath}"`,
      ];
      process.stdout.write(`${lines.join('\n')}\n`);
    })
    .catch(error => {
      process.stderr.write(`build-macos-release failed: ${error instanceof Error ? error.message : String(error)}\n`);
      process.exitCode = 1;
    });
}
