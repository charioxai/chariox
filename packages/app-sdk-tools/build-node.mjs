#!/usr/bin/env node
// Bundle a TypeScript/JavaScript App for the contained Node.js LTS worker (`runtime.engine: "node"`).
// Signing and package admission remain in `app-package::v2`.
import { build, version as esbuildVersion } from 'esbuild';
import { spawnSync } from 'node:child_process';
import { mkdtemp, readFile, rename, rm, writeFile } from 'node:fs/promises';
import { dirname, join, resolve } from 'node:path';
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
  const npmNotices = join(scratch, 'npm-notices');
  const licenseResult = spawnSync(
    'python3',
    [join(here, 'licenses.py'), '--npm', npmNotices],
    { input: JSON.stringify(npm), encoding: 'utf8' },
  );
  if (licenseResult.error) throw licenseResult.error;
  if (licenseResult.status !== 0) {
    throw Error(`npm licence check failed: ${licenseResult.stderr}`);
  }

  // Publish beside the target and atomically rename so a failed build never
  // clobbers an existing working bundle.
  const temporary = `${resolve(output)}.pending-${process.pid}`;
  try {
    await writeFile(temporary, await readFile(bundle), { flag: 'wx' });
    await rename(temporary, resolve(output));
  } finally {
    await rm(temporary, { force: true });
  }
} finally {
  await rm(scratch, { recursive: true, force: true });
}
