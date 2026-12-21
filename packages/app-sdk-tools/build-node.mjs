#!/usr/bin/env node
// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
// Bundle a TypeScript/JavaScript App for the contained Node.js LTS worker (`runtime.engine: "node"`).
// Signing and package admission remain in `app-package::v2`.
import { build, version as esbuildVersion } from 'esbuild';
import { spawn, spawnSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { chmod, cp, lstat, mkdir, mkdtemp, readFile, realpath, rename, rm, writeFile } from 'node:fs/promises';
import { basename, dirname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { npmPackages } from './npm-notices.mjs';

const here = dirname(fileURLToPath(import.meta.url));
const [entry, output] = process.argv.slice(2);
if (!entry || !output || process.argv.length !== 4) {
  throw Error('usage: node build-node.mjs <entry.js|ts> <index.mjs>');
}
const scratchRoot = process.env.TMPDIR;
if (!scratchRoot) throw Error('set TMPDIR to a scratch directory outside the repository');

const expectedEsbuild = JSON.parse(await readFile(join(here, 'package.json'), 'utf8')).dependencies.esbuild;
if (esbuildVersion !== expectedEsbuild) {
  throw Error('esbuild version mismatch; install the frozen pnpm lockfile');
}

const scratch = await mkdtemp(join(scratchRoot, 'app-node-'));
try {
  const bundle = join(scratch, 'index.mjs');
  const built = await build({
    entryPoints: [resolve(entry)],
    outfile: bundle,
    bundle: true,
    format: 'esm',
    platform: 'node',
    target: 'node24',
    // Chariox broker virtual modules are resolved by `chariox-app-node-worker`'s ESM loader hook.
    external: ['chariox:*'],
    alias: {
      '@chariox/app-sdk/node': resolve(here, '../app-sdk-js/src/node.js'),
      '@chariox/app-sdk/event-routing': resolve(here, '../app-sdk-js/src/event-routing.js'),
      '@chariox/app-sdk/workspace': resolve(here, '../app-sdk-js/src/workspace.js'),
      '@chariox/app-sdk': resolve(here, '../app-sdk-js/src/index.js'),
      '@chariox/app-sdk-wasm/event-routing': resolve(here, '../app-sdk-js/src/event-routing.js'),
      '@chariox/app-sdk-wasm/workspace': resolve(here, '../app-sdk-js/src/workspace.js'),
      '@chariox/app-sdk-wasm': resolve(here, '../app-sdk-js/src/index.js'),
    },
    legalComments: 'eof',
    sourcemap: false,
    minify: false,
    metafile: true,
  });

  const npm = await npmPackages(built.metafile.inputs);
  const noticesStage = join(scratch, 'notices');
  const npmNotices = join(noticesStage, 'npm');
  const licenseResult = spawnSync(
    'python3',
    [join(here, 'licenses.py'), '--npm', npmNotices],
    { input: JSON.stringify(npm), encoding: 'utf8' },
  );
  if (licenseResult.error) throw licenseResult.error;
  if (licenseResult.status !== 0) {
    throw Error(`npm licence check failed: ${licenseResult.stderr}`);
  }

  // Preserve SDK license & build provenance alongside bundled npm notices and
  // any MPL-2.0 source copies so the signed bundle carries every required notice.
  const sdkNotices = join(noticesStage, 'chariox-sdk');
  await mkdir(sdkNotices, { recursive: true });
  await writeFile(
    join(sdkNotices, 'LICENSE'),
    await readFile(resolve(here, '../app-sdk-js/LICENSE'), 'utf8'),
  );
  await writeFile(
    join(sdkNotices, 'BUILD.json'),
    `${JSON.stringify({ sdkVersion: '0.1.0', engine: 'node', esbuild: esbuildVersion }, null, 2)}\n`,
  );

  // Serialize publication and rollback per canonical destination output path using an
  // OS-enforced exclusive flock (fcntl.flock LOCK_EX) in a user-private 0700 directory.
  // Lockfiles are never unlinked so concurrent publishers cannot race on inode replacement
  // or steal an active writer's lock, and the OS releases the lock automatically on exit.
  const outputPath = resolve(output);
  const outputDir = dirname(outputPath);
  const noticesTarget = `${outputPath}.notices`;
  await mkdir(outputDir, { recursive: true });
  const canonicalOutputPath = join(await realpath(outputDir), basename(outputPath));
  const stageDir = await mkdtemp(join(outputDir, '.chariox-node-stage-'));
  const stagedBundle = join(stageDir, 'bundle.mjs');
  const stagedNotices = join(stageDir, 'notices');
  const noticesBackup = join(stageDir, 'prev-notices');

  const ensurePrivateLockDir = async () => {
    const uid = typeof process.getuid === 'function' ? process.getuid() : null;
    // Use a host-global lock root independent of caller TMPDIR so concurrent
    // builds with different TMPDIRs targeting the same canonical output always
    // contend on the exact same lockfile.
    const lockRoot = process.platform === 'win32'
      ? (process.env.LOCALAPPDATA || process.env.SystemRoot || 'C:\\Windows\\Temp')
      : '/tmp';
    const lockDir = join(lockRoot, `chariox-build-locks-${uid ?? 'user'}`);
    await mkdir(lockDir, { recursive: true, mode: 0o700 });
    let info = await lstat(lockDir);
    if (info.isSymbolicLink() || !info.isDirectory()) {
      throw Error(`refusing unsafe publish lock directory ${lockDir}`);
    }
    if (uid !== null && info.uid !== uid) {
      throw Error(`publish lock directory ${lockDir} is not owned by current user`);
    }
    if ((info.mode & 0o777) !== 0o700) {
      await chmod(lockDir, 0o700);
      info = await lstat(lockDir);
      if ((info.mode & 0o777) !== 0o700) {
        throw Error(`could not restrict publish lock directory ${lockDir} to mode 0700`);
      }
    }
    return lockDir;
  };

  const PUBLISH_LOCK_BUCKETS = 64;

  const acquirePublishLock = async () => {
    const lockDir = await ensurePrivateLockDir();
    // Map canonical output paths onto a fixed bounded pool of lock buckets so
    // ephemeral dev-push scratch paths never accumulate unbounded lock files
    // while identical output paths always serialize across any caller TMPDIR.
    const bucket = createHash('sha256').update(canonicalOutputPath).digest().readUInt32BE(0) % PUBLISH_LOCK_BUCKETS;
    const lockPath = join(lockDir, `bucket-${bucket}.lock`);
    const flockScript = [
      'import fcntl, os, sys',
      'flags = os.O_CREAT | os.O_RDWR | getattr(os, "O_NOFOLLOW", 0)',
      'fd = os.open(sys.argv[1], flags, 0o600)',
      'fcntl.flock(fd, fcntl.LOCK_EX)',
      'sys.stdout.write("LOCKED\\n")',
      'sys.stdout.flush()',
      'sys.stdin.read()',
    ].join('; ');
    const child = spawn('python3', ['-c', flockScript, lockPath], {
      stdio: ['pipe', 'pipe', 'pipe'],
    });
    const stderrChunks = [];
    child.stderr.on('data', chunk => stderrChunks.push(chunk));
    await new Promise((resolveLock, rejectLock) => {
      let stdoutBuf = '';
      const onData = chunk => {
        stdoutBuf += chunk.toString('utf8');
        if (stdoutBuf.includes('LOCKED\n')) {
          cleanup();
          resolveLock();
        }
      };
      const onError = err => {
        cleanup();
        rejectLock(err);
      };
      const onExit = (code, signal) => {
        cleanup();
        const detail = Buffer.concat(stderrChunks).toString('utf8').trim();
        rejectLock(Error(`publish lock helper exited before locking (code=${code}, signal=${signal}): ${detail}`));
      };
      const cleanup = () => {
        child.stdout.off('data', onData);
        child.off('error', onError);
        child.off('exit', onExit);
      };
      child.stdout.on('data', onData);
      child.once('error', onError);
      child.once('exit', onExit);
    });
    return async () => {
      await new Promise(resolveRelease => {
        if (child.exitCode !== null || child.signalCode !== null) {
          resolveRelease();
          return;
        }
        child.once('exit', () => resolveRelease());
        child.stdin.end();
      });
    };
  };

  try {
    await writeFile(stagedBundle, await readFile(bundle), { flag: 'wx' });
    await cp(noticesStage, stagedNotices, { recursive: true });
    const releaseLock = await acquirePublishLock();
    try {
      let hadPreviousNotices = false;
      try {
        await rename(noticesTarget, noticesBackup);
        hadPreviousNotices = true;
      } catch (error) {
        if (error?.code !== 'ENOENT') throw error;
      }
      try {
        await rename(stagedNotices, noticesTarget);
        await rename(stagedBundle, outputPath);
      } catch (error) {
        await rm(noticesTarget, { recursive: true, force: true });
        if (hadPreviousNotices) {
          await rename(noticesBackup, noticesTarget);
        }
        throw error;
      }
    } finally {
      await releaseLock();
    }
  } finally {
    await rm(stageDir, { recursive: true, force: true });
  }
} finally {
  await rm(scratch, { recursive: true, force: true });
}
