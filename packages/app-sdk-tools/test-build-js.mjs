import { test } from 'node:test';
import assert from 'node:assert/strict';
import { mkdir, mkdtemp, readFile, rm, writeFile } from 'node:fs/promises';
import { spawnSync } from 'node:child_process';
import { tmpdir } from 'node:os';
import { join } from 'node:path';

const scratchBase = () => process.env.TMPDIR || tmpdir();

test('build-node bundles a TypeScript App into standalone ESM with external chariox:* imports', async () => {
  const directory = await mkdtemp(join(scratchBase(), 'app-node-bundler-test-'));
  try {
    const entry = join(directory, 'app.ts');
    const output = join(directory, 'index.mjs');
    await writeFile(
      entry,
      'import { defineApp, state } from "@chariox/app-sdk/node";\nexport const handlers = defineApp({ tools: { async ping() { const rec = await state.get("k"); return { v: rec?.value ?? null }; } } });\nexport default handlers;\n',
    );
    const result = spawnSync(
      process.execPath,
      ['packages/app-sdk-tools/build-node.mjs', entry, output],
      { encoding: 'utf8', env: { ...process.env, TMPDIR: scratchBase() } },
    );
    assert.equal(result.status, 0, result.stderr);
    const bundled = await readFile(output, 'utf8');
    assert.match(bundled, /chariox:app\/state@1\.0\.0/);
    assert.match(bundled, /chariox:app\/registry@1\.0\.0/);
  } finally {
    await rm(directory, { recursive: true, force: true });
  }
});

test('build-node refuses GPL and unlicensed bundled dependencies and preserves the prior bundle', async () => {
  const directory = await mkdtemp(join(scratchBase(), 'app-license-test-'));
  try {
    const dependency = join(directory, 'node_modules/unapproved');
    await mkdir(dependency, { recursive: true });
    await writeFile(join(dependency, 'index.js'), 'export const value = 1;');
    const entry = join(directory, 'app.js');
    const output = join(directory, 'index.mjs');
    await writeFile(
      entry,
      'import { value } from "unapproved"; export const handlers = { register() { return value; } };',
    );
    for (const license of ['GPL-3.0-only', undefined]) {
      await writeFile(
        join(dependency, 'package.json'),
        JSON.stringify({ name: 'unapproved', version: '1.0.0', main: 'index.js', license }),
      );
      await writeFile(output, 'working backend');
      const result = spawnSync(
        process.execPath,
        ['packages/app-sdk-tools/build-node.mjs', entry, output],
        { encoding: 'utf8', env: { ...process.env, TMPDIR: scratchBase() } },
      );
      assert.notEqual(result.status, 0);
      assert.match(result.stderr, /npm licence review required: unapproved/);
      assert.equal(await readFile(output, 'utf8'), 'working backend');
    }
  } finally {
    await rm(directory, { recursive: true, force: true });
  }
});
