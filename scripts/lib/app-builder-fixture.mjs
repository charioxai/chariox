// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { mkdir, writeFile } from 'node:fs/promises';
import { dirname, join } from 'node:path';
import { createMinimalLinuxElfFixture } from './linux-elf-fixture.mjs';

export async function writeAppBuilderFixture(executables, platform) {
  const root = 'share/chariox/app-builder';
  const native = `app-sdk-tools/node_modules/@esbuild/${platform}`;
  const binary = `${native}/bin/esbuild`;
  const data = [
    'app-sdk-tools/build-node.mjs', 'app-sdk-tools/npm-notices.mjs', 'app-sdk-tools/licenses.py',
    'app-sdk-tools/package.json', 'app-sdk-tools/LICENSE',
    'app-sdk-tools/node_modules/esbuild/package.json', 'app-sdk-tools/node_modules/esbuild/lib/main.js',
    'app-sdk-tools/node_modules/esbuild/LICENSE.md', `${native}/package.json`,
    'app-sdk-js/LICENSE', 'app-sdk-js/package.json',
    ...['core', 'event-routing', 'feed', 'folders', 'harnesses', 'http', 'index', 'node', 'schedules', 'workspace']
      .map(name => `app-sdk-js/src/${name}.js`),
  ];
  for (const name of [...data, binary]) {
    const path = join(executables, root, name);
    await mkdir(dirname(path), { recursive: true });
    const bytes = name === binary && platform.startsWith('linux-')
      ? createMinimalLinuxElfFixture(platform, 'executable', 'esbuild') : Buffer.from(name);
    await writeFile(path, bytes, { mode: name === binary ? 0o755 : 0o644 });
  }
  return `${root}/${binary}`;
}
