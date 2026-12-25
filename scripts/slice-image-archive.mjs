#!/usr/bin/env node
// The prebuilt slice image of a release (docs/CHARIOX_DISTRIBUTION_PLAN.md).
//
//   slice-image-archive.mjs export --image TAG --output DIR
//
// Runs on the CI builder after provision-linux-docker-slice.sh build-image built
// TAG from the exported slice build context. It writes DIR/chariox-slice-linux.tar.gz
// (docker save, gzip) and DIR/slice-image.json: the image's runtime-source and
// protocol labels, its root filesystem layers and the archive's size and SHA-256.
// A managed release ships both inside its signed manifest. A release bundle ships only
// the JSON file, with the archive's URL: release-bundle.mjs assemble --slice-image DIR.
// The archive itself is a file of the same release that the first slice start downloads.
// Either way the installed provisioner verifies the archive before `docker load`
// (released-slice-image.py).
import { spawnSync } from 'node:child_process';
import { MAX_BUILT_IMAGE_LAYERS } from '../apps/kernel/slice-linux-docker/captured-image-depth.mjs';
import { spawnOwned } from '../apps/kernel/slice-linux-docker/owned-process-signals.mjs';
import { createHash } from 'node:crypto';
import { createReadStream, createWriteStream } from 'node:fs';
import { lstat, mkdir, readFile, readdir, writeFile } from 'node:fs/promises';
import { join, resolve } from 'node:path';
import { pipeline } from 'node:stream/promises';
import { pathToFileURL } from 'node:url';
import { createGzip } from 'node:zlib';

export const SCHEMA = 'chariox.slice-image.v1';
export const DESCRIPTOR = 'slice-image.json';
export const ARCHIVE = 'chariox-slice-linux.tar.gz';
/** The archive's file name in a release, for the architecture of the Docker engine that loads it. */
export const releaseArchive = (version, architecture) => `chariox-${version}-slice-image-${architecture}.tar.gz`;
const RELEASE_TAG = /^chariox-slice-release:[A-Za-z0-9_.-]{1,100}$/;
const ARCHITECTURES = new Set(['amd64', 'arm64']);

const fail = message => { throw new Error(message); };

function docker(args) {
  const result = spawnSync('docker', args, { encoding: 'utf8', maxBuffer: 64 << 20 });
  if (result.status !== 0) fail(`docker ${args[0]} failed: ${result.stderr?.trim() || result.error?.message}`);
  return result.stdout;
}

/** Reads what the provisioner compares against: the labels, architecture and layers of a built image. */
function inspectImage(image) {
  const [inspected] = JSON.parse(docker(['image', 'inspect', image]));
  if (!/^sha256:[a-f0-9]{64}$/.test(inspected.Id ?? '') || !Array.isArray(inspected.RootFS?.Layers)
      || !inspected.RootFS.Layers.length || inspected.RootFS.Layers.some(layer => !/^sha256:[a-f0-9]{64}$/.test(layer)))
    fail(`${image} has no complete image identity and layer list`);
  if (inspected.RootFS.Layers.length > MAX_BUILT_IMAGE_LAYERS)
    fail(`${image} has ${inspected.RootFS.Layers.length} layers, at most ${MAX_BUILT_IMAGE_LAYERS} are allowed: join steps in the final stage of its Dockerfile, or every backup of a machine made from it writes the whole machine`);
  const labels = inspected.Config?.Labels ?? {};
  const revision = labels['io.chariox.runtime-source-revision'];
  const protocol = labels['io.chariox.relay-peer-protocol-version'];
  if (!revision || revision === 'unknown') fail(`${image} has no runtime source revision label; build it with provision-linux-docker-slice.sh build-image`);
  if (!/^\d+$/.test(protocol ?? '')) fail(`${image} has no relay peer protocol version label`);
  if (!ARCHITECTURES.has(inspected.Architecture)) fail(`${image} has unsupported architecture ${inspected.Architecture}`);
  return { imageId: inspected.Id, revision, protocol, architecture: inspected.Architecture, layers: inspected.RootFS?.Layers ?? [] };
}

export async function exportSliceImage(image, output) {
  const target = resolve(output ?? fail('--output is required'));
  const { imageId, revision, protocol, architecture, layers } = inspectImage(image ?? fail('--image is required'));
  const tag = `chariox-slice-release:${revision.replace(/^sha256:/, '')}`;
  if (!RELEASE_TAG.test(tag)) fail(`runtime source revision ${revision} cannot name a release tag`);
  await mkdir(target, { mode: 0o755 });
  const hash = createHash('sha256');
  let size = 0;
  const save = spawnOwned('docker', ['save', imageId], { stdio: ['ignore', 'pipe', 'inherit'] });
  const exited = new Promise((done, failed) => {
    save.on('error', failed);
    save.on('close', code => (code === 0 ? done() : failed(new Error(`docker save exited with ${code}`))));
  });
  const compressed = createGzip({ level: 9 });
  compressed.on('data', chunk => { hash.update(chunk); size += chunk.length; });
  await Promise.all([pipeline(save.stdout, compressed, createWriteStream(join(target, ARCHIVE), { mode: 0o644 })), exited]);
  const descriptor = { schema: SCHEMA, architecture, imageId, tag, runtimeSourceRevision: revision, relayPeerProtocolVersion: protocol,
    rootfsLayers: layers, archive: { name: ARCHIVE, size, sha256: hash.digest('hex') } };
  await writeFile(join(target, DESCRIPTOR), `${JSON.stringify(descriptor, null, 2)}\n`, { mode: 0o644 });
  return { output: target, tag, architecture, size, sha256: descriptor.archive.sha256 };
}

export async function fileSha256(path) {
  const hash = createHash('sha256');
  for await (const chunk of createReadStream(path)) hash.update(chunk);
  return hash.digest('hex');
}

/** The descriptor and archive of one directory agree, for the given architecture: exactly the two files, the archive's size and SHA-256 as listed. */
export async function validateSliceImage(directory, architecture) {
  const root = await lstat(directory);
  if (!root.isDirectory() || root.isSymbolicLink()) fail('slice image: directory must be a real directory');
  const descriptorStat = await lstat(join(directory, DESCRIPTOR));
  if (!descriptorStat.isFile() || descriptorStat.isSymbolicLink() || descriptorStat.size > 1024 * 1024) fail('slice image: descriptor must be a bounded regular file');
  const descriptorBytes = await readFile(join(directory, DESCRIPTOR)).catch(() => fail(`slice image: ${DESCRIPTOR} is missing in ${directory}`));
  const descriptor = JSON.parse(descriptorBytes.toString('utf8'));
  if (!descriptor || typeof descriptor !== 'object' || Array.isArray(descriptor)) fail('slice image: invalid descriptor');
  const { archive, rootfsLayers } = descriptor;
  const valid = /^sha256:[a-f0-9]{64}$/.test(descriptor.imageId ?? '') && descriptor.schema === SCHEMA && ARCHITECTURES.has(descriptor.architecture) && RELEASE_TAG.test(descriptor.tag ?? '')
    && /^\d+$/.test(descriptor.relayPeerProtocolVersion ?? '') && /^(?:sha256:)?[a-f0-9]{64}$/.test(descriptor.runtimeSourceRevision ?? '')
    && Array.isArray(rootfsLayers) && rootfsLayers.length > 0 && rootfsLayers.every(layer => /^sha256:[a-f0-9]{64}$/.test(layer))
    && archive?.name === ARCHIVE && Number.isSafeInteger(archive.size) && archive.size > 0 && /^[a-f0-9]{64}$/.test(archive.sha256 ?? '');
  if (!valid) fail(`slice image: ${DESCRIPTOR} is not a ${SCHEMA} descriptor`);
  if (descriptor.architecture !== architecture) fail(`slice image: ${directory} is a ${descriptor.architecture} image, this bundle needs ${architecture}`);
  const metadata = await lstat(join(directory, ARCHIVE)).catch(() => fail(`slice image: ${ARCHIVE} is missing in ${directory}`));
  if (!metadata.isFile() || metadata.size !== archive.size) fail(`slice image: ${ARCHIVE} is not the ${archive.size} byte file the descriptor lists`);
  if (await fileSha256(join(directory, ARCHIVE)) !== archive.sha256) fail(`slice image: ${ARCHIVE} does not match the SHA-256 in ${DESCRIPTOR}`);
  const extra = (await readdir(directory)).filter(name => name !== DESCRIPTOR && name !== ARCHIVE);
  if (extra.length) fail(`slice image: unexpected files in ${directory}: ${extra.join(', ')}`);
  return descriptor;
}

// The compiled Setup carries this module too, and there every module has the program's own URL.
if (typeof Bun === 'undefined' && process.argv[1] && import.meta.url === pathToFileURL(resolve(process.argv[1])).href) {
  try {
    const [command, ...rest] = process.argv.slice(2);
    const options = Object.fromEntries(rest.map((value, index) => [value, rest[index + 1]]).filter((_pair, index) => index % 2 === 0));
    if (command !== 'export' || Object.keys(options).some(name => !['--image', '--output'].includes(name)))
      fail('usage: slice-image-archive.mjs export --image TAG --output DIR');
    process.stdout.write(`${JSON.stringify(await exportSliceImage(options['--image'], options['--output']), null, 2)}\n`);
  } catch (error) {
    process.stderr.write(`slice-image-archive: ${error.message}\n`);
    process.exit(1);
  }
}
