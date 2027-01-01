#!/usr/bin/env node
// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Assembles, signs and verifies one versioned Chariox release bundle per platform
// (docs/CHARIOX_DISTRIBUTION_PLAN.md). It runs on the CI builder and never runs
// the artifacts.
//
//   release-bundle.mjs slice-context --source-root DIR --source-commit SHA --output DIR
//   release-bundle.mjs assemble --platform linux-x64|linux-arm64|darwin-arm64 --version V
//       --source-commit SHA --executables DIR
//       --slice-build-context DIR --slice-image DIR --release-base URL
//       [--macos-signing-receipt FILE] [--source-root DIR]
//       --output DIR
//   release-bundle.mjs sign --bundle DIR --signing-key PEM
//   release-bundle.mjs verify --bundle DIR --public-key HEX
//
// `slice-context` exports, from the source commit, the slice build context a
// release kernel runs its slice provisioner from: the provisioner's
// runtime-source-roots.txt roots (which it fingerprints and builds the slice
// image from) and every local Dockerfile input, in the repository layout.
// `--slice-image` is the output of slice-image-archive.mjs export for that context: the
// bundle names the archive by URL, size and SHA-256, and the release has it beside the bundle.
// `assemble` copies already built (and, on macOS, already codesigned and
// notarized) artifacts into the bundle layout and writes manifest.json: the
// version, platform, source commit, and every file's size, mode and SHA-256. `sign` signs the exact
// manifest bytes with the release key (Ed25519, hex in manifest.sig). `verify`
// checks that signature against a key from the release authority, then every
// file's size and SHA-256, refuses any file the manifest does not name, and
// verifies the WASM App worker like every other release binary.
import { spawnSync } from 'node:child_process';
import { createPrivateKey, createPublicKey, sign as signBytes, verify as verifyBytes } from 'node:crypto';
import { chmod, copyFile, lstat, mkdir, readFile, readdir, rm, stat, writeFile } from 'node:fs/promises';
import { dirname, join, relative, resolve } from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';

import { relativeFile, sha256, stableJson } from './release-files.mjs';
import { assertRoomInKernelUpdate } from './release-limits.mjs';
import { appBuilderFiles } from './lib/app-builder-files.mjs';
import { assertLinuxElfPortability } from './lib/linux-elf-portability.mjs';
import { SLICE_DOCKERFILE, SLICE_ROOTS, sliceContextRevision, sliceDockerfileInputs, sliceInputRoot, validateSliceBuildContext } from './slice-build-context.mjs';
import { DESCRIPTOR, releaseArchive, validateSliceImage } from './slice-image-archive.mjs';

export const SCHEMA = 'chariox.release-bundle.v1';
const MACOS_RECEIPT_SCHEMA = 'chariox.macos-release-signing.v1';
// Release kernels look for this beside their bin/ (apps/kernel/base/src/slice/local_docker.rs).
export const SLICE_CONTEXT = 'share/chariox/slice-build-context';
// Signed built-in v2 Apps (e.g. com.chariox.mail) scanned by apps/kernel/state/src/runtime/builtin_apps.rs.
export const BUILTIN_APPS = 'share/chariox/apps';
// Ready-built local HTTP trigger gateway run by apps/kernel/state/src/runtime/state/agent_trigger_gateway.rs.
export const AGENT_TRIGGER_GATEWAY = 'share/chariox/agent-trigger-gateway';
export const AGENT_TRIGGER_GATEWAY_ENTRY = 'agent-trigger-main.mjs';
export const WORKFLOW_PUBLICATION_GATEWAY_ENTRY = 'workflow-publication-main.mjs';
export const SLICE_PROVISIONER = 'apps/kernel/slice-linux-docker/provision-linux-docker-slice.sh';
// Preserve the complete browser-import helper tree shipped by earlier releases.
const SLICE_SUPPORT_ROOTS = ['apps/browser-session-import'];
const repositoryRoot = resolve(dirname(fileURLToPath(import.meta.url)), '..');

// A release kernel opens its App workers only beside itself (WasmRuntime::beside_kernel, NodeRuntime::beside_kernel).
const rustBinaries = ['chariox-kernel', 'chariox-relay', 'chariox-app-package', 'chariox-app-wasm-worker', 'chariox-app-node-worker'];
const linuxDisplayCodecs = [
  'chariox/display-codecs/libavcodec.so.61',
  'chariox/display-codecs/libavutil.so.59',
  'chariox/display-codecs/libva.so.2',
  'chariox/display-codecs/libva-drm.so.2',
  'chariox/display-codecs/libdrm.so.2',
  'chariox/display-codecs/COPYING.LGPLv2.1',
  'chariox/display-codecs/COPYING.VAAPI-MIT',
  'chariox/display-codecs/FFMPEG-NOTICE.txt',
];
export const PLATFORMS = {
  'linux-x64': {
    sliceArchitecture: 'amd64',
    bin: ['chariox', ...rustBinaries],
    libexec: [],
    lib: linuxDisplayCodecs,
    linuxInstaller: true,
  },
  'linux-arm64': {
    sliceArchitecture: 'arm64',
    bin: ['chariox', ...rustBinaries],
    libexec: [],
    lib: linuxDisplayCodecs,
    linuxInstaller: true,
  },
  'darwin-arm64': {
    sliceArchitecture: 'arm64',
    bin: ['chariox', ...rustBinaries],
    libexec: [],
    lib: [],
    linuxInstaller: false,
  },
};

const fail = message => { throw new Error(message); };
const hex = (value, length, name) => (typeof value === 'string' && new RegExp(`^[0-9a-f]{${length}}$`).test(value))
  ? value : fail(`${name} must be ${length} lowercase hexadecimal characters`);

export function publicKeyFromHex(value) {
  hex(value, 64, 'the public key');
  return createPublicKey({ format: 'jwk', key: { kty: 'OKP', crv: 'Ed25519', x: Buffer.from(value, 'hex').toString('base64url') } });
}

function publicKeyHex(key) {
  return Buffer.from(createPublicKey(key).export({ format: 'jwk' }).x, 'base64url').toString('hex');
}

function verifySignature(bytes, signature, keyHex, what) {
  const text = signature.toString('utf8');
  if (!/^[0-9a-f]{128}$/.test(text)) fail(`${what} signature must be 128 lowercase hexadecimal characters`);
  if (!verifyBytes(null, bytes, publicKeyFromHex(keyHex), Buffer.from(text, 'hex'))) fail(`${what} signature does not verify with key ${keyHex}`);
}

// Every regular file below root, as sorted relative paths. Links and special files are refused.
async function files(root) {
  const found = [];
  async function walk(directory) {
    for (const name of (await readdir(directory)).sort()) {
      const path = join(directory, name);
      const metadata = await lstat(path);
      const relativePath = relative(root, path).split('\\').join('/');
      if (metadata.isDirectory()) await walk(path);
      else if (metadata.isFile()) found.push(relativeFile(relativePath));
      else fail(`${relativePath} is a link or special file`);
    }
  }
  await walk(root);
  return found;
}

async function regularFile(path, what) {
  const metadata = await lstat(path).catch(() => fail(`${what} is missing: ${path}`));
  if (!metadata.isFile()) fail(`${what} must be a regular file, not a link: ${path}`);
  return metadata;
}


function git(sourceRoot, args, maxBuffer = 1 << 20) {
  const result = spawnSync('git', ['-C', sourceRoot, ...args], { maxBuffer, env: {
    PATH: process.env.PATH ?? '/usr/bin:/bin', HOME: '/nonexistent', GIT_CONFIG_NOSYSTEM: '1', GIT_CONFIG_GLOBAL: '/dev/null', LC_ALL: 'C' } });
  if (result.status !== 0) fail(`git ${args[0]} failed: ${result.stderr?.toString().trim() || result.error?.message}`);
  return result.stdout;
}

/** Exports the slice build context of `commit` from the Git repository `sourceRoot`. */
export async function exportSliceBuildContext(sourceRoot, commit, output) {
  hex(commit, 40, '--source-commit');
  const target = resolve(output ?? fail('--output is required'));
  const roots = git(resolve(sourceRoot), ['show', `${commit}:${SLICE_ROOTS}`]).toString('utf8').split('\n').filter(Boolean);
  if (!roots.length || roots.some(root => !/^[A-Za-z0-9._-]+(?:\/[A-Za-z0-9._-]+)*$/.test(root) || root.split('/').includes('..')))
    fail(`${SLICE_ROOTS} lists an invalid root`);
  const dockerfile = git(resolve(sourceRoot), ['show', `${commit}:${SLICE_DOCKERFILE}`]).toString('utf8');
  const sources = [...new Set([SLICE_ROOTS, SLICE_DOCKERFILE, ...roots, ...SLICE_SUPPORT_ROOTS,
    ...sliceDockerfileInputs(dockerfile).map(sliceInputRoot)])];
  const archive = git(resolve(sourceRoot), ['archive', '--format=tar', commit, '--', ...sources], 512 << 20);
  await mkdir(target, { mode: 0o755 });
  const unpacked = spawnSync('tar', ['-x', '-f', '-', '-C', target], { input: archive, maxBuffer: 1 << 20 });
  if (unpacked.status !== 0) {
    await rm(target, { recursive: true, force: true });
    fail(`the slice build context did not unpack: ${unpacked.stderr?.toString().trim()}`);
  }
  try {
    await validateSliceBuildContext(target);
    return { output: target, sourceCommit: commit, files: (await files(target)).length };
  } catch (error) {
    await rm(target, { recursive: true, force: true });
    throw error;
  }
}

/** Checks #678's signing receipt covers every executable with the bytes being bundled. */
function verifyMacosReceipt(receipt, digests) {
  if (receipt?.schema !== MACOS_RECEIPT_SCHEMA) fail(`the macOS signing receipt must have schema ${MACOS_RECEIPT_SCHEMA}`);
  if (typeof receipt.identity !== 'string' || !receipt.identity.startsWith('Developer ID Application: '))
    fail('the macOS signing receipt must name a Developer ID Application identity');
  if (receipt.notarization?.status !== 'Accepted') fail('the macOS signing receipt has no accepted notarization');
  const signed = new Map((receipt.files ?? []).map(file => [file.path, file]));
  for (const [path, digest] of digests) {
    const file = signed.get(path) ?? fail(`${path} is not in the macOS signing receipt`);
    if (file.role === 'data') fail(`${path} was not codesigned`);
    if (file.sha256 !== digest) fail(`${path} differs from the codesigned and notarized bytes`);
  }
  return { identity: receipt.identity, teamId: receipt.teamId, notarySubmissionId: receipt.notarization.submissionId };
}

function modeOf(path, sourceMode) {
  // Setup preserves signed modes; user-owned App workers must be immutable
  // to the kernel user before WasmRuntime::open / NodeRuntime::open will execute them.
  if (path === 'bin/chariox-app-wasm-worker' || path === 'bin/chariox-app-node-worker') return 0o555;
  if (path.startsWith('bin/') || path.startsWith('libexec/') || path === 'install.sh') return 0o755;
  if (path.startsWith('lib/') || path.startsWith(`${AGENT_TRIGGER_GATEWAY}/`)) return 0o644;
  return sourceMode & 0o111 ? 0o755 : 0o644;
}

async function place(source, output, path) {
  const target = join(output, path);
  await mkdir(dirname(target), { recursive: true, mode: 0o755 });
  await copyFile(source, target);
  await chmod(target, modeOf(path, (await stat(source)).mode));
}

async function writeManifest(output, header) {
  const entries = [];
  for (const path of await files(output)) {
    const bytes = await readFile(join(output, path));
    entries.push({ path, size: bytes.length, sha256: sha256(bytes), mode: ((await stat(join(output, path))).mode & 0o777).toString(8).padStart(4, '0') });
  }
  const manifest = { schema: SCHEMA, ...header, files: entries };
  await writeFile(join(output, 'manifest.json'), `${JSON.stringify(JSON.parse(stableJson(manifest)), null, 2)}\n`, { mode: 0o644 });
  return manifest;
}

/** The descriptor a bundle ships for `sliceImage`: the archive is a file of the same release, built from the bundle's own slice sources. */
async function releasedSliceImage(sliceImage, sliceContext, architecture, version, releaseBase) {
  if (!/^(?:https:\/\/|http:\/\/127\.0\.0\.1[:/])[^\s?#]+[^\s?#/]$/.test(releaseBase ?? '')) fail('--release-base must be the HTTPS URL that has the release as v<version>/');
  const descriptor = await validateSliceImage(resolve(sliceImage ?? fail('--slice-image is required')), architecture);
  const revision = await sliceContextRevision(sliceContext);
  if (descriptor.runtimeSourceRevision !== revision)
    fail(`the slice image was built from other sources (${descriptor.runtimeSourceRevision}) than the slice build context (${revision}); build it from this context`);
  return { ...descriptor, archive: { ...descriptor.archive, url: `${releaseBase}/v${version}/${releaseArchive(version, architecture)}` } };
}

/** The kernel protocol this source builds. The signed manifest states it, so a deploy can refuse an installer older than the web needs. */
async function kernelProtocolOf(sourceRoot) {
  const source = await readFile(join(sourceRoot, 'apps/kernel/base/src/local/api/types.rs'), 'utf8').catch(() => fail('the source root has no apps/kernel/base/src/local/api/types.rs'));
  const match = /^pub const LOCAL_DAEMON_PROTOCOL_VERSION: u32 = (\d+);$/m.exec(source) ?? fail('the kernel source does not state LOCAL_DAEMON_PROTOCOL_VERSION');
  return Number(match[1]);
}

export async function assemble(options) {
  const platform = PLATFORMS[options.platform] ?? fail(`--platform must be one of ${Object.keys(PLATFORMS).join(', ')}`);
  if (!/^\d+\.\d+\.\d+(?:-[0-9A-Za-z.-]+)?$/.test(options.version ?? '')) fail('--version must be a semantic version');
  hex(options.sourceCommit, 40, '--source-commit');
  const output = resolve(options.output ?? fail('--output is required'));
  if (await lstat(output).then(() => true, () => false)) fail(`${output} already exists`);
  const sourceRoot = resolve(options.sourceRoot ?? repositoryRoot);

  // --executables has the bundle's bin/, libexec/ and lib/ layout, the layout the macOS
  // signing tool keeps, so its receipt names the same paths.
  const executables = resolve(options.executables ?? fail('--executables is required'));
  const setup = await lstat(join(executables, "bin/chariox-setup")).then(() => ["bin/chariox-setup"], error => error.code === "ENOENT" ? [] : Promise.reject(error));
  // The target runner staged the builder before signing. Keep its native binary
  // under the same architecture and signing checks as the kernel.
  const builder = appBuilderFiles(options.platform);
  const builderRoot = 'share/chariox/app-builder';
  const builderData = builder.data.map(name => [join(executables, builderRoot, name), `${builderRoot}/${name}`]);
  const executableInputs = [`${builderRoot}/${builder.executable}`, ...platform.bin.map(name => `bin/${name}`), ...setup, ...platform.libexec.map(name => `libexec/${name}`)]
    .map(path => [join(executables, path), path]);
  const libraryInputs = platform.lib.map(name => `lib/${name}`).map(path => [join(executables, path), path]);
  const inputs = [...executableInputs, ...libraryInputs];
  for (const [source, path] of executableInputs) {
    if (!((await regularFile(source, path)).mode & 0o100)) fail(`${path} is not executable: ${source}`);
  }
  for (const [source, path] of libraryInputs) {
    await regularFile(source, path);
  }
  const staged = [...inputs, ...builderData];
  const unexpected = (await files(executables)).filter(path => !staged.some(([, expected]) => expected === path));
  if (unexpected.length) fail(`--executables has files a ${options.platform} bundle does not ship: ${unexpected.join(', ')}`);
  if (options.platform.startsWith('linux-')) {
    for (const [source, path] of executableInputs) {
      await assertLinuxElfPortability(source, {
        platform: options.platform,
        glibcFloor: options.glibcFloor,
        glibcxxFloor: options.glibcxxFloor,
        kind: 'executable',
        label: path,
      });
    }
    for (const [source, path] of libraryInputs) {
      if (!/\.so(?:\.\d+)*$/.test(path)) continue;
      await assertLinuxElfPortability(source, {
        platform: options.platform,
        glibcFloor: options.glibcFloor,
        glibcxxFloor: options.glibcxxFloor,
        kind: 'codec',
        label: path,
      });
    }
  }
  let macosSigning = null;
  if (options.platform.startsWith('darwin-')) {
    if (!options.macosSigningReceipt) fail('a macOS bundle needs --macos-signing-receipt from scripts/sign-macos-release.mjs');
    const receiptBytes = await readFile(resolve(options.macosSigningReceipt));
    const digests = new Map();
    for (const [source, path] of inputs) digests.set(path, sha256(await readFile(source)));
    macosSigning = { ...verifyMacosReceipt(JSON.parse(receiptBytes.toString('utf8')), digests), receiptSha256: sha256(receiptBytes) };
  } else if (options.macosSigningReceipt) fail('--macos-signing-receipt applies only to macOS bundles');

  const installer = [];
  if (platform.linuxInstaller) {
    const local = join(sourceRoot, 'deploy/local-linux');
    for (const name of [
      'install-browser-dependencies.sh',
      'install-root.sh',
      'install-user.sh',
      'start-kernel.sh',
      'chariox-kernel.service',
      'chariox-app-bwrap.apparmor',
      'kernel-browser-chromium.lock.json',
      'provision-docker-admission-locks.py',
      'chariox-docker-admission-locks.service',
    ])
      await regularFile(join(local, name), `deploy/local-linux/${name}`);
    for (const path of await files(local)) installer.push([join(local, path), `deploy/local-linux/${path}`]);
    installer.push([join(sourceRoot, 'deploy/release-bundle/install.sh'), 'install.sh']);
  }
  for (const name of ['LICENSE', 'THIRD_PARTY_LICENSES.md']) installer.push([join(sourceRoot, name), name]);
  const sliceContext = resolve(options.sliceBuildContext ?? fail('--slice-build-context is required'));
  for (const path of [SLICE_ROOTS, SLICE_PROVISIONER]) await regularFile(join(sliceContext, path), `the slice build context's ${path}`);
  const gatewayDir = resolve(options.agentTriggerGateway ?? fail('--agent-trigger-gateway is required'));
  for (const path of [AGENT_TRIGGER_GATEWAY_ENTRY, WORKFLOW_PUBLICATION_GATEWAY_ENTRY, 'agent-trigger-assets/viewer.js']) {
    await regularFile(join(gatewayDir, path), `the agent trigger gateway's ${path}`);
  }
  const gatewayEntries = await files(gatewayDir);

  const sliceImage = await releasedSliceImage(options.sliceImage, sliceContext, platform.sliceArchitecture, options.version, options.releaseBase);

  await mkdir(dirname(output), { recursive: true });
  await mkdir(output, { mode: 0o755 });
  try {
    for (const [source, path] of [...staged, ...installer]) {
      await regularFile(source, path);
      await place(source, output, path);
    }
    for (const path of gatewayEntries) await place(join(gatewayDir, path), output, `${AGENT_TRIGGER_GATEWAY}/${path}`);
    for (const path of await files(sliceContext)) await place(join(sliceContext, path), output, `${SLICE_CONTEXT}/${path}`);
    await writeFile(join(output, SLICE_CONTEXT, DESCRIPTOR), `${JSON.stringify(sliceImage, null, 2)}\n`, { mode: 0o644 });
    await validateSliceBuildContext(join(output, SLICE_CONTEXT));
    if (options.builtinAppsDir) {
      const builtinDir = resolve(options.builtinAppsDir);
      const builtinEntries = await files(builtinDir);
      const archives = new Set();
      const pins = new Set();
      for (const entry of builtinEntries) {
        if (entry.includes('/')) fail(`--builtin-apps-dir must be flat; unexpected nested path ${entry}`);
        if (entry.endsWith('.chariox-app')) archives.add(entry.slice(0, -'.chariox-app'.length));
        else if (entry.endsWith('.publisher.json')) pins.add(entry.slice(0, -'.publisher.json'.length));
        else fail(`--builtin-apps-dir contains unsupported file ${entry}`);
      }
      if (archives.size === 0) fail('--builtin-apps-dir has no *.chariox-app archives');
      for (const appId of archives) {
        if (!pins.has(appId)) fail(`--builtin-apps-dir is missing ${appId}.publisher.json for ${appId}.chariox-app`);
      }
      for (const appId of pins) {
        if (!archives.has(appId)) fail(`--builtin-apps-dir has stray ${appId}.publisher.json without ${appId}.chariox-app`);
      }
      for (const entry of builtinEntries) {
        await place(join(builtinDir, entry), output, `${BUILTIN_APPS}/${entry}`);
      }
    }
    const manifest = await writeManifest(output, {
      name: 'chariox', version: options.version, platform: options.platform, sourceCommit: options.sourceCommit,
      kernelProtocol: await kernelProtocolOf(sourceRoot),
      macosSigning,
    });
    const manifestBytes = await readFile(join(output, 'manifest.json'));
    await assertRoomInKernelUpdate({ manifestBytes: manifestBytes.length, files: manifest.files.length,
      unpackedBytes: manifest.files.reduce((sum, file) => sum + file.size, manifestBytes.length) });
    return { output, version: manifest.version, platform: manifest.platform, files: manifest.files.length,
      manifestSha256: sha256(manifestBytes), };
  } catch (error) {
    await rm(output, { recursive: true, force: true });
    throw error;
  }
}

/** Checks the manifest signature, every listed file and that nothing else is present. */
export async function verifyBundle(bundle, keyHex) {
  const directory = resolve(bundle);
  const manifestBytes = await readFile(join(directory, 'manifest.json'));
  verifySignature(manifestBytes, await readFile(join(directory, 'manifest.sig')), keyHex, 'bundle manifest');
  return checkContents(directory, manifestBytes, true);
}

async function checkContents(directory, manifestBytes, signed) {
  const manifest = JSON.parse(manifestBytes.toString('utf8'));
  if (manifest.schema !== SCHEMA) fail(`manifest schema must be ${SCHEMA}`);
  const listed = new Map(manifest.files.map(file => [relativeFile(file.path), file]));
  const present = (await files(directory)).filter(path => path !== 'manifest.json' && (!signed || path !== 'manifest.sig'));
  for (const path of present) {
    const entry = listed.get(path) ?? fail(`${path} is not in the manifest`);
    const bytes = await readFile(join(directory, path));
    // Modes are recorded for the archive; an unpacking umask may narrow or widen them,
    // and the installers set their own.
    if (bytes.length !== entry.size || sha256(bytes) !== entry.sha256) fail(`${path} does not match the manifest`);
    listed.delete(path);
  }
  if (listed.size) fail(`bundle is missing ${[...listed.keys()].join(', ')}`);
  await validateSliceBuildContext(join(directory, SLICE_CONTEXT));
  return { version: manifest.version, platform: manifest.platform, sourceCommit: manifest.sourceCommit,
    files: manifest.files.length, manifestSha256: sha256(manifestBytes) };
}

export async function signBundle(bundle, signingKey) {
  const directory = resolve(bundle);
  const metadata = await stat(signingKey);
  if (metadata.uid !== process.getuid() || (metadata.mode & 0o077) !== 0)
    fail('the release signing key must be owned by the invoking user with no group or other permissions');
  if (await lstat(join(directory, 'manifest.sig')).then(() => true, () => false)) fail('the bundle is already signed');
  const manifestBytes = await readFile(join(directory, 'manifest.json'));
  const summary = await checkContents(directory, manifestBytes, false);
  const key = createPrivateKey(await readFile(signingKey));
  if (key.asymmetricKeyType !== 'ed25519') fail('the release signing key must be an Ed25519 private key');
  await writeFile(join(directory, 'manifest.sig'), signBytes(null, manifestBytes, key).toString('hex'), { mode: 0o644 });
  return { ...summary, publicKeyHex: publicKeyHex(key) };
}

const COMMANDS = {
  'slice-context': ['source-root', 'source-commit', 'output'],
  assemble: ['platform', 'version', 'source-commit', 'executables', 'slice-build-context', 'slice-image', 'release-base', 'agent-trigger-gateway', 'builtin-apps-dir', 'macos-signing-receipt', 'glibc-floor', 'glibcxx-floor', 'source-root', 'output'],
  sign: ['bundle', 'signing-key'],
  verify: ['bundle', 'public-key'],
};

export function parseArgs(argv) {
  const [command, ...rest] = argv;
  const allowed = COMMANDS[command] ?? fail(`usage: release-bundle.mjs ${Object.keys(COMMANDS).join('|')} [options]`);
  const options = {};
  for (let index = 0; index < rest.length; index += 2) {
    const name = rest[index]?.startsWith('--') ? rest[index].slice(2) : undefined;
    if (!name || !allowed.includes(name)) fail(`unknown argument for ${command}: ${rest[index]}`);
    const value = rest[index + 1];
    if (value === undefined || value.startsWith('--')) fail(`--${name} needs a value`);
    const key = name.replace(/-([a-z])/g, (_match, letter) => letter.toUpperCase());
    if (key in options) fail(`--${name} given twice`);
    options[key] = value;
  }
  return { command, options };
}

if (typeof Bun === "undefined" && process.argv[1] && import.meta.url === pathToFileURL(resolve(process.argv[1])).href) {
  try {
    const { command, options } = parseArgs(process.argv.slice(2));
    const result = command === 'slice-context' ? await exportSliceBuildContext(options.sourceRoot ?? repositoryRoot, options.sourceCommit, options.output)
      : command === 'assemble' ? await assemble(options)
      : command === 'sign' ? await signBundle(options.bundle ?? fail('--bundle is required'), options.signingKey ?? fail('--signing-key is required'))
        : await verifyBundle(options.bundle ?? fail('--bundle is required'), options.publicKey ?? fail('--public-key is required'));
    process.stdout.write(`${JSON.stringify(result, null, 2)}\n`);
  } catch (error) {
    process.stderr.write(`release-bundle: ${error.message}\n`);
    process.exit(1);
  }
}
