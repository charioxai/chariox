// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// MP-08 / MP-10 / MP-11 (Row 1452): one Linux release must run across supported Linux machines;
// host-built ELFs referencing newer GLIBC/GLIBCXX symbols or host-distro libraries must never pass packaging or assembly.
import { writeAppBuilderFixture } from './lib/app-builder-fixture.mjs';
import assert from 'node:assert/strict';
import { execFileSync, spawnSync } from 'node:child_process';
import { generateKeyPairSync } from 'node:crypto';
import { chmod, copyFile, mkdir, mkdtemp, readFile, realpath, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { dirname, join, resolve } from 'node:path';
import { test } from 'node:test';
import { fileURLToPath } from 'node:url';

import { createMinimalLinuxElfFixture } from './lib/linux-elf-fixture.mjs';
import { writeSliceImageFixture } from './lib/slice-image-fixture.mjs';

const repository = resolve(dirname(fileURLToPath(import.meta.url)), '..');
const commit = 'b'.repeat(40);
const MACHO_64_STUB = Buffer.from([0xcf, 0xfa, 0xed, 0xfe, 0x0c, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x00, 0x02, 0x00, 0x00, 0x00]);

async function put(filePath, contents, mode = 0o644) {
  await mkdir(dirname(filePath), { recursive: true });
  await writeFile(filePath, contents);
  await chmod(filePath, mode);
}

function compileC(dir, name, source, extraArgs = []) {
  const srcPath = join(dir, `${name}.c`);
  const outPath = join(dir, name);
  const res = spawnSync('cc', ['-O2', '-x', 'c', '-', '-o', outPath, ...extraArgs], {
    input: source,
    encoding: 'utf8',
  });
  assert.equal(res.status, 0, `cc failed for ${name}: ${res.stderr}`);
  return outPath;
}

function compilePortableProbe(dir, name = 'probe-elf') {
  return compileC(dir, name, 'int main(void) { return 0; }\n');
}

function highestGlibcOf(filePath) {
  const out = execFileSync('readelf', ['-W', '-V', filePath], { encoding: 'utf8' });
  const section = out.split(/Version needs section '\.gnu\.version_r'/)[1]?.split(/\n\n/)[0] ?? '';
  const versions = [...section.matchAll(/Name:\s+GLIBC_([0-9]+(?:\.[0-9]+)*)/g)].map(m => m[1]);
  return versions.sort((a, b) => {
    const pa = a.split('.').map(Number);
    const pb = b.split('.').map(Number);
    for (let i = 0; i < Math.max(pa.length, pb.length); i += 1) {
      const diff = (pa[i] ?? 0) - (pb[i] ?? 0);
      if (diff !== 0) return diff;
    }
    return 0;
  }).at(-1) ?? null;
}

test('Row 1452: linux-elf-portability rejects ELFs exceeding GLIBC/GLIBCXX floor, wrong arch, or forbidden DT_NEEDED', async (t) => {
  const { assertLinuxElfPortability, inspectLinuxElf } = await import('./lib/linux-elf-portability.mjs');
  const root = await mkdtemp(join(await realpath(tmpdir()), 'chariox-r1452-elf-'));
  t.after(() => rm(root, { recursive: true, force: true }));

  const hostElf = compilePortableProbe(root, 'host-bin');
  const inspected = await inspectLinuxElf(hostElf);
  assert.equal(inspected.isElf, true);
  assert.ok(inspected.maxGlibc, 'compiled ELF reports its max GLIBC symbol version');
  assert.equal(inspected.maxGlibc, highestGlibcOf(hostElf), 'pure-JS ELF64 parser matches readelf max GLIBC');

  // Strict floor (2.0) must reject any dynamically linked glibc ELF with actionable guidance.
  await assert.rejects(
    assertLinuxElfPortability(hostElf, { platform: 'linux-x64', glibcFloor: '2.0', kind: 'executable' }),
    /GLIBC_.*exceeds linux-x64 floor 2\.0.*managed-release-artifacts/s,
  );

  // Wrong platform architecture must be rejected.
  const wrongPlatform = inspected.machine === 'AArch64' ? 'linux-x64' : 'linux-arm64';
  await assert.rejects(
    assertLinuxElfPortability(hostElf, { platform: wrongPlatform, glibcFloor: '99.0', kind: 'executable' }),
    /ELF machine .* does not match/,
  );

  // Codec shared library without DT_RPATH=$ORIGIN must be rejected.
  const badCodec = compileC(root, 'libavcodec.so.61', 'int cx_stub(void) { return 42; }\n', ['-shared', '-fPIC']);
  await assert.rejects(
    assertLinuxElfPortability(badCodec, { platform: inspected.machine === 'AArch64' ? 'linux-arm64' : 'linux-x64', glibcFloor: '99.0', kind: 'codec' }),
    /DT_RPATH=\[\$ORIGIN\]/,
  );

  // Codec shared library with DT_RPATH=$ORIGIN (and no RUNPATH) and clean DT_NEEDED passes.
  const goodCodec = compileC(
    root,
    'libavutil.so.59',
    'int cx_stub(void) { return 42; }\n',
    ['-shared', '-fPIC', '-Wl,--disable-new-dtags,-rpath,$ORIGIN'],
  );
  const currentPlatform = inspected.machine === 'AArch64' ? 'linux-arm64' : 'linux-x64';
  const ok = await assertLinuxElfPortability(goodCodec, { platform: currentPlatform, glibcFloor: '99.0', kind: 'codec' });
  assert.equal(ok.isElf, true);

  // Non-ELF files (shell script or macOS Mach-O binary) are always rejected.
  const textStub = join(root, 'stub.sh');
  await put(textStub, '#!/bin/sh\nexit 0\n', 0o755);
  await assert.rejects(
    assertLinuxElfPortability(textStub, { platform: 'linux-x64' }),
    /not a Linux ELF binary/,
  );
  const machoStub = join(root, 'macos-setup');
  await put(machoStub, MACHO_64_STUB, 0o755);
  await assert.rejects(
    assertLinuxElfPortability(machoStub, { platform: 'linux-x64' }),
    /not a Linux ELF binary/,
  );
});

test('Row 1452: check-prebuilt-glibc.sh handles static/symbol-less ELFs and enforces CHARIOX_GLIBCXX_FLOOR', async (t) => {
  const checker = fileURLToPath(new URL('../apps/kernel/slice-linux-docker/docker/check-prebuilt-glibc.sh', import.meta.url));
  const root = await mkdtemp(join(await realpath(tmpdir()), 'chariox-r1452-checker-'));
  t.after(() => rm(root, { recursive: true, force: true }));

  // Minimal ELF with no GLIBC_* version symbols must not crash under set -euo pipefail.
  const noGlibcSo = compileC(root, 'libempty.so', 'int cx_zero(void) { return 0; }\n', ['-shared', '-fPIC', '-nostdlib']);
  const noGlibcRes = spawnSync('bash', [checker, noGlibcSo], {
    encoding: 'utf8',
    env: { ...process.env, CHARIOX_GLIBC_FLOOR: '2.36' },
  });
  assert.equal(noGlibcRes.status, 0, `check-prebuilt-glibc.sh must accept an ELF with no GLIBC symbols: ${noGlibcRes.stderr}`);

  // When CHARIOX_GLIBCXX_FLOOR is set lower than a C++ binary's GLIBCXX requirement, both checkers must reject.
  const cppSrc = join(root, 'cxx-probe.cpp');
  const cxxBin = join(root, 'cxx-probe');
  await writeFile(cppSrc, '#include <iostream>\n#include <string>\nint main() { std::string s("hi"); std::cout << s << std::endl; return 0; }\n');
  execFileSync('g++', ['-O2', cppSrc, '-o', cxxBin]);
  const cxxReject = spawnSync('bash', [checker, cxxBin], {
    encoding: 'utf8',
    env: { ...process.env, CHARIOX_GLIBC_FLOOR: '99.0', CHARIOX_GLIBCXX_FLOOR: '3.4.0' },
  });
  assert.equal(cxxReject.status, 1, 'check-prebuilt-glibc.sh must reject GLIBCXX above CHARIOX_GLIBCXX_FLOOR');
  assert.match(cxxReject.stderr, /GLIBCXX/i);

  const { assertLinuxElfPortability } = await import('./lib/linux-elf-portability.mjs');
  const currentPlatform = process.arch === 'arm64' ? 'linux-arm64' : 'linux-x64';
  await assert.rejects(
    assertLinuxElfPortability(cxxBin, { platform: currentPlatform, glibcFloor: '99.0', glibcxxFloor: '3.4.0', requireElf: true }),
    /GLIBCXX_.*exceeds/,
  );
});

test('Row 1452: release-bundle assemble rejects a Linux ELF exceeding the GLIBC floor', async (t) => {
  const { assemble } = await import('./release-bundle.mjs');
  const root = await mkdtemp(join(await realpath(tmpdir()), 'chariox-r1452-bundle-'));
  t.after(() => rm(root, { recursive: true, force: true }));

  const hostElf = compilePortableProbe(root, 'chariox-kernel');
  const arch = process.arch === 'arm64' ? 'linux-arm64' : 'linux-x64';
  const executables = join(root, 'executables');
  await writeAppBuilderFixture(executables, arch);
  for (const name of ['chariox', 'chariox-relay', 'chariox-app-package', 'chariox-app-wasm-worker', 'chariox-app-node-worker']) {
    await put(join(executables, 'bin', name), createMinimalLinuxElfFixture(arch, 'executable', name), 0o755);
  }
  await copyFile(hostElf, join(executables, 'bin/chariox-kernel'));
  await chmod(join(executables, 'bin/chariox-kernel'), 0o755);
  for (const name of ['libavcodec.so.61', 'libavutil.so.59', 'libva.so.2', 'libva-drm.so.2', 'libdrm.so.2', 'COPYING.LGPLv2.1', 'COPYING.VAAPI-MIT', 'FFMPEG-NOTICE.txt']) {
    await put(join(executables, 'lib/chariox/display-codecs', name), /\.so(?:\.\d+)*$/.test(name) ? createMinimalLinuxElfFixture(arch, 'codec', name) : `CODEC-${name}\n`, 0o644);
  }
  const source = join(root, 'source-root');
  for (const name of ['install-browser-dependencies.sh', 'install-root.sh', 'install-user.sh', 'start-kernel.sh', 'provision-docker-admission-locks.py']) {
    await put(join(source, 'deploy/local-linux', name), '#!/bin/sh\n', 0o755);
  }
  for (const name of ['chariox-kernel.service', 'chariox-app-bwrap.apparmor', 'kernel-browser-chromium.lock.json', 'chariox-docker-admission-locks.service']) {
    await put(join(source, 'deploy/local-linux', name), name);
  }
  await mkdir(join(source, 'deploy/release-bundle'), { recursive: true });
  await copyFile(join(repository, 'deploy/release-bundle/install.sh'), join(source, 'deploy/release-bundle/install.sh'));
  await put(join(source, 'LICENSE'), 'license');
  await put(join(source, 'THIRD_PARTY_LICENSES.md'), 'third-party notices');
  await put(join(source, 'apps/kernel/base/src/local/api/types.rs'), 'pub const LOCAL_DAEMON_PROTOCOL_VERSION: u32 = 1041;\n');
  const sliceBuildContext = join(root, 'slice-build-context');
  await put(join(sliceBuildContext, 'apps/kernel/slice-linux-docker/runtime-source-roots.txt'), 'apps/kernel\n');
  await put(join(sliceBuildContext, 'apps/kernel/slice-linux-docker/provision-linux-docker-slice.sh'), '#!/bin/sh\n', 0o755);
  await put(join(sliceBuildContext, 'apps/kernel/slice-linux-docker/docker/Dockerfile'), 'FROM scratch\nCOPY deploy/runtime-release/provider-versions.env /pins/\n');
  await put(join(sliceBuildContext, 'deploy/runtime-release/provider-versions.env'), '# pins\n');

  const sliceImage = await writeSliceImageFixture(join(root, 'slice-image'), sliceBuildContext, process.arch === 'arm64' ? 'arm64' : 'amd64');
  const agentTriggerGateway = join(root, 'agent-trigger-gateway');
  await put(join(agentTriggerGateway, 'agent-trigger-main.mjs'), 'export {};\n');
  await put(join(agentTriggerGateway, 'workflow-publication-main.mjs'), 'export {};\n');
  await put(join(agentTriggerGateway, 'agent-trigger-assets/viewer.js'), 'export {};\n');
  const releaseBase = 'https://releases.example.test/download';

  await assert.rejects(
    assemble({
      platform: arch,
      version: '0.2.0',
      sourceCommit: commit,
      executables,
      sliceBuildContext,
      sliceImage,
      agentTriggerGateway,
      releaseBase,
      sourceRoot: source,
      glibcFloor: '2.0',
      output: join(root, 'out-fail'),
    }),
    /GLIBC_.*exceeds/,
  );

  // Passing a floor above the ELF's max GLIBC succeeds.
  const ok = await assemble({
    platform: arch,
    version: '0.2.0',
    sourceCommit: commit,
    executables,
    sliceBuildContext,
    sliceImage,
    agentTriggerGateway,
    releaseBase,
    sourceRoot: source,
    glibcFloor: '99.0',
    output: join(root, 'out-ok'),
  });
  assert.equal(ok.platform, arch);

  // Replacing a Linux binary with a non-ELF (e.g. Mach-O) must be rejected at assembly time.
  await put(join(executables, 'bin/chariox-kernel'), MACHO_64_STUB, 0o755);
  await assert.rejects(
    assemble({
      platform: arch,
      version: '0.2.0',
      sourceCommit: commit,
      executables,
      sliceBuildContext,
      sliceImage,
      agentTriggerGateway,
      releaseBase,
      sourceRoot: source,
      glibcFloor: '99.0',
      output: join(root, 'out-non-elf'),
    }),
    /not a Linux ELF binary/,
  );
});

test('Row 1452: package-runtime-release.mjs rejects a host-built ELF whose GLIBC exceeds 2.36', async (t) => {
  const root = await mkdtemp(join(await realpath(tmpdir()), 'chariox-r1452-pkg-'));
  t.after(() => rm(root, { recursive: true, force: true }));

  // Build a real ELF that references a symbol above 2.36 (or simulate with CHARIOX_GLIBC_FLOOR=2.0).
  const hostElf = compilePortableProbe(root, 'chariox-kernel');
  assert.ok(highestGlibcOf(hostElf), 'fixture kernel has a GLIBC symbol');
  const inputs = join(root, 'inputs');
  await mkdir(inputs, { recursive: true });
  await copyFile(hostElf, join(inputs, 'chariox-kernel'));
  for (const name of ['chariox-managed-bootstrap', 'chariox-app-package', 'chariox-app-wasm-worker', 'chariox-app-node-worker', 'chariox-relay']) {
    await put(join(inputs, name), createMinimalLinuxElfFixture('linux-x64', 'executable', name), 0o755);
  }
  for (const name of ['libavcodec.so.61', 'libavutil.so.59', 'libva.so.2', 'libva-drm.so.2', 'libdrm.so.2']) {
    await put(join(inputs, name), createMinimalLinuxElfFixture('linux-x64', 'codec', name), 0o644);
  }
  for (const name of ['enrollment-observer.mjs', 'chariox-managed-bootstrap.service', 'workflow-publication-main.mjs', 'agent-trigger-main.mjs', 'COPYING.LGPLv2.1', 'COPYING.VAAPI-MIT', 'FFMPEG-NOTICE.txt']) {
    await put(join(inputs, name), `stub-${name}\n`, 0o644);
  }
  const builtinApps = join(root, 'builtin-apps');
  for (const app of ['calendar', 'mail']) {
    await put(join(builtinApps, `com.chariox.${app}.chariox-app`), `${app}\n`);
    await put(join(builtinApps, `com.chariox.${app}.publisher.json`), '{}\n');
  }
  const { privateKey } = generateKeyPairSync('ed25519');
  const keyPem = join(root, 'key.pem');
  await put(keyPem, privateKey.export({ type: 'pkcs8', format: 'pem' }), 0o600);
  const srcRepo = join(root, 'repo');
  await put(join(srcRepo, 'README.md'), 'clean\n');
  execFileSync('git', ['-C', srcRepo, 'init', '-q']);
  execFileSync('git', ['-C', srcRepo, 'config', 'user.email', 'test@example.test']);
  execFileSync('git', ['-C', srcRepo, 'config', 'user.name', 'Test']);
  execFileSync('git', ['-C', srcRepo, 'add', '.']);
  execFileSync('git', ['-C', srcRepo, 'commit', '-q', '-m', 'init']);

  const res = spawnSync(
    process.execPath,
    [
      join(repository, 'scripts/package-runtime-release.mjs'),
      '--kernel', join(inputs, 'chariox-kernel'),
      '--bootstrap', join(inputs, 'chariox-managed-bootstrap'),
      '--enrollment-observer', join(inputs, 'enrollment-observer.mjs'),
      '--bootstrap-unit', join(inputs, 'chariox-managed-bootstrap.service'),
      '--app-package', join(inputs, 'chariox-app-package'),
      '--worker', join(inputs, 'chariox-app-wasm-worker'),
      '--node-worker', join(inputs, 'chariox-app-node-worker'),
      '--workflow-publication-gateway', join(inputs, 'workflow-publication-main.mjs'),
      '--relay', join(inputs, 'chariox-relay'),
      '--avcodec', join(inputs, 'libavcodec.so.61'),
      '--avutil', join(inputs, 'libavutil.so.59'),
      '--libva', join(inputs, 'libva.so.2'),
      '--libva-drm', join(inputs, 'libva-drm.so.2'),
      '--libdrm', join(inputs, 'libdrm.so.2'),
      '--ffmpeg-license', join(inputs, 'COPYING.LGPLv2.1'),
      '--vaapi-license', join(inputs, 'COPYING.VAAPI-MIT'),
      '--ffmpeg-notice', join(inputs, 'FFMPEG-NOTICE.txt'),
      '--agent-trigger-gateway', join(inputs, 'agent-trigger-main.mjs'),
      '--builtin-apps-dir', builtinApps,
      '--signing-key', keyPem,
      '--source', srcRepo,
      '--output', join(root, 'out'),
    ],
    { encoding: 'utf8', env: { ...process.env, CHARIOX_GLIBC_FLOOR: '2.0' } },
  );
  assert.notEqual(res.status, 0, 'package-runtime-release.mjs must refuse ELFs above the GLIBC floor');
  assert.match(res.stderr, /GLIBC_.*exceeds/);

  // Non-ELF (Mach-O) binary must also be refused by package-runtime-release.mjs.
  await put(join(inputs, 'chariox-kernel'), MACHO_64_STUB, 0o755);
  const machoRes = spawnSync(
    process.execPath,
    [
      join(repository, 'scripts/package-runtime-release.mjs'),
      '--kernel', join(inputs, 'chariox-kernel'),
      '--bootstrap', join(inputs, 'chariox-managed-bootstrap'),
      '--enrollment-observer', join(inputs, 'enrollment-observer.mjs'),
      '--bootstrap-unit', join(inputs, 'chariox-managed-bootstrap.service'),
      '--app-package', join(inputs, 'chariox-app-package'),
      '--worker', join(inputs, 'chariox-app-wasm-worker'),
      '--node-worker', join(inputs, 'chariox-app-node-worker'),
      '--workflow-publication-gateway', join(inputs, 'workflow-publication-main.mjs'),
      '--relay', join(inputs, 'chariox-relay'),
      '--avcodec', join(inputs, 'libavcodec.so.61'),
      '--avutil', join(inputs, 'libavutil.so.59'),
      '--libva', join(inputs, 'libva.so.2'),
      '--libva-drm', join(inputs, 'libva-drm.so.2'),
      '--libdrm', join(inputs, 'libdrm.so.2'),
      '--ffmpeg-license', join(inputs, 'COPYING.LGPLv2.1'),
      '--vaapi-license', join(inputs, 'COPYING.VAAPI-MIT'),
      '--ffmpeg-notice', join(inputs, 'FFMPEG-NOTICE.txt'),
      '--agent-trigger-gateway', join(inputs, 'agent-trigger-main.mjs'),
      '--builtin-apps-dir', builtinApps,
      '--signing-key', keyPem,
      '--source', srcRepo,
      '--output', join(root, 'out-macho'),
    ],
    { encoding: 'utf8' },
  );
  assert.notEqual(machoRes.status, 0, 'package-runtime-release.mjs must refuse non-ELF binaries');
  assert.match(machoRes.stderr, /not a Linux ELF binary/);
});

test('Row 1452: Dockerfile managed-release-artifacts and release-bundle workflow enforce ELF portability across all Linux artifacts', async () => {
  const dockerfile = await readFile(join(repository, 'apps/kernel/slice-linux-docker/docker/Dockerfile'), 'utf8');
  assert.match(
    dockerfile,
    /CHARIOX_GLIBC_FLOOR=2\.36 CHARIOX_GLIBCXX_FLOOR=3\.4\.30 bash apps\/kernel\/slice-linux-docker\/docker\/check-prebuilt-glibc\.sh target\/release\/chariox-kernel target\/release\/chariox-managed-bootstrap target\/release\/chariox-relay target\/release\/chariox-app-package target\/release\/chariox-app-wasm-worker target\/release\/chariox-app-node-worker/,
  );

  const workflow = await readFile(join(repository, '.github/workflows/release-bundle.yml'), 'utf8');
  assert.match(
    workflow,
    /node scripts\/lib\/linux-elf-portability\.mjs \\\n\s+--platform "\$\{\{ matrix\.platform \}\}" \\\n\s+--glibc-floor "\$\{\{ matrix\.glibc_floor \}\}" \\\n\s+--require-elf \\\n\s+unsigned\/bin\/\* unsigned\/lib\/chariox\/display-codecs\/\*\.so\.\*/,
  );
  assert.match(workflow, /release-bundle\.mjs assemble --platform linux-x64[\s\S]*?--glibc-floor 2\.35/);

  const managedBuilder = await readFile(join(repository, 'scripts/build-managed-kernel-release.mjs'), 'utf8');
  assert.match(managedBuilder, /assertLinuxElfPortability/);
});

test('Row 1452: package-chariox-setup-linux rejects ELFs with wrong architecture or GLIBC above floor', async (t) => {
  const { packageSetupLinux } = await import('./package-chariox-setup-linux.mjs');
  const root = await mkdtemp(join(await realpath(tmpdir()), 'chariox-r1452-deb-'));
  t.after(() => rm(root, { recursive: true, force: true }));

  const hostElf = compilePortableProbe(root, 'chariox-setup');
  const wrongArch = process.arch === 'arm64' ? 'amd64' : 'arm64';
  await assert.rejects(
    packageSetupLinux(hostElf, join(root, 'wrong-arch.deb'), '0.3.0', wrongArch),
    /ELF machine .* does not match/,
  );

  // Supplying a macOS Mach-O Setup binary to the Linux .deb packager must fail closed.
  const machoSetup = join(root, 'macos-chariox-setup');
  await put(machoSetup, MACHO_64_STUB, 0o755);
  await assert.rejects(
    packageSetupLinux(machoSetup, join(root, 'macho.deb'), '0.3.0', 'amd64'),
    /not a Linux ELF binary/,
  );

  const cliReject = spawnSync(
    process.execPath,
    [join(repository, 'scripts/lib/linux-elf-portability.mjs'), '--platform', 'linux-x64', '--glibc-floor', '2.0', hostElf],
    { encoding: 'utf8' },
  );
  assert.equal(cliReject.status, 1, 'CLI must exit non-zero on GLIBC above floor');
  assert.match(cliReject.stderr, /GLIBC_.*exceeds linux-x64 floor 2\.0/);
});
