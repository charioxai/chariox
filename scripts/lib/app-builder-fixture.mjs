// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { appBuilderFiles } from './app-builder-files.mjs';
import { mkdir, writeFile } from 'node:fs/promises';
import { dirname, join } from 'node:path';
import { createMinimalLinuxElfFixture } from './linux-elf-fixture.mjs';

export async function writeAppBuilderFixture(executables, platform) {
  const root = 'share/chariox/app-builder';
  const { executable: binary, data } = appBuilderFiles(platform);
  for (const name of [...data, binary]) {
    const path = join(executables, root, name);
    await mkdir(dirname(path), { recursive: true });
    const bytes = name === binary && platform.startsWith('linux-')
      ? createMinimalLinuxElfFixture(platform, 'executable', 'esbuild') : Buffer.from(name);
    await writeFile(path, bytes, { mode: name === binary ? 0o755 : 0o644 });
  }
  return `${root}/${binary}`;
}
