#!/usr/bin/env node
// Bundle a TypeScript/JavaScript App for the contained Node.js LTS worker (`runtime.engine: "node"`).
// Signing and package admission remain in `app-package::v2`.
import { build, version as esbuildVersion } from 'esbuild';
import { spawnSync } from 'node:child_process';
import { cp, mkdir, mkdtemp, readFile, rename, rm, writeFile } from 'node:fs/promises';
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
    await readFile(resolve(here, '../../LICENSE'), 'utf8'),
  );
  await writeFile(
    join(sdkNotices, 'BUILD.json'),
    `${JSON.stringify({ sdkVersion: '0.1.0', engine: 'node', esbuild: esbuildVersion }, null, 2)}\n`,
  );

  // Publish both the bundle and its `notices/` directory beside the output,
  // atomically replacing them only after bundling and license checks succeed.
  const outputPath = resolve(output);
  const outputDir = dirname(outputPath);
  const temporary = `${outputPath}.pending-${process.pid}`;
  const noticesTarget = join(outputDir, 'notices');
  const noticesPending = join(outputDir, `.notices-pending-${process.pid}`);
  const noticesBackup = join(outputDir, `.notices-prev-${process.pid}`);
  try {
    await mkdir(outputDir, { recursive: true });
    await writeFile(temporary, await readFile(bundle), { flag: 'wx' });
    await cp(noticesStage, noticesPending, { recursive: true });
    let hadPreviousNotices = false;
    try {
      await rename(noticesTarget, noticesBackup);
      hadPreviousNotices = true;
    } catch (error) {
      if (error?.code !== 'ENOENT') throw error;
    }
    try {
      await rename(noticesPending, noticesTarget);
      await rename(temporary, outputPath);
    } catch (error) {
      await rm(noticesTarget, { recursive: true, force: true });
      if (hadPreviousNotices) {
        await rename(noticesBackup, noticesTarget).catch(() => {});
      }
      throw error;
    }
    if (hadPreviousNotices) {
      await rm(noticesBackup, { recursive: true, force: true });
    }
  } finally {
    await rm(temporary, { force: true });
    await rm(noticesPending, { recursive: true, force: true });
    await rm(noticesBackup, { recursive: true, force: true });
  }
} finally {
  await rm(scratch, { recursive: true, force: true });
}
