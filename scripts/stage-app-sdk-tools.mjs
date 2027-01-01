// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Run on the target platform with the frozen workspace dependencies installed,
// before release signing. Only the Node builder and its runtime inputs ship.
import { appBuilderFiles } from './lib/app-builder-files.mjs';
import { copyFile, mkdir, readFile } from 'node:fs/promises';
import { createRequire } from 'node:module';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

const [flag, destination] = process.argv.slice(2);
if (flag !== '--output' || !destination || process.argv.length !== 4) {
  throw new Error('usage: node scripts/stage-app-sdk-tools.mjs --output DIR');
}
const packages = fileURLToPath(new URL('../packages/', import.meta.url));
const tools = join(packages, 'app-sdk-tools');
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

const { data, executable } = appBuilderFiles(`${process.platform}-${process.arch}`);
for (const name of [...data, executable]) {
  const target = join(output, name);
  await mkdir(dirname(target), { recursive: true });
  const modules = 'app-sdk-tools/node_modules/';
  let source = join(packages, name);
  if (name.startsWith(modules)) {
    const dependency = name.startsWith(modules + 'esbuild/') ? 'esbuild' : native;
    const directory = dirname(dependency === 'esbuild' ? esbuild : platform);
    source = join(directory, name.slice(modules.length + dependency.length + 1));
  }
  await copyFile(source, target);
}
