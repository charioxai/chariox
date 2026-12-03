import { test } from 'node:test';
import assert from 'node:assert/strict';
import { mkdir, mkdtemp, readFile, realpath, rm, writeFile } from 'node:fs/promises';
import { spawnSync } from 'node:child_process';
import { tmpdir } from 'node:os';
import { join } from 'node:path';

const scratchBase = () => process.env.TMPDIR || tmpdir();

test('build-node bundles a TypeScript App into standalone ESM with external chariox:* imports and preserves dependency notices', async () => {
  const directory = await mkdtemp(join(scratchBase(), 'app-node-bundler-test-'));
  try {
    const mitDep = join(directory, 'node_modules/tiny-mit');
    await mkdir(mitDep, { recursive: true });
    await writeFile(join(mitDep, 'package.json'), JSON.stringify({ name: 'tiny-mit', version: '1.2.3', main: 'index.js', license: 'MIT' }));
    await writeFile(join(mitDep, 'LICENSE'), 'MIT License — Copyright Example Tiny MIT Author\n');
    await writeFile(join(mitDep, 'index.js'), 'export const tag = "mit-ok";\n');

    const mplDep = join(directory, 'node_modules/tiny-mpl');
    await mkdir(mplDep, { recursive: true });
    await writeFile(join(mplDep, 'package.json'), JSON.stringify({ name: 'tiny-mpl', version: '2.0.0', main: 'index.js', license: 'MPL-2.0' }));
    await writeFile(join(mplDep, 'LICENSE'), 'Mozilla Public License Version 2.0\n');
    await writeFile(join(mplDep, 'index.js'), 'export const mplTag = "mpl-ok";\n');

    const entry = join(directory, 'app.ts');
    const outDir = join(directory, 'bundle/runtime');
    const output = join(outDir, 'index.mjs');
    await writeFile(
      entry,
      'import { defineApp, state } from "@chariox/app-sdk/node";\nimport { tag } from "tiny-mit";\nimport { mplTag } from "tiny-mpl";\nexport const handlers = defineApp({ tools: { async ping() { const rec = await state.get("k"); return { v: rec?.value ?? null, tag, mplTag }; } } });\nexport default handlers;\n',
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

    // Verify collected dependency notices, MPL source copy, and SDK license survived into outputDir/notices.
    const mitNotice = await readFile(join(outDir, 'notices/npm/tiny-mit-1.2.3/LICENSE'), 'utf8');
    assert.match(mitNotice, /Copyright Example Tiny MIT Author/);
    const mplNotice = await readFile(join(outDir, 'notices/npm/tiny-mpl-2.0.0/LICENSE'), 'utf8');
    assert.match(mplNotice, /Mozilla Public License Version 2\.0/);
    const mplSource = await readFile(join(outDir, 'notices/npm/tiny-mpl-2.0.0/sources/index.js'), 'utf8');
    assert.match(mplSource, /mpl-ok/);
    const inventory = JSON.parse(await readFile(join(outDir, 'notices/npm/inventory.json'), 'utf8'));
    assert.deepEqual(
      inventory.map(item => item.name).sort(),
      ['tiny-mit', 'tiny-mpl'],
    );
    const sdkLicense = await readFile(join(outDir, 'notices/chariox-sdk/LICENSE'), 'utf8');
    assert.ok(sdkLicense.length > 0);
    const buildMeta = JSON.parse(await readFile(join(outDir, 'notices/chariox-sdk/BUILD.json'), 'utf8'));
    assert.equal(buildMeta.engine, 'node');
  } finally {
    await rm(directory, { recursive: true, force: true });
  }
});

test('build-node refuses GPL and unlicensed bundled dependencies and preserves the prior bundle and notices', async () => {
  const directory = await mkdtemp(join(scratchBase(), 'app-license-test-'));
  try {
    const dependency = join(directory, 'node_modules/unapproved');
    await mkdir(dependency, { recursive: true });
    await writeFile(join(dependency, 'index.js'), 'export const value = 1;');
    const entry = join(directory, 'app.js');
    const output = join(directory, 'index.mjs');
    const existingNotice = join(directory, 'notices/keep.txt');
    await mkdir(join(directory, 'notices'), { recursive: true });
    await writeFile(existingNotice, 'prior notice');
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
      assert.equal(await readFile(existingNotice, 'utf8'), 'prior notice');
    }
  } finally {
    await rm(directory, { recursive: true, force: true });
  }
});

test('scaffold -> build-node -> pack -> validate succeeds end-to-end when chariox-app-package is built', async (t) => {
  const { existsSync } = await import('node:fs');
  const pkgBin = process.env.CHARIOX_APP_PACKAGE_BIN || 'target/debug/chariox-app-package';
  if (!existsSync(pkgBin)) {
    t.skip(`${pkgBin} not built; build chariox-app-package first`);
    return;
  }
  const directory = await realpath(await mkdtemp(join(scratchBase(), 'app-scaffold-e2e-')));
  try {
    const keysDir = join(directory, 'keys');
    await mkdir(keysDir, { mode: 0o700 });
    const key = join(keysDir, 'signing.key');
    const pub = join(directory, 'publisher.json');
    const run = (cmd, args) => {
      const res = spawnSync(cmd, args, {
        encoding: 'utf8',
        env: { ...process.env, TMPDIR: scratchBase() },
      });
      assert.equal(res.status, 0, `${cmd} ${args.join(' ')} failed:\n${res.stderr}\n${res.stdout}`);
      return res.stdout;
    };
    run(pkgBin, ['keygen', '--publisher-id', 'com.example', '--publisher-name', 'Dev', '--key-out', key, '--trust-out', pub]);
    const project = join(directory, 'hello-app');
    run(pkgBin, ['create', project, '--app-id', 'com.example.hello', '--publisher', pub, '--kernel-protocol', '500']);
    run(process.execPath, [
      'packages/app-sdk-tools/build-node.mjs',
      join(project, 'app.ts'),
      join(project, 'bundle/runtime/index.mjs'),
    ]);
    const cxapp = join(directory, 'hello.cxapp');
    run(pkgBin, [
      'pack',
      '--bundle', join(project, 'bundle'),
      '--manifest', join(project, 'app.json'),
      '--key', key,
      '--output', cxapp,
      '--kernel-protocol', '500',
    ]);
    const validated = JSON.parse(run(pkgBin, ['validate', cxapp, '--trust', pub, '--kernel-protocol', '500']));
    assert.equal(validated.ok, true);
    const manifest = JSON.parse(await readFile(join(project, 'app.json'), 'utf8'));
    assert.equal(manifest.runtime.engine, 'node');
    assert.equal(manifest.runtime.entry, 'runtime/index.mjs');
    assert.equal(manifest.brokerContract, '1.0.0');
    assert.deepEqual(manifest.requiredFeatures, ['node-v8']);
    const noticesPresent = await readFile(join(project, 'bundle/runtime/notices/chariox-sdk/BUILD.json'), 'utf8');
    assert.equal(JSON.parse(noticesPresent).engine, 'node');
  } finally {
    await rm(directory, { recursive: true, force: true });
  }
});
