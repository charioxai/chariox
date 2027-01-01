// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { writeAppBuilderFixture } from './lib/app-builder-fixture.mjs';
import assert from 'node:assert/strict';
import { execFileSync, spawnSync } from 'node:child_process';
import { createHash, createPrivateKey, generateKeyPairSync, sign } from 'node:crypto';
import { chmod, copyFile, lstat, mkdir, mkdtemp, readFile, realpath, rm, symlink, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { dirname, join, resolve } from 'node:path';
import { test } from 'node:test';
import { fileURLToPath } from 'node:url';

import { createMinimalLinuxElfFixture } from './lib/linux-elf-fixture.mjs';
import { AGENT_TRIGGER_GATEWAY, AGENT_TRIGGER_GATEWAY_ENTRY, SLICE_CONTEXT, SLICE_PROVISIONER, WORKFLOW_PUBLICATION_GATEWAY_ENTRY, assemble, exportSliceBuildContext, parseArgs, signBundle, verifyBundle } from './release-bundle.mjs';
import { assertRoomInKernelUpdate, kernelUpdateLimits } from './release-limits.mjs';
import { writeSliceImageFixture } from './lib/slice-image-fixture.mjs';
import { SLICE_DOCKERFILE, sliceContextRevision } from './slice-build-context.mjs';

const repository = resolve(dirname(fileURLToPath(import.meta.url)), '..');
const commit = 'a'.repeat(40);
const sha256 = bytes => createHash('sha256').update(bytes).digest('hex');
const keyHex = key => Buffer.from(key.export({ format: 'jwk' }).x, 'base64url').toString('hex');

async function put(path, contents, mode = 0o644) {
  await mkdir(dirname(path), { recursive: true });
  await writeFile(path, contents);
  await chmod(path, mode);
}

// Built executables, the repository files a bundle carries and a release key.
async function bundleInputs(root, target) {
  const executables = join(root, 'executables');
  await writeAppBuilderFixture(executables, target);
  for (const name of ['chariox', 'chariox-kernel', 'chariox-relay', 'chariox-app-package', 'chariox-app-wasm-worker', 'chariox-app-node-worker'])
    await put(join(executables, 'bin', name), target.startsWith('linux-') ? createMinimalLinuxElfFixture(target, 'executable', name) : `#!/bin/sh\necho ${name}\n`, 0o755);
  if (target.startsWith('linux-')) {
    for (const name of ['libavcodec.so.61', 'libavutil.so.59', 'libva.so.2', 'libva-drm.so.2', 'libdrm.so.2', 'COPYING.LGPLv2.1', 'COPYING.VAAPI-MIT', 'FFMPEG-NOTICE.txt'])
      await put(join(executables, 'lib/chariox/display-codecs', name), /\.so(?:\.\d+)*$/.test(name) ? createMinimalLinuxElfFixture(target, 'codec', name) : `CODEC-${name}\n`, 0o644);
  }
  const source = join(root, 'source-root');
  for (const name of ['install-browser-dependencies.sh', 'install-root.sh', 'install-user.sh', 'start-kernel.sh', 'provision-docker-admission-locks.py']) await put(join(source, 'deploy/local-linux', name), '#!/bin/sh\n', 0o755);
  for (const name of ['chariox-kernel.service', 'chariox-app-bwrap.apparmor', 'kernel-browser-chromium.lock.json', 'chariox-docker-admission-locks.service']) await put(join(source, 'deploy/local-linux', name), name);
  await mkdir(join(source, 'deploy/release-bundle'), { recursive: true });
  await copyFile(join(repository, 'deploy/release-bundle/install.sh'), join(source, 'deploy/release-bundle/install.sh'));
  await put(join(source, 'LICENSE'), 'license');
  await put(join(source, 'THIRD_PARTY_LICENSES.md'), 'third-party licences');
  await put(join(source, 'apps/kernel/base/src/local/api/types.rs'), 'pub const LOCAL_DAEMON_PROTOCOL_VERSION: u32 = 1013;\n');
  const sliceBuildContext = join(root, 'slice-build-context');
  await put(join(sliceBuildContext, 'apps/kernel/slice-linux-docker/runtime-source-roots.txt'), 'apps/kernel\n');
  await put(join(sliceBuildContext, 'apps/kernel/slice-linux-docker/provision-linux-docker-slice.sh'), '#!/bin/sh\n', 0o755);
  await put(join(sliceBuildContext, SLICE_DOCKERFILE), 'FROM scratch\nCOPY deploy/runtime-release/provider-versions.env /pins/\n');
  await put(join(sliceBuildContext, 'deploy/runtime-release/provider-versions.env'), '# public version pins\n');
  const agentTriggerGateway = join(root, 'agent-trigger-gateway');
  await put(join(agentTriggerGateway, AGENT_TRIGGER_GATEWAY_ENTRY), 'export {};\n');
  await put(join(agentTriggerGateway, WORKFLOW_PUBLICATION_GATEWAY_ENTRY), 'export {};\n');
  await put(join(agentTriggerGateway, 'agent-trigger-assets/viewer.js'), 'export {};\n');
  const releaseKey = generateKeyPairSync('ed25519').privateKey;
  const releaseKeyPath = join(root, 'bundle-release.pem');
  await put(releaseKeyPath, releaseKey.export({ type: 'pkcs8', format: 'pem' }), 0o600);
  const sliceImage = await writeSliceImageFixture(join(root, 'slice-image'), sliceBuildContext, target === 'linux-x64' ? 'amd64' : 'arm64');
  return { executables, sourceRoot: source, sliceBuildContext, sliceImage, agentTriggerGateway, releaseKeyPath, releasePublic: keyHex(releaseKey) };
}

async function fixture(context, { target = 'linux-x64', runtimeCommit = commit } = {}) {
  const root = await mkdtemp(join(await realpath(tmpdir()), 'chariox-release-bundle-'));
  context.after(() => rm(root, { recursive: true, force: true }));
  const inputs = await bundleInputs(root, target);
  const options = {
    platform: target, version: '0.2.0', sourceCommit: commit, executables: inputs.executables, sliceBuildContext: inputs.sliceBuildContext,
    sliceImage: inputs.sliceImage, agentTriggerGateway: inputs.agentTriggerGateway, releaseBase: 'https://github.com/charioxai/chariox/releases/download', sourceRoot: inputs.sourceRoot, output: join(root, 'out', `chariox-0.2.0-${target}`),
  };
  return { root, options, releaseKeyPath: inputs.releaseKeyPath, releasePublic: inputs.releasePublic };
}

test('a bundle whose source states no kernel protocol is refused', async (context) => {
  const { options } = await fixture(context);
  await rm(join(options.sourceRoot, 'apps/kernel/base/src/local/api/types.rs'));
  await assert.rejects(assemble(options), /apps\/kernel\/base\/src\/local\/api\/types\.rs/);
});

test('a bundle names the slice image of its release and refuses one it cannot use', async (context) => {
  const { root, options } = await fixture(context, { target: 'linux-arm64' });
  await assemble(options);
  const named = JSON.parse(await readFile(join(options.output, SLICE_CONTEXT, 'slice-image.json'), 'utf8'));
  assert.equal(named.archive.url, 'https://github.com/charioxai/chariox/releases/download/v0.2.0/chariox-0.2.0-slice-image-arm64.tar.gz');
  assert.equal(named.runtimeSourceRevision, await sliceContextRevision(options.sliceBuildContext));
  const refused = (change, pattern) => assert.rejects(assemble({ ...options, output: join(root, 'refused'), ...change }), pattern);
  await refused({ sliceImage: undefined }, /--slice-image is required/);
  await refused({ agentTriggerGateway: undefined }, /--agent-trigger-gateway is required/);
  await refused({ releaseBase: 'http://example.test/download' }, /--release-base must be the HTTPS URL/);
  await refused({ sliceImage: await writeSliceImageFixture(join(root, 'amd64'), options.sliceBuildContext, 'amd64') }, /is a amd64 image, this bundle needs arm64/);
  await writeFile(join(options.sliceBuildContext, 'apps/kernel/added.rs'), 'later source\n');
  await refused({}, /the slice image was built from other sources/);
});

test('a Linux bundle is assembled, signed and verified, and any change is refused', async (context) => {
  const { options, releaseKeyPath, releasePublic } = await fixture(context);
  const assembled = await assemble(options);
  const manifest = JSON.parse(await readFile(join(options.output, 'manifest.json'), 'utf8'));
  assert.equal(manifest.schema, 'chariox.release-bundle.v1');
  assert.deepEqual([manifest.version, manifest.platform, manifest.sourceCommit], ['0.2.0', 'linux-x64', commit]);
  assert.equal(manifest.kernelProtocol, 1013, 'the signed manifest states the kernel protocol the bundle installs');
  assert.equal(manifest.macosSigning, null);
  assert.equal(manifest.runtime, undefined);
  assert.ok(manifest.files.some(file => file.path === 'bin/chariox-app-wasm-worker'));
  assert.ok(manifest.files.some(file => file.path === 'bin/chariox-app-node-worker'));
  assert.ok(manifest.files.some(file => file.path === `${AGENT_TRIGGER_GATEWAY}/${AGENT_TRIGGER_GATEWAY_ENTRY}`));
  assert.ok(manifest.files.some(file => file.path === `${AGENT_TRIGGER_GATEWAY}/${WORKFLOW_PUBLICATION_GATEWAY_ENTRY}`));
  assert.ok(manifest.files.some(file => file.path === `${AGENT_TRIGGER_GATEWAY}/agent-trigger-assets/viewer.js`));
  assert.ok(manifest.files.some(file => file.path === 'lib/chariox/display-codecs/libavcodec.so.61'));
  assert.ok(manifest.files.some(file => file.path === 'lib/chariox/display-codecs/libavutil.so.59'));
  assert.ok(manifest.files.some(file => file.path === 'lib/chariox/display-codecs/libva.so.2'));
  assert.ok(manifest.files.some(file => file.path === 'lib/chariox/display-codecs/libva-drm.so.2'));
  assert.ok(manifest.files.some(file => file.path === 'lib/chariox/display-codecs/libdrm.so.2'));
  assert.ok(manifest.files.some(file => file.path === 'lib/chariox/display-codecs/COPYING.LGPLv2.1'));
  assert.ok(manifest.files.some(file => file.path === 'lib/chariox/display-codecs/COPYING.VAAPI-MIT'));
  assert.ok(manifest.files.some(file => file.path === 'lib/chariox/display-codecs/FFMPEG-NOTICE.txt'));
  assert.ok(!manifest.files.some(file => /^(runtime|libexec)\//.test(file.path)));
  const mode = path => manifest.files.find(file => file.path === path).mode;
  assert.equal(mode('share/chariox/app-builder/app-sdk-tools/node_modules/@esbuild/linux-x64/bin/esbuild'), '0755');
  assert.equal(mode('share/chariox/app-builder/app-sdk-tools/build-node.mjs'), '0644');
  assert.equal(mode('share/chariox/app-builder/app-sdk-js/src/node.js'), '0644');
  assert.equal(mode('bin/chariox-app-wasm-worker'), '0555');
  assert.equal(mode('lib/chariox/display-codecs/libavcodec.so.61'), '0644');
  assert.equal(mode('lib/chariox/display-codecs/libavutil.so.59'), '0644');
  assert.equal(mode('lib/chariox/display-codecs/libva.so.2'), '0644');
  assert.equal(mode('lib/chariox/display-codecs/libva-drm.so.2'), '0644');
  assert.equal(mode('lib/chariox/display-codecs/libdrm.so.2'), '0644');
  assert.equal(mode('lib/chariox/display-codecs/COPYING.LGPLv2.1'), '0644');
  assert.equal(mode('lib/chariox/display-codecs/COPYING.VAAPI-MIT'), '0644');
  assert.equal(mode('lib/chariox/display-codecs/FFMPEG-NOTICE.txt'), '0644');
  assert.equal(mode('bin/chariox-app-node-worker'), '0555');
  assert.equal(mode(`${AGENT_TRIGGER_GATEWAY}/${AGENT_TRIGGER_GATEWAY_ENTRY}`), '0644');
  assert.equal(mode(`${AGENT_TRIGGER_GATEWAY}/agent-trigger-assets/viewer.js`), '0644');
  assert.deepEqual(['bin/chariox', 'install.sh', 'LICENSE', 'THIRD_PARTY_LICENSES.md',
    'share/chariox/slice-build-context/apps/kernel/slice-linux-docker/provision-linux-docker-slice.sh'].map(mode),
    ['0755', '0755', '0644', '0644', '0755']);
  assert.equal(assembled.files, manifest.files.length);

  await assert.rejects(verifyBundle(options.output, releasePublic), /manifest\.sig/);
  const signed = await signBundle(options.output, releaseKeyPath);
  assert.equal(signed.publicKeyHex, releasePublic);
  assert.equal(signed.manifestSha256, sha256(await readFile(join(options.output, 'manifest.json'))));
  await assert.rejects(signBundle(options.output, releaseKeyPath), /already signed/);
  assert.equal((await verifyBundle(options.output, releasePublic)).version, '0.2.0');
  await assert.rejects(verifyBundle(options.output, keyHex(generateKeyPairSync('ed25519').privateKey)), /does not verify/);

  const kernel = join(options.output, 'bin/chariox-kernel');
  const original = await readFile(kernel);
  await writeFile(kernel, 'tampered');
  await assert.rejects(verifyBundle(options.output, releasePublic), /bin\/chariox-kernel does not match/);
  await writeFile(kernel, original);
  await writeFile(join(options.output, 'bin/extra'), 'x');
  await assert.rejects(verifyBundle(options.output, releasePublic), /bin\/extra is not in the manifest/);
  await rm(join(options.output, 'bin/extra'));
  await rm(join(options.output, 'LICENSE'));
  await assert.rejects(verifyBundle(options.output, releasePublic), /missing LICENSE/);
});

test('assembly refuses inputs that are not the release it names', async (context) => {
  const { root, options } = await fixture(context);
  const refused = async (change, pattern) => {
    await assert.rejects(assemble({ ...options, ...change }), pattern);
    await assert.rejects(readFile(join(options.output, 'manifest.json')), /ENOENT/);
  };
  await refused({ version: 'v0.2' }, /semantic version/);
  await refused({ platform: 'windows-x64' }, /--platform must be one of/);
  await refused({ macosSigningReceipt: join(root, 'receipt.json') }, /only to macOS bundles/);
  await refused({ sliceBuildContext: join(root, 'missing') }, /slice build context's .*runtime-source-roots\.txt is missing/);

  const executable = path => join(options.executables, path);
  await chmod(executable('bin/chariox-relay'), 0o644);
  await refused({}, /bin\/chariox-relay is not executable/);
  await chmod(executable('bin/chariox-relay'), 0o755);
  await writeFile(executable('bin/chariox-shell'), 'x');
  await refused({}, /does not ship: bin\/chariox-shell/);
  await rm(executable('bin/chariox-shell'));
  // A release kernel opens the worker only beside itself: a bundle without it cannot run any installed App.
  await rm(executable('bin/chariox-app-wasm-worker'));
  await refused({}, /bin\/chariox-app-wasm-worker is missing/);
  await put(executable('bin/chariox-app-wasm-worker'), createMinimalLinuxElfFixture('linux-x64', 'executable', 'chariox-app-wasm-worker'), 0o755);
  await rm(executable('bin/chariox-app-wasm-worker'));
  await symlink(executable('bin/chariox-relay'), executable('bin/chariox-app-wasm-worker'));
  await refused({}, /bin\/chariox-app-wasm-worker must be a regular file/);
  await rm(executable('bin/chariox-app-wasm-worker'));
  await put(executable('bin/chariox-app-wasm-worker'), createMinimalLinuxElfFixture('linux-x64', 'executable', 'chariox-app-wasm-worker'), 0o755);
  await rm(executable('lib/chariox/display-codecs/libavcodec.so.61'));
  await refused({}, /lib\/chariox\/display-codecs\/libavcodec\.so\.61 is missing/);
  await put(executable('lib/chariox/display-codecs/libavcodec.so.61'), createMinimalLinuxElfFixture('linux-x64', 'codec', 'libavcodec.so.61'), 0o644);
  await rm(executable('lib/chariox/display-codecs/libva.so.2'));
  await refused({}, /lib\/chariox\/display-codecs\/libva\.so\.2 is missing/);
  await put(executable('lib/chariox/display-codecs/libva.so.2'), createMinimalLinuxElfFixture('linux-x64', 'codec', 'libva.so.2'), 0o644);
  await rm(executable('lib/chariox/display-codecs/COPYING.LGPLv2.1'));
  await refused({}, /lib\/chariox\/display-codecs\/COPYING\.LGPLv2\.1 is missing/);
  await put(executable('lib/chariox/display-codecs/COPYING.LGPLv2.1'), 'CODEC-COPYING.LGPLv2.1\n', 0o644);
  await rm(executable('lib/chariox/display-codecs/COPYING.VAAPI-MIT'));
  await refused({}, /lib\/chariox\/display-codecs\/COPYING\.VAAPI-MIT is missing/);
  await put(executable('lib/chariox/display-codecs/COPYING.VAAPI-MIT'), 'CODEC-COPYING.VAAPI-MIT\n', 0o644);
  await rm(executable('lib/chariox/display-codecs/FFMPEG-NOTICE.txt'));
  await refused({}, /lib\/chariox\/display-codecs\/FFMPEG-NOTICE\.txt is missing/);
  await put(executable('lib/chariox/display-codecs/FFMPEG-NOTICE.txt'), 'CODEC-FFMPEG-NOTICE.txt\n', 0o644);

  await mkdir(options.output, { recursive: true });
  await assert.rejects(assemble(options), /already exists/);
});

test('a macOS bundle carries only executables the signing receipt codesigned and notarized', async (context) => {
  const { root, options, releaseKeyPath, releasePublic } = await fixture(context, { target: 'darwin-arm64' });
  await assert.rejects(assemble(options), /needs --macos-signing-receipt/);
  const files = [];
  for (const path of ['bin/chariox', 'bin/chariox-app-node-worker', 'bin/chariox-app-package', 'bin/chariox-app-wasm-worker', 'bin/chariox-kernel', 'bin/chariox-relay'])
    files.push({ path, role: 'executable', sha256: sha256(await readFile(join(options.executables, path))) });
  const builder = 'share/chariox/app-builder/app-sdk-tools/node_modules/@esbuild/darwin-arm64/bin/esbuild';
  files.push({ path: builder, role: 'executable', sha256: sha256(await readFile(join(options.executables, builder))) });
  const receipt = { schema: 'chariox.macos-release-signing.v1', identity: 'Developer ID Application: Example (TEAM123456)', teamId: 'TEAM123456',
    files, notarization: { submissionId: 'submission-1', status: 'Accepted' } };
  const receiptPath = join(root, 'receipt.json');
  const write = value => writeFile(receiptPath, JSON.stringify(value));

  await write({ ...receipt, notarization: { status: 'Invalid' } });
  await assert.rejects(assemble({ ...options, macosSigningReceipt: receiptPath }), /no accepted notarization/);
  await write({ ...receipt, files: files.filter(file => file.path !== 'bin/chariox') });
  await assert.rejects(assemble({ ...options, macosSigningReceipt: receiptPath }), /bin\/chariox is not in the macOS signing receipt/);
  await write({ ...receipt, files: files.map(file => file.path === 'bin/chariox-kernel' ? { ...file, sha256: 'f'.repeat(64) } : file) });
  await assert.rejects(assemble({ ...options, macosSigningReceipt: receiptPath }), /bin\/chariox-kernel differs from the codesigned/);

  await write({ ...receipt, files: files.filter(file => file.path !== builder) });
  await assert.rejects(assemble({ ...options, macosSigningReceipt: receiptPath }), /esbuild is not in the macOS signing receipt/);
  await write(receipt);
  await assemble({ ...options, macosSigningReceipt: receiptPath });
  const manifest = JSON.parse(await readFile(join(options.output, 'manifest.json'), 'utf8'));
  assert.deepEqual(manifest.macosSigning, { identity: receipt.identity, teamId: 'TEAM123456', notarySubmissionId: 'submission-1',
    receiptSha256: sha256(await readFile(receiptPath)) });
  assert.ok(!manifest.files.some(file => file.path.startsWith('deploy/') || file.path === 'install.sh' || file.path.includes('chariox-app-storage')));
  assert.equal(manifest.files.find(file => file.path === 'bin/chariox-app-wasm-worker').mode, '0555');
  assert.equal(manifest.files.find(file => file.path === 'bin/chariox-app-node-worker').mode, '0555');
  await signBundle(options.output, releaseKeyPath);
  assert.equal((await verifyBundle(options.output, releasePublic)).platform, 'darwin-arm64');
});

test('the release key must be private to the signer, and arguments are exact', async (context) => {
  const { options, releaseKeyPath } = await fixture(context);
  await assemble(options);
  await chmod(releaseKeyPath, 0o640);
  await assert.rejects(signBundle(options.output, releaseKeyPath), /no group or other permissions/);
  assert.deepEqual(parseArgs(['verify', '--bundle', 'b', '--public-key', 'k']), { command: 'verify', options: { bundle: 'b', publicKey: 'k' } });
  assert.throws(() => parseArgs(['sign', '--bundle', 'b', '--signing-key']), /--signing-key needs a value/);
  assert.throws(() => parseArgs(['sign', '--key', 'k']), /unknown argument for sign: --key/);
  assert.throws(() => parseArgs(['verify', '--bundle', 'a', '--bundle', 'b']), /given twice/);
  assert.throws(() => parseArgs(['publish']), /usage/);
});

test('the slice build context exports committed roots and every Dockerfile input', async (context) => {
  const root = await mkdtemp(join(await realpath(tmpdir()), 'chariox-slice-context-'));
  context.after(() => rm(root, { recursive: true, force: true }));
  const source = join(root, 'source');
  await put(join(source, 'apps/kernel/slice-linux-docker/runtime-source-roots.txt'), 'Cargo.toml\napps/kernel\n');
  await put(join(source, 'apps/kernel/slice-linux-docker/provision-linux-docker-slice.sh'), '#!/bin/sh\n', 0o755);
  await put(join(source, 'apps/kernel/src/lib.rs'), '// kernel\n');
  await put(join(source, 'apps/browser-session-import/chrome-cookie-batch.mjs'), 'export {}\n');
  await put(join(source, SLICE_DOCKERFILE), 'FROM scratch\nCOPY Cargo.toml /\nCOPY apps/kernel /kernel\nCOPY apps/browser-session-import /import\nADD deploy/runtime-release/provider-versions.env /pins\n');
  await put(join(source, 'deploy/runtime-release/provider-versions.env'), '# public version pins\n');
  await put(join(source, 'Cargo.toml'), '[workspace]\n');
  await put(join(source, 'docs/unrelated.md'), 'not in the context\n');
  const run = args => execFileSync('git', ['-C', source, ...args], { encoding: 'utf8' }).trim();
  run(['init', '-q']);
  run(['add', '.']);
  run(['-c', 'user.name=Fixture', '-c', 'user.email=fixture@example.invalid', 'commit', '-qm', 'fixture']);
  const head = run(['rev-parse', 'HEAD']);
  await put(join(source, 'apps/kernel/src/uncommitted.rs'), 'not committed\n');
  await writeFile(join(source, SLICE_DOCKERFILE), 'FROM scratch\nCOPY uncommitted-input /\n');

  const exported = await exportSliceBuildContext(source, head, join(root, 'context'));
  assert.equal(exported.files, 7);
  const listing = execFileSync('find', ['.', '-type', 'f'], { cwd: join(root, 'context'), encoding: 'utf8' }).trim().split('\n').sort();
  assert.deepEqual(listing, ['./Cargo.toml', './apps/browser-session-import/chrome-cookie-batch.mjs', './apps/kernel/slice-linux-docker/docker/Dockerfile',
    './apps/kernel/slice-linux-docker/provision-linux-docker-slice.sh', './apps/kernel/slice-linux-docker/runtime-source-roots.txt',
    './apps/kernel/src/lib.rs', './deploy/runtime-release/provider-versions.env']);
  const { stat: statFile } = await import('node:fs/promises');
  assert.ok((await statFile(join(root, 'context/apps/kernel/slice-linux-docker/provision-linux-docker-slice.sh'))).mode & 0o100);
  await assert.rejects(exportSliceBuildContext(source, head, join(root, 'context')), /EEXIST/);
  await assert.rejects(exportSliceBuildContext(source, 'f'.repeat(40), join(root, 'other')), /git show failed/);
});

test('the bundle and install.sh put the slice build context where a release kernel looks for it', async () => {
  // A release kernel never uses its build checkout: it looks beside its real bin/, then system-wide
  // (installed_slice_script, covered by the kernel's own tests).
  const kernel = await readFile(join(repository, 'apps/kernel/base/src/slice/local_docker.rs'), 'utf8');
  const layout = await readFile(join(repository, 'apps/kernel/base/src/release_layout.rs'), 'utf8');
  const constant = (text, name) => text.match(new RegExp(`const ${name}: &str =\\s*"([^"]+)";`))?.[1];
  assert.equal(constant(layout, 'RELEASE_BUNDLE_SLICE_BUILD_CONTEXT'), SLICE_CONTEXT);
  assert.equal(constant(kernel, 'SLICE_DOCKER_PROVISIONER'), SLICE_PROVISIONER);
  assert.match(kernel, /const SYSTEM_SLICE_BUILD_CONTEXT: &str = crate::release_layout::SYSTEM_SLICE_BUILD_CONTEXT;/);
  const installer = await readFile(join(repository, 'deploy/release-bundle/install.sh'), 'utf8');
  assert.equal(installer.match(/^context=(\S+)$/m)?.[1], constant(layout, 'SYSTEM_SLICE_BUILD_CONTEXT'));
});

// install.sh checks the bundle with python3 and OpenSSL 3 (Ed25519 raw verification), as on a Linux host.
const opensslEd25519 = process.platform === 'linux'
  && /^OpenSSL 3/.test(spawnSync('openssl', ['version'], { encoding: 'utf8' }).stdout ?? '');

test('install.sh --check accepts only the bundle signed by its release key', { skip: !opensslEd25519 && 'needs Linux with OpenSSL 3' }, async (context) => {
  const { options, releaseKeyPath, releasePublic } = await fixture(context);
  await assemble(options);
  await signBundle(options.output, releaseKeyPath);
  const check = key => spawnSync(join(options.output, 'install.sh'), ['--check', '--release-key', key], { encoding: 'utf8' });
  const accepted = check(releasePublic);
  assert.equal(accepted.status, 0, accepted.stderr);
  assert.match(accepted.stdout, /is Chariox 0\.2\.0, signed by the release key/);
  assert.match(check(keyHex(generateKeyPairSync('ed25519').privateKey)).stderr, /does not verify with the release key/);
  // The bundle ships the worker read-only (0555), so a non-root user cannot overwrite it in place.
  const worker = join(options.output, 'bin/chariox-app-wasm-worker');
  await chmod(worker, 0o755);
  await writeFile(worker, 'changed');
  await chmod(worker, 0o555);
  assert.match(check(releasePublic).stderr, /bin\/chariox-app-wasm-worker does not match the signed manifest/);
  assert.match(execFileSync(join(options.output, 'install.sh'), ['--help'], { encoding: 'utf8' }), /usage: sudo \.\/install\.sh/);
});

// MP-07 / MP-08 / MP-10 / MP-11: resolve inputs from the exported artifact,
// rather than trusting the exporter's source-root allowlist.
test('the committed slice Dockerfile resolves every COPY and ADD source in the exported distribution context', async (context) => {
  const root = await mkdtemp(join(await realpath(tmpdir()), 'chariox-release-context-preflight-'));
  context.after(() => rm(root, { recursive: true, force: true }));
  const sourceCommit = process.env.CHARIOX_TEST_SOURCE_COMMIT
    ?? execFileSync('git', ['-C', repository, 'rev-parse', 'HEAD'], { encoding: 'utf8' }).trim();
  const output = join(root, 'context');
  await exportSliceBuildContext(repository, sourceCommit, output);
  const dockerfile = await readFile(join(output, 'apps/kernel/slice-linux-docker/docker/Dockerfile'), 'utf8');
  const missing = [];
  for (const line of dockerfile.replace(/\\\r?\n\s*/g, ' ').split(/\r?\n/)) {
    if (!/^\s*(COPY|ADD)\s/i.test(line) || /--from(?:=|\s)/.test(line)) continue;
    const args = line.trim().split(/\s+/).slice(1).filter(arg => !arg.startsWith('--'));
    for (const source of args.slice(0, -1)) {
      if (!await lstat(join(output, source)).then(() => true, () => false)) missing.push(source);
    }
  }
  assert.deepEqual(missing, [], 'packaged distribution context must resolve every local Dockerfile input');
  const pinPath = 'deploy/runtime-release/provider-versions.env';
  const committedPin = execFileSync('git', ['-C', repository, 'show', `${sourceCommit}:${pinPath}`]);
  assert.equal(sha256(await readFile(join(output, pinPath))), sha256(committedPin));
});

test('assembly and signing reject an incomplete context even when its manifest checksums agree', async (context) => {
  const { options, releaseKeyPath, releasePublic } = await fixture(context);
  const pinPath = 'deploy/runtime-release/provider-versions.env';
  const input = join(options.sliceBuildContext, pinPath);
  const pin = await readFile(input);
  await rm(input);
  await assert.rejects(assemble(options), /missing Dockerfile input deploy\/runtime-release\/provider-versions\.env/);
  await assert.rejects(lstat(options.output), /ENOENT/);
  await put(input, pin);
  await assemble(options);
  // Model the r3 defect: a consistent manifest that never listed the dependency.
  await rm(join(options.output, SLICE_CONTEXT, pinPath));
  const manifestPath = join(options.output, 'manifest.json');
  const manifest = JSON.parse(await readFile(manifestPath, 'utf8'));
  manifest.files = manifest.files.filter(file => file.path !== `${SLICE_CONTEXT}/${pinPath}`);
  await writeFile(manifestPath, JSON.stringify(manifest));
  await assert.rejects(signBundle(options.output, releaseKeyPath), /missing Dockerfile input/);
  // A previously signed, incomplete artifact must also fail verification.
  const key = createPrivateKey(await readFile(releaseKeyPath));
  await writeFile(join(options.output, 'manifest.sig'), sign(null, await readFile(manifestPath), key).toString('hex'));
  await assert.rejects(verifyBundle(options.output, releasePublic), /missing Dockerfile input/);
});

test('MP-07 generic Setup is included in the signed distribution inventory when built', async context => {
  const { options, releaseKeyPath, releasePublic } = await fixture(context);
  await put(join(options.executables, 'bin/chariox-setup'), createMinimalLinuxElfFixture('linux-x64', 'executable', 'generic-setup'), 0o755);
  await assemble(options);
  await signBundle(options.output, releaseKeyPath);
  await verifyBundle(options.output, releasePublic);
  const manifest = JSON.parse(await readFile(join(options.output, 'manifest.json')));
  assert.ok(manifest.files.some(entry => entry.path === 'bin/chariox-setup'));
  await put(join(options.output, 'bin/chariox-setup'), '#!/bin/sh\necho modified\n', 0o755);
  await assert.rejects(verifyBundle(options.output, releasePublic), /does not match/);
});

test('built-in App archives and publisher pins are included in share/chariox/apps and signed', async context => {
  const { options, releaseKeyPath, releasePublic } = await fixture(context);
  const appsDir = join(options.output, '..', 'builtin-apps');
  await put(join(appsDir, 'com.chariox.mail.chariox-app'), 'signed-archive-bytes');
  await assert.rejects(assemble({ ...options, builtinAppsDir: appsDir }), /missing com\.chariox\.mail\.publisher\.json/);
  await put(join(appsDir, 'com.chariox.mail.publisher.json'), '{"publisher_id":"com.chariox"}\n');
  await put(join(appsDir, 'com.chariox.camera.chariox-app'), 'signed-camera-archive-bytes');
  await put(join(appsDir, 'com.chariox.camera.publisher.json'), '{"publisher_id":"com.chariox"}\n');
  await assemble({ ...options, builtinAppsDir: appsDir });
  await signBundle(options.output, releaseKeyPath);
  await verifyBundle(options.output, releasePublic);
  const manifest = JSON.parse(await readFile(join(options.output, 'manifest.json')));
  assert.ok(manifest.files.some(entry => entry.path === 'share/chariox/apps/com.chariox.mail.chariox-app'));
  assert.ok(manifest.files.some(entry => entry.path === 'share/chariox/apps/com.chariox.mail.publisher.json'));
  assert.ok(manifest.files.some(entry => entry.path === 'share/chariox/apps/com.chariox.camera.chariox-app'));
  assert.ok(manifest.files.some(entry => entry.path === 'share/chariox/apps/com.chariox.camera.publisher.json'));
});

test('release-bundle workflow isolates package installs and esbuild from release signing keys', async () => {
  const workflow = await readFile(join(repository, '.github/workflows/release-bundle.yml'), 'utf8');
  const steps = workflow.split(/\n\s+- name: /);
  for (const step of steps) {
    const hasSecret = /secrets\.CHARIOX_RELEASE_KEY|secrets\.CHARIOX_BUILTIN_APP_KEY/.test(step);
    const runsThirdPartyInstall = /pnpm install|npm --prefix apps\/mail ci|--bundle-only|stage-app-sdk-tools/.test(step);
    assert.equal(hasSecret && runsThirdPartyInstall, false, 'signing secrets must never share a step with package installs or esbuild');
  }
  assert.equal((workflow.match(/stage-app-sdk-tools\.mjs --output "\$RUNNER_TEMP\/executables\/share\/chariox\/app-builder"/g) || []).length, 3);
  assert.ok(workflow.lastIndexOf('stage-app-sdk-tools.mjs') < workflow.indexOf('node scripts/sign-macos-release.mjs'));
  assert.match(workflow, /--ignore-scripts/);
  assert.match(workflow, /--from-stage "\$RUNNER_TEMP\/mail-bundle"/);
  assert.match(workflow, /--from-stage "\$RUNNER_TEMP\/camera-bundle"/);
  assert.equal((workflow.match(/pack-builtin-camera\.mjs --bundle-only/g) || []).length, 3);
  assert.equal((workflow.match(/build-agent-trigger-gateway\.mjs --output/g) || []).length, 3);
  assert.equal((workflow.match(/--agent-trigger-gateway "\$RUNNER_TEMP\/agent-trigger-gateway"/g) || []).length, 3);
  assert.equal((workflow.match(/pack-builtin-camera\.mjs \\\n\s+--from-stage/g) || []).length, 3);
  assert.doesNotMatch(workflow, /--ephemeral-dev-key/);
  assert.match(workflow, /platform:\s*linux-arm64/);
  assert.match(workflow, /bundle-linux-arm64/);
});

test('a Linux arm64 bundle is assembled, signed and verified with its display codecs (row 1348), and install.sh --check accepts it', async context => {
  const { options, releaseKeyPath, releasePublic } = await fixture(context, { target: 'linux-arm64' });
  await put(join(options.executables, 'bin/chariox-setup'), createMinimalLinuxElfFixture('linux-arm64', 'executable', 'setup-arm64'), 0o755);
  await assemble(options);
  await signBundle(options.output, releaseKeyPath);
  const receipt = await verifyBundle(options.output, releasePublic);
  assert.equal(receipt.platform, 'linux-arm64');
  const manifest = JSON.parse(await readFile(join(options.output, 'manifest.json'), 'utf8'));
  assert.equal(manifest.platform, 'linux-arm64');
  assert.ok(manifest.files.some(entry => entry.path === 'install.sh'));
  assert.ok(manifest.files.some(entry => entry.path === 'bin/chariox-setup'));
  for (const name of ['libavcodec.so.61', 'libavutil.so.59', 'COPYING.LGPLv2.1', 'FFMPEG-NOTICE.txt']) assert.ok(manifest.files.some(entry => entry.path === `lib/chariox/display-codecs/${name}`), name);
  const check = spawnSync(join(options.output, 'install.sh'), ['--check', '--release-key', releasePublic], { encoding: 'utf8' });
  assert.equal(check.status, 0, check.stderr);
  assert.match(check.stdout, /signed by the release key/);
});

test('row 87: assembled Linux bundle ships every deploy/local-linux file and passes staged install-root --dry-run and throwaway install-user checks', { skip: !opensslEd25519 && 'needs Linux with OpenSSL 3' }, async context => {
  const { root, options, releaseKeyPath, releasePublic } = await fixture(context);
  // Refuse assembly if a file install-root.sh depends on is missing from deploy/local-linux.
  const missingLock = join(options.sourceRoot, 'deploy/local-linux/kernel-browser-chromium.lock.json');
  await rm(missingLock);
  await assert.rejects(assemble(options), /deploy\/local-linux\/kernel-browser-chromium\.lock\.json/);

  // Replace the stub deploy/local-linux with the real repository directory so the assembled bundle
  // runs the exact shipped scripts and auxiliary files.
  const localDest = join(options.sourceRoot, 'deploy/local-linux');
  await rm(localDest, { recursive: true, force: true });
  await mkdir(localDest, { recursive: true });
  const realLocal = join(repository, 'deploy/local-linux');
  const { readdir, stat } = await import('node:fs/promises');
  const expectedLocalFiles = (await readdir(realLocal)).sort();
  for (const entry of expectedLocalFiles) {
    const src = join(realLocal, entry);
    const dst = join(localDest, entry);
    await copyFile(src, dst);
    await chmod(dst, (await stat(src)).mode & 0o777);
  }

  await assemble(options);
  await signBundle(options.output, releaseKeyPath);
  await verifyBundle(options.output, releasePublic);
  const manifest = JSON.parse(await readFile(join(options.output, 'manifest.json'), 'utf8'));
  for (const entry of expectedLocalFiles) {
    assert.ok(
      manifest.files.some(file => file.path === `deploy/local-linux/${entry}`),
      `assembled bundle manifest must include deploy/local-linux/${entry}`,
    );
  }
  const checked = spawnSync(join(options.output, 'install.sh'), ['--check', '--release-key', releasePublic], { encoding: 'utf8' });
  assert.equal(checked.status, 0, checked.stderr);

  // 1. Run assembled bundle's install-root.sh --dry-run against a staged fake root.
  const stageRoot = join(root, 'staged-root');
  const rootStubs = join(root, 'root-stubs');
  for (const dir of [
    rootStubs,
    join(stageRoot, 'sys/module/apparmor/parameters'),
    join(stageRoot, 'sys/kernel/security/apparmor'),
    join(stageRoot, 'proc/sys/kernel'),
    join(stageRoot, 'var/lib/systemd/linger'),
  ]) {
    await mkdir(dir, { recursive: true });
  }
  await writeFile(join(stageRoot, 'sys/module/apparmor/parameters/enabled'), 'Y\n');
  await writeFile(join(stageRoot, 'proc/sys/kernel/apparmor_restrict_unprivileged_userns'), '1\n');
  await writeFile(join(stageRoot, 'sys/kernel/security/apparmor/profiles'), '');
  await put(join(rootStubs, 'id'), '#!/bin/sh\ncase "$*" in -u) echo 0 ;; "-u alice") echo 1000 ;; "-g alice") echo 1000 ;; *) exit 1 ;; esac\n', 0o755);
  await put(join(rootStubs, 'getent'), '#!/bin/sh\necho "alice:x:1000:1000::/home/alice:/bin/bash"\n', 0o755);
  await put(join(rootStubs, 'apparmor_parser'), '#!/bin/sh\nexit 0\n', 0o755);
  await put(join(rootStubs, 'loginctl'), '#!/bin/sh\nexit 0\n', 0o755);
  const rootDryRun = spawnSync(
    'bash',
    [join(options.output, 'deploy/local-linux/install-root.sh'), 'install', '--user', 'alice', '--dry-run'],
    {
      encoding: 'utf8',
      env: {
        ...process.env,
        PATH: `${rootStubs}:${process.env.PATH}`,
        CHARIOX_LOCAL_INSTALL_ROOT: stageRoot,
        CHARIOX_LOCAL_INSTALL_ARCH: 'x86_64',
      },
    },
  );
  assert.equal(rootDryRun.status, 0, `${rootDryRun.stdout}\n${rootDryRun.stderr}`);
  const rootDryRunOut = `${rootDryRun.stdout}\n${rootDryRun.stderr}`;
  assert.match(rootDryRunOut, /would install the pinned kernel Chromium/);
  assert.match(rootDryRunOut, /would provision host-wide Docker admission locks/);
  assert.match(rootDryRunOut, /would enable lingering for alice/);
  assert.match(rootDryRunOut, /done: alice can run install-user\.sh without root/);

  // 2. Run assembled bundle's install-user.sh in a throwaway non-root user home.
  const userHome = join(root, 'user-home');
  const userStubs = join(root, 'user-stubs');
  const userRunDir = join(root, 'user-run');
  for (const dir of [userHome, userStubs, userRunDir]) await mkdir(dir, { recursive: true });
  const stubUid = process.getuid() || 1000;
  await put(join(userStubs, 'id'), `#!/bin/sh\ncase "$1" in -u) echo ${stubUid} ;; -un) echo alice ;; esac\n`, 0o755);
  await put(join(userStubs, 'python3'), '#!/bin/sh\nexit 0\n', 0o755);
  await put(join(userStubs, 'node'), '#!/bin/sh\ncase "$1" in --version|-v) echo v24.11.0 ;; esac\n', 0o755);
  await put(join(userStubs, 'systemctl'), `#!/bin/sh
case "$*" in
  *is-active*|*is-enabled*) [ -e "${root}/service-active" ] || exit 1 ;;
  *"start chariox-kernel.service"*|*"restart chariox-kernel.service"*) touch "${root}/service-active" ;;
  *"show --property MainPID"*) echo 0 ;;
  *"show --property ActiveState"*) if [ -e "${root}/service-active" ]; then echo active; else echo inactive; fi ;;
esac
exit 0
`, 0o755);
  await put(join(userStubs, 'systemd-run'), '#!/bin/sh\nwhile [ "$#" -gt 0 ]; do case "$1" in -p|--property) shift 2 ;; -*) shift ;; *) break ;; esac; done\nexec env -i HOME="$HOME" PATH="$PATH" "$@"\n', 0o755);
  const runUserInstall = () => spawnSync(
    'bash',
    [join(options.output, 'deploy/local-linux/install-user.sh'), 'install', '--kernel', join(options.output, 'bin/chariox-kernel')],
    {
      encoding: 'utf8',
      env: {
        PATH: `${userStubs}:${process.env.PATH}`,
        HOME: userHome,
        XDG_RUNTIME_DIR: userRunDir,
      },
    },
  );
  const userInstall = runUserInstall();
  assert.equal(userInstall.status, 0, `${userInstall.stdout}\n${userInstall.stderr}`);
  assert.equal((await stat(join(userHome, '.local/bin/chariox-kernel'))).mode & 0o777, 0o755);
  assert.equal((await stat(join(userHome, '.local/bin/chariox'))).mode & 0o777, 0o755);
  assert.equal((await stat(join(userHome, '.local/bin/chariox-app-wasm-worker'))).mode & 0o777, 0o555);
  assert.equal((await stat(join(userHome, '.local/bin/chariox-app-node-worker'))).mode & 0o777, 0o555);
  assert.equal((await stat(join(userHome, '.local/lib/chariox/start-kernel.sh'))).mode & 0o777, 0o755);
  assert.ok(await stat(join(userHome, '.config/systemd/user/chariox-kernel.service')));
  assert.ok(await stat(join(userHome, '.local/lib/chariox/display-codecs/libavcodec.so.61')));
  const current = join(userHome, '.local/lib/chariox/current');
  const first = await realpath(current);
  const builder = 'share/chariox/app-builder';
  const native = join(builder, 'app-sdk-tools/node_modules/@esbuild/linux-x64/bin/esbuild');
  const source = join(builder, 'app-sdk-js/src/node.js');
  assert.equal((await stat(join(first, native))).mode & 0o777, 0o755);
  assert.deepEqual(await readFile(join(first, source)), await readFile(join(options.output, source)));
  assert.equal(runUserInstall().status, 0);
  assert.equal(await realpath(current), first);

  // Update a stopped installation. The systemctl fixture has no running kernel to reload.
  await rm(join(root, 'service-active'));
  await writeFile(join(options.output, source), 'updated SDK');
  const update = runUserInstall();
  assert.equal(update.status, 0, update.stderr);
  assert.ok(await stat(join(root, 'service-active')));
  assert.notEqual(await realpath(current), first);
  assert.equal(await readFile(join(current, source), 'utf8'), 'updated SDK');
  await rm(join(options.output, native));
  const incomplete = runUserInstall();
  assert.notEqual(incomplete.status, 0);
  assert.match(incomplete.stderr, /incomplete App builder/);
});

test('Row 2306: a bundle with this repository\'s real slice build context has room in the Update button\'s limits', async (context) => {
  const { root, options } = await fixture(context);
  options.sliceBuildContext = join(root, 'real-slice-build-context');
  await exportSliceBuildContext(repository, execFileSync('git', ['-C', repository, 'rev-parse', 'HEAD'], { encoding: 'utf8' }).trim(), options.sliceBuildContext);
  options.sliceImage = await writeSliceImageFixture(join(root, 'real-slice-image'), options.sliceBuildContext);
  const { files } = await assemble(options);
  const manifestBytes = (await lstat(join(options.output, 'manifest.json'))).size;
  assert.ok(files > 5_700 && manifestBytes > 1_400_000, `the shape of a release: ${files} files, ${manifestBytes} bytes of manifest`);
});

test('Row 2306: a bundle that passes half of an Update button limit is refused and leaves nothing behind', async (context) => {
  const limits = await kernelUpdateLimits();
  assert.deepEqual(Object.keys(limits), ['manifestBytes', 'archiveBytes', 'unpackedBytes', 'files']);
  for (const [key, limit] of Object.entries(limits)) {
    await assertRoomInKernelUpdate({ [key]: limit / 2 });
    await assert.rejects(assertRoomInKernelUpdate({ [key]: limit / 2 + 1 }), new RegExp(`${key} ${limit / 2 + 1}, more than half`));
  }
  const { options } = await fixture(context);
  const directory = join(options.sliceBuildContext, 'many');
  await mkdir(directory);
  for (let index = 0; index <= limits.files / 2; index += 500)
    await Promise.all(Array.from({ length: 500 }, (_, step) => writeFile(join(directory, String(index + step)), '')));
  await assert.rejects(assemble(options), /files 25\d\d\d, more than half .*Update button/);
  await assert.rejects(lstat(options.output), /ENOENT/);
});
