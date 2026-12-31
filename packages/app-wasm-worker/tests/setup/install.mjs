// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// MP-08 / MP-10 / MP-11: real packager, verified Setup install, real WASM worker.
import { execFileSync } from 'node:child_process';
import { generateKeyPairSync, sign } from 'node:crypto';
import { chmod, copyFile, mkdir, readFile, readlink, writeFile } from 'node:fs/promises';
import { createServer } from 'node:http';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { writeSliceImageFixture } from '../../../../scripts/lib/slice-image-fixture.mjs';
import { AGENT_TRIGGER_GATEWAY_ENTRY, assemble, PLATFORMS, SLICE_PROVISIONER, WORKFLOW_PUBLICATION_GATEWAY_ENTRY } from '../../../../scripts/release-bundle.mjs';
import { createMinimalLinuxElfFixture } from '../../../../scripts/lib/linux-elf-fixture.mjs';
import { SLICE_DOCKERFILE } from '../../../../scripts/slice-build-context.mjs';
import { installLocal } from '../../../../apps/setup/installer.mjs';
import { availablePortPair } from '../../../../apps/setup/machine/process-fixture.mjs';

const [root, worker] = process.argv.slice(2);
const sourceRoot = resolve(dirname(fileURLToPath(import.meta.url)), '../../../..');
async function put(path, bytes, mode = 0o644) {
  await mkdir(dirname(path), { recursive: true });
  await writeFile(path, bytes);
  await chmod(path, mode);
}
function createRunnableLinuxElfStub(platform, output = '967\n') {
  const payload = Buffer.from(output, 'utf8');
  const isArm64 = platform === 'linux-arm64';
  const machine = isArm64 ? 183 : 62;
  const code = isArm64
    ? Buffer.from(new Uint32Array([
        0xd2800020,
        0x10000101,
        0xd2800002 | ((payload.length & 0xffff) << 5),
        0xd2800808,
        0xd4000001,
        0xd2800000,
        0xd2800bc8,
        0xd4000001,
        0xd503201f,
      ]).buffer)
    : Buffer.from([
        0xb8, 0x01, 0x00, 0x00, 0x00,
        0xbf, 0x01, 0x00, 0x00, 0x00,
        0x48, 0x8d, 0x35, 0x10, 0x00, 0x00, 0x00,
        0xba, payload.length, 0x00, 0x00, 0x00,
        0x0f, 0x05,
        0xb8, 0xe7, 0x00, 0x00, 0x00,
        0x31, 0xff,
        0x0f, 0x05,
      ]);
  const ehdrSize = 64, phdrSize = 56, entryOff = ehdrSize + phdrSize;
  const vaddr = 0x400000n;
  const total = entryOff + code.length + payload.length;
  const buf = Buffer.alloc(total);
  buf.set([0x7f, 0x45, 0x4c, 0x46, 2, 1, 1, 0], 0);
  buf.writeUInt16LE(2, 16);
  buf.writeUInt16LE(machine, 18);
  buf.writeUInt32LE(1, 20);
  buf.writeBigUInt64LE(vaddr + BigInt(entryOff), 24);
  buf.writeBigUInt64LE(BigInt(ehdrSize), 32);
  buf.writeUInt16LE(ehdrSize, 52);
  buf.writeUInt16LE(phdrSize, 54);
  buf.writeUInt16LE(1, 56);
  buf.writeUInt32LE(1, ehdrSize);
  buf.writeUInt32LE(5, ehdrSize + 4);
  buf.writeBigUInt64LE(0n, ehdrSize + 8);
  buf.writeBigUInt64LE(vaddr, ehdrSize + 16);
  buf.writeBigUInt64LE(vaddr, ehdrSize + 24);
  buf.writeBigUInt64LE(BigInt(total), ehdrSize + 32);
  buf.writeBigUInt64LE(BigInt(total), ehdrSize + 40);
  buf.writeBigUInt64LE(0x1000n, ehdrSize + 48);
  code.copy(buf, entryOff);
  payload.copy(buf, entryOff + code.length);
  return buf;
}

const version = '0.3.0', platform = `${process.platform}-${process.arch}`;
const isLinux = platform.startsWith('linux-');
const executables = join(root, 'executables');
for (const name of ['chariox', 'chariox-kernel', 'chariox-relay', 'chariox-app-package', 'chariox-setup', 'chariox-app-node-worker'])
  await put(
    join(executables, 'bin', name),
    isLinux
      ? (name === 'chariox-kernel' ? createRunnableLinuxElfStub(platform, '967\n') : createMinimalLinuxElfFixture(platform, 'executable', name))
      : '#!/bin/sh\necho 967\n',
    0o755,
  );
await copyFile(worker, join(executables, 'bin/chariox-app-wasm-worker'));
await chmod(join(executables, 'bin/chariox-app-wasm-worker'), 0o755);
const sliceBuildContext = join(root, 'slice-context');
await put(join(sliceBuildContext, 'apps/kernel/slice-linux-docker/runtime-source-roots.txt'), 'apps/kernel\n');
await put(join(sliceBuildContext, SLICE_PROVISIONER), '#!/bin/sh\n', 0o755);
await put(join(sliceBuildContext, SLICE_DOCKERFILE), 'FROM scratch\nCOPY apps/kernel /kernel\n');
for (const rel of PLATFORMS[platform]?.lib ?? []) {
  await put(join(executables, 'lib', rel), isLinux && /\.so(?:\.\d+)*$/.test(rel) ? createMinimalLinuxElfFixture(platform, 'codec', rel) : 'stub\n');
}
const name = `chariox-${version}-${platform}`, bundle = join(root, name);
const keys = generateKeyPairSync('ed25519');
const sliceImage = await writeSliceImageFixture(join(root, 'slice-image'), sliceBuildContext, PLATFORMS[platform].sliceArchitecture);
const agentTriggerGateway = join(root, 'agent-trigger-gateway');
await put(join(agentTriggerGateway, AGENT_TRIGGER_GATEWAY_ENTRY), 'export {};\n');
await put(join(agentTriggerGateway, WORKFLOW_PUBLICATION_GATEWAY_ENTRY), 'export {};\n');
await put(join(agentTriggerGateway, 'agent-trigger-assets/viewer.js'), 'export {};\n');
const options = { agentTriggerGateway, platform, version, sourceCommit: 'a'.repeat(40), executables, sliceBuildContext, sliceImage, releaseBase: 'https://releases.example.test/download', sourceRoot, output: bundle };
if (platform === 'darwin-arm64') {
  const { createHash } = await import('node:crypto');
  const files = [];
  for (const name of ['chariox', 'chariox-kernel', 'chariox-relay', 'chariox-app-package', 'chariox-setup', 'chariox-app-wasm-worker', 'chariox-app-node-worker']) {
    const path = `bin/${name}`;
    files.push({ path, role: 'executable', sha256: createHash('sha256').update(await readFile(join(executables, path))).digest('hex') });
  }
  options.macosSigningReceipt = join(root, 'receipt.json');
  await writeFile(options.macosSigningReceipt, JSON.stringify({ schema: 'chariox.macos-release-signing.v1', identity: 'Developer ID Application: Fixture', files, notarization: { status: 'Accepted' } }));
}
await assemble(options);
const manifest = await readFile(join(bundle, 'manifest.json'));
const signature = sign(null, manifest, keys.privateKey).toString('hex');
await writeFile(join(bundle, 'manifest.sig'), signature);
const archive = join(root, 'release.tar.gz');
execFileSync('tar', ['-czf', archive, '-C', root, name]);
const responses = new Map([['manifest.json', manifest], ['manifest.sig', signature], ['tar.gz', await readFile(archive)]]);
const server = createServer((req, res) => {
  const suffix = req.url.slice(`/v${version}/${name}.`.length);
  if (!responses.has(suffix)) { res.writeHead(404); res.end(); return; }
  res.end(responses.get(suffix));
});
await new Promise(resolve => server.listen(0, '127.0.0.1', resolve));
try {
  const home = join(root, 'home'); await mkdir(home);
  const port = await availablePortPair();
  await installLocal({ home, version, platform, port, installOnly: true,
    publicKeyHex: Buffer.from(keys.publicKey.export({ format: 'jwk' }).x, 'base64url').toString('hex'),
    releaseBase: `http://127.0.0.1:${server.address().port}`, apiUrl: 'http://127.0.0.1:1',
    extractorSource: await readFile(join(sourceRoot, 'deploy/runtime-release/extract-release.py'), 'utf8'),
    hostPreparation: async () => {}, serviceManager: async () => 'LoadState=not-found\nFragmentPath=\nDropInPaths=\nActiveState=inactive\nUnitFileState=disabled\n',
  });
  const install = join(home, '.local/share/chariox/machines/local');
  process.stdout.write(join(install, await readlink(join(install, 'current')), 'bin/chariox-app-wasm-worker'));
} finally {
  await new Promise(resolve => server.close(resolve));
}
