import { test } from 'node:test';
import assert from 'node:assert/strict';
import { mkdir, mkdtemp, readFile, realpath, rm, writeFile } from 'node:fs/promises';
import { execFile, spawnSync } from 'node:child_process';
import { promisify } from 'node:util';

const execFileAsync = promisify(execFile);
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

    // Verify collected dependency notices, MPL source copy, and SDK license survived into <output>.notices.
    const noticesDir = `${output}.notices`;
    const mitNotice = await readFile(join(noticesDir, 'npm/tiny-mit-1.2.3/LICENSE'), 'utf8');
    assert.match(mitNotice, /Copyright Example Tiny MIT Author/);
    const mplNotice = await readFile(join(noticesDir, 'npm/tiny-mpl-2.0.0/LICENSE'), 'utf8');
    assert.match(mplNotice, /Mozilla Public License Version 2\.0/);
    const mplSource = await readFile(join(noticesDir, 'npm/tiny-mpl-2.0.0/sources/index.js'), 'utf8');
    assert.match(mplSource, /mpl-ok/);
    const inventory = JSON.parse(await readFile(join(noticesDir, 'npm/inventory.json'), 'utf8'));
    assert.deepEqual(
      inventory.map(item => item.name).sort(),
      ['tiny-mit', 'tiny-mpl'],
    );
    const sdkLicense = await readFile(join(noticesDir, 'chariox-sdk/LICENSE'), 'utf8');
    assert.ok(sdkLicense.length > 0);
    const buildMeta = JSON.parse(await readFile(join(noticesDir, 'chariox-sdk/BUILD.json'), 'utf8'));
    assert.equal(buildMeta.engine, 'node');
  } finally {
    await rm(directory, { recursive: true, force: true });
  }
});

test('build-node keeps sibling hand-maintained files intact and isolates concurrent bundle notices in one directory', async () => {
  const directory = await mkdtemp(join(scratchBase(), 'app-concurrent-notices-test-'));
  try {
    const outDir = join(directory, 'runtime');
    const sharedNotices = join(outDir, 'notices');
    await mkdir(sharedNotices, { recursive: true });
    await writeFile(join(sharedNotices, 'hand-maintained.txt'), 'owner-written notice\n');
    await writeFile(join(outDir, 'README.txt'), 'keep me\n');

    for (const [pkg, tag] of [['dep-alpha', 'alpha-ok'], ['dep-beta', 'beta-ok']]) {
      const pkgDir = join(directory, 'node_modules', pkg);
      await mkdir(pkgDir, { recursive: true });
      await writeFile(
        join(pkgDir, 'package.json'),
        JSON.stringify({ name: pkg, version: '1.0.0', main: 'index.js', license: 'MIT' }),
      );
      await writeFile(join(pkgDir, 'LICENSE'), `MIT License — ${pkg}\n`);
      await writeFile(join(pkgDir, 'index.js'), `export const tag = "${tag}";\n`);
    }

    const alphaEntry = join(directory, 'alpha.ts');
    const betaEntry = join(directory, 'beta.ts');
    await writeFile(alphaEntry, 'import { tag } from "dep-alpha"; export const handlers = { register() { return tag; } };\n');
    await writeFile(betaEntry, 'import { tag } from "dep-beta"; export const handlers = { register() { return tag; } };\n');

    const alphaOut = join(outDir, 'alpha.mjs');
    const betaOut = join(outDir, 'beta.mjs');
    const env = { ...process.env, TMPDIR: scratchBase() };
    await Promise.all([
      execFileAsync(process.execPath, ['packages/app-sdk-tools/build-node.mjs', alphaEntry, alphaOut], { env }),
      execFileAsync(process.execPath, ['packages/app-sdk-tools/build-node.mjs', betaEntry, betaOut], { env }),
    ]);

    // Rebuild alpha.mjs in place and ensure neither sibling hand-maintained files nor beta's notices are touched.
    await execFileAsync(process.execPath, ['packages/app-sdk-tools/build-node.mjs', alphaEntry, alphaOut], { env });

    assert.equal(await readFile(join(sharedNotices, 'hand-maintained.txt'), 'utf8'), 'owner-written notice\n');
    assert.equal(await readFile(join(outDir, 'README.txt'), 'utf8'), 'keep me\n');

    const alphaInv = JSON.parse(await readFile(join(`${alphaOut}.notices`, 'npm/inventory.json'), 'utf8'));
    const betaInv = JSON.parse(await readFile(join(`${betaOut}.notices`, 'npm/inventory.json'), 'utf8'));
    assert.deepEqual(alphaInv.map(item => item.name), ['dep-alpha']);
    assert.deepEqual(betaInv.map(item => item.name), ['dep-beta']);
    assert.match(await readFile(join(`${alphaOut}.notices`, 'npm/dep-alpha-1.0.0/LICENSE'), 'utf8'), /dep-alpha/);
    // Concurrent builds targeting the EXACT SAME output path serialize cleanly
    // so bundle contents and `<output>.notices/` always match one winner.
    const sharedOut = join(outDir, 'shared.mjs');
    await Promise.all([
      execFileAsync(process.execPath, ['packages/app-sdk-tools/build-node.mjs', alphaEntry, sharedOut], { env }),
      execFileAsync(process.execPath, ['packages/app-sdk-tools/build-node.mjs', betaEntry, sharedOut], { env }),
    ]);
    const sharedBundle = await readFile(sharedOut, 'utf8');
    const sharedInv = JSON.parse(await readFile(join(`${sharedOut}.notices`, 'npm/inventory.json'), 'utf8'));
    const expectedPkg = sharedBundle.includes('alpha-ok') ? 'dep-alpha' : 'dep-beta';
    assert.deepEqual(sharedInv.map(item => item.name), [expectedPkg]);
    assert.match(
      await readFile(join(`${sharedOut}.notices`, `npm/${expectedPkg}-1.0.0/LICENSE`), 'utf8'),
      new RegExp(expectedPkg),
    );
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
    const existingNotice = join(`${output}.notices`, 'keep.txt');
    await mkdir(`${output}.notices`, { recursive: true });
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
    const noticesPresent = await readFile(join(project, 'bundle/runtime/index.mjs.notices/chariox-sdk/BUILD.json'), 'utf8');
    assert.equal(JSON.parse(noticesPresent).engine, 'node');
  } finally {
    await rm(directory, { recursive: true, force: true });
  }
});
