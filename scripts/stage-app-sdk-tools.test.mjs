// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { cp, mkdir, mkdtemp, readFile, rm } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import test from 'node:test';
import { fileURLToPath } from 'node:url';

const root = fileURLToPath(new URL('../', import.meta.url));

test('the staged App tools build the SDK template outside the checkout with no package install', async () => {
  const temp = await mkdtemp(join(tmpdir(), 'app-tools-'));
  try {
    const tools = join(temp, 'share', 'chariox');
    const project = join(temp, 'project');
    const output = join(temp, 'index.mjs');
    await mkdir(tools, { recursive: true });
    await cp(join(root, 'packages/app-sdk-js/template'), project, { recursive: true });
    const options = { cwd: project, env: { PATH: process.env.PATH, HOME: temp, TMPDIR: temp } };
    execFileSync(process.execPath, [join(root, 'scripts/stage-app-sdk-tools.mjs'), '--output', tools], options);
    execFileSync(process.execPath, [
      join(tools, 'app-sdk-tools/build-node.mjs'), join(project, 'app.ts'), output,
    ], options);
    execFileSync(process.execPath, ['--check', output], options);
    const bundle = await readFile(output, 'utf8');
    assert.match(bundle, /chariox:app\/state@/);
    assert.doesNotMatch(bundle, /from ['"]@chariox\/app-sdk/);
    const notices = join(output + '.notices', 'chariox-sdk');
    const build = JSON.parse(await readFile(join(notices, 'BUILD.json'), 'utf8'));
    const pinned = JSON.parse(await readFile(join(root, 'packages/app-sdk-tools/package.json'), 'utf8'));
    assert.equal(build.esbuild, pinned.dependencies.esbuild);
    assert.equal(await readFile(join(notices, 'LICENSE'), 'utf8'),
      await readFile(join(root, 'packages/app-sdk-js/LICENSE'), 'utf8'));
  } finally {
    await rm(temp, { recursive: true, force: true });
  }
});
