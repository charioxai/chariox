#!/usr/bin/env node
/**
 * Builds and signs the built-in `com.chariox.mail` v2 package (`*.chariox-app` +
 * `*.publisher.json`) into a target `share/chariox/apps/` directory.
 *
 * The signing key MUST live outside the repository (e.g. `~/.chariox/keys/...`);
 * target release artifacts receive only the signed archive and public pin JSON.
 */
import { execFileSync } from 'node:child_process';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';

function argValue(flag) {
  const idx = process.argv.indexOf(flag);
  return idx >= 0 && idx + 1 < process.argv.length ? process.argv[idx + 1] : null;
}

const repoRoot = path.resolve(path.dirname(new URL(import.meta.url).pathname), '..');
const keyPath = argValue('--key');
const outDir = argValue('--out-dir') || path.join(repoRoot, 'target/share/chariox/apps');
const packBin = argValue('--pack-bin') || path.join(repoRoot, 'target/debug/chariox-app-package');

if (!keyPath) {
  console.error('Usage: node scripts/pack-builtin-mail.mjs --key <external-ed25519-key> [--out-dir <dir>] [--pack-bin <path>]');
  process.exit(1);
}

const stageDir = fs.mkdtempSync(path.join(os.tmpdir(), 'chariox-mail-pack-'));
try {
  const mailSrc = path.join(repoRoot, 'apps/mail');
  fs.cpSync(mailSrc, stageDir, {
    recursive: true,
    filter: (src) => !src.includes('node_modules') && !src.includes(`${path.sep}tests`),
  });
  execFileSync(
    'npx',
    [
      'esbuild',
      path.join(mailSrc, 'runtime/index.mjs'),
      '--bundle',
      '--platform=node',
      '--format=esm',
      '--target=node24',
      '--external:node:sqlite',
      '--external:chariox:app/*',
      `--outfile=${path.join(stageDir, 'runtime/index.mjs')}`,
    ],
    { cwd: repoRoot, stdio: 'inherit' },
  );
  fs.mkdirSync(outDir, { recursive: true });
  const archiveOut = path.join(outDir, 'com.chariox.mail.chariox-app');
  const pinOut = path.join(outDir, 'com.chariox.mail.publisher.json');
  const out = execFileSync(
    packBin,
    ['pack', '--source', stageDir, '--key', keyPath, '--out', archiveOut, '--publisher-pin-out', pinOut],
    { encoding: 'utf8' },
  );
  console.log(out.trim());
} finally {
  fs.rmSync(stageDir, { recursive: true, force: true });
}
