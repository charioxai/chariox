// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Run on the target platform with the frozen workspace dependencies installed,
// before release signing. Only the Node builder and its runtime inputs ship.
import { copyFile, mkdir, readdir, readFile } from 'node:fs/promises';
import { createRequire } from 'node:module';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

const [flag, destination] = process.argv.slice(2);
if (flag !== '--output' || !destination || process.argv.length !== 4) {
  throw new Error('usage: node scripts/stage-app-sdk-tools.mjs --output DIR');
}
const packages = fileURLToPath(new URL('../packages/', import.meta.url));
const tools = join(packages, 'app-sdk-tools');
const sdk = join(packages, 'app-sdk-js');
const output = resolve(destination);
const load = createRequire(join(tools, 'package.json'));
const esbuild = load.resolve('esbuild/package.json');
const native = `@esbuild/${process.platform}-${process.arch}`;
const platform = createRequire(esbuild).resolve(`${native}/package.json`);
const pinned = load('./package.json').dependencies.esbuild;
for (const manifest of [esbuild, platform]) {
  if (JSON.parse(await readFile(manifest, 'utf8')).version !== pinned) {
    throw new Error('App builder version mismatch. Install the frozen workspace dependencies.');
  }
}

async function stage(from, to, files) {
  for (const name of files) {
    const target = join(output, to, name);
    await mkdir(dirname(target), { recursive: true });
    await copyFile(join(from, name), target);
  }
}

await stage(tools, 'app-sdk-tools', ['build-node.mjs', 'npm-notices.mjs', 'licenses.py', 'package.json', 'LICENSE']);
await stage(sdk, 'app-sdk-js', ['LICENSE', 'package.json']);
await stage(join(sdk, 'src'), 'app-sdk-js/src', (await readdir(join(sdk, 'src'))).filter(name => name.endsWith('.js')));
await stage(dirname(esbuild), 'app-sdk-tools/node_modules/esbuild', ['package.json', 'lib/main.js', 'LICENSE.md']);
await stage(dirname(platform), `app-sdk-tools/node_modules/${native}`, ['package.json', 'bin/esbuild']);
