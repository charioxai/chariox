// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';

const workflow = readFileSync(new URL('../.github/workflows/release-bundle.yml', import.meta.url), 'utf8');
const ci = readFileSync(new URL('../.github/workflows/ci.yml', import.meta.url), 'utf8');
const matrixEntry = platform => workflow.match(new RegExp(`- platform: ${platform}\\n((?:\\s{12}\\S.*\\n)+)`))?.[1] ?? '';

// MP-08/MP-10: the shipped Linux kernel resizes the Room browser through the native display worker,
// which is this same kernel ELF built with native-display; a featureless Linux kernel refuses every resize.
test('the Linux release kernel is built with native-display and pinned LGPL FFmpeg libraries', () => {
  assert.match(matrixEntry('linux-x64'), /kernel_features: --features chariox-kernel\/native-display\n/);
  assert.match(workflow, /cargo build --release --locked \$\{\{ matrix\.kernel_features \}\} -p chariox-kernel /);
  const install = workflow.match(/- name: Install native display build dependencies\n\s+run: \|\n\s+sudo apt-get update\n\s+sudo apt-get install -y (.+)\n/);
  assert.ok(install, 'the Linux build job installs the native display build libraries');
  const ciPackages = ci.match(/run: sudo apt-get install -y xvfb (libx11-dev .+)\n/)?.[1];
  assert.equal(install[1], ciPackages, 'release and CI compile native-display against the same libraries');
  assert.doesNotMatch(install[1], /libavcodec-dev|libavutil-dev/, 'release and CI must not build against host distro FFmpeg headers');
  assert.doesNotMatch(install[1], /\blibyuv-dev\b/, 'release and CI must not build against host distro libyuv');
  assert.match(workflow, /build-ffmpeg\.sh --output/);
  assert.match(ci, /build-ffmpeg\.sh --output/);
  assert.match(workflow, /build-libyuv\.sh --output "\$RUNNER_TEMP\/display-codecs"/);
  assert.match(workflow, /CHARIOX_NATIVE_DISPLAY_LIB=\$RUNNER_TEMP\/display-codecs\/lib/);
  assert.match(ci, /build-libyuv\.sh --output "\$RUNNER_TEMP\/display-codecs"/);
  assert.match(ci, /CHARIOX_NATIVE_DISPLAY_LIB=\$RUNNER_TEMP\/display-codecs\/lib/);
  assert.doesNotMatch(ci, /CHARIOX_NATIVE_DISPLAY_LIB:\s*\/usr\/lib\/x86_64-linux-gnu\b/, 'CI steps must keep the pinned libyuv path ahead of system libs');
  const codecTest = readFileSync(new URL('./native-codec-runtime.test.mjs', import.meta.url), 'utf8');
  assert.match(codecTest, /CHARIOX_NATIVE_DISPLAY_LIB/, 'native-codec-runtime.test.mjs passes -L paths for pinned libyuv');
  assert.ok(codecTest.indexOf('...libraryFlags') > 0 && codecTest.indexOf('...libraryFlags') < codecTest.indexOf("'-lyuv'"), '-L flags precede -lyuv');
  assert.match(workflow, /unsigned\/lib\/chariox\/display-codecs/);
  assert.match(workflow, /libva\.so\.2/);
  assert.match(workflow, /libva-drm\.so\.2/);
  assert.match(workflow, /libdrm\.so\.2/);
  assert.match(workflow, /COPYING\.LGPLv2\.1/);
  assert.match(workflow, /COPYING\.VAAPI-MIT/);
  assert.match(workflow, /FFMPEG-NOTICE\.txt/);
  const buildFfmpeg = readFileSync(new URL('../apps/kernel/slice-linux-docker/display-codecs/build-ffmpeg.sh', import.meta.url), 'utf8');
  assert.match(buildFfmpeg, /--enable-vaapi/);
  assert.match(buildFfmpeg, /--enable-encoder=h264_vaapi/);
  assert.match(buildFfmpeg, /--enable-v4l2-m2m/);
  assert.match(buildFfmpeg, /--enable-encoder=h264_v4l2m2m/);
  assert.match(buildFfmpeg, /COPYING\.LGPLv2\.1/);
  assert.match(buildFfmpeg, /COPYING\.VAAPI-MIT/);
  assert.match(buildFfmpeg, /FFMPEG-NOTICE\.txt/);
  const dockerfile = readFileSync(new URL('../apps/kernel/slice-linux-docker/docker/Dockerfile', import.meta.url), 'utf8');
  assert.match(dockerfile, /\/opt\/chariox-runtime-lib\/chariox\/display-codecs\/libva\.so\.2/);
  assert.match(dockerfile, /\/opt\/chariox-runtime-lib\/chariox\/display-codecs\/libva-drm\.so\.2/);
  assert.match(dockerfile, /\/opt\/chariox-runtime-lib\/chariox\/display-codecs\/libdrm\.so\.2/);
  assert.match(dockerfile, /\/opt\/chariox-runtime-lib\/chariox\/display-codecs\/COPYING\.LGPLv2\.1/);
  assert.match(dockerfile, /\/opt\/chariox-runtime-lib\/chariox\/display-codecs\/COPYING\.VAAPI-MIT/);
  assert.match(dockerfile, /\/opt\/chariox-runtime-lib\/chariox\/display-codecs\/FFMPEG-NOTICE\.txt/);
  const checkRuntime = readFileSync(new URL('../apps/kernel/slice-linux-docker/docker/check-runtime.sh', import.meta.url), 'utf8');
  assert.match(checkRuntime, /display-codecs\/libva\.so\.2/);
  assert.match(checkRuntime, /display-codecs\/libva-drm\.so\.2/);
  assert.match(checkRuntime, /display-codecs\/libdrm\.so\.2/);
  assert.match(checkRuntime, /display-codecs\/COPYING\.LGPLv2\.1/);
  assert.match(checkRuntime, /display-codecs\/COPYING\.VAAPI-MIT/);
  assert.match(checkRuntime, /display-codecs\/FFMPEG-NOTICE\.txt/);
});

// Row 1348 (MP-08/MP-10): a phone runs its kernel browser in its own Xvfb, so its Room Browser video needs the same
// native display worker and codec libraries as linux-x64; without them every video shows as a still picture.
test('the linux-arm64 release kernel is built with native-display and ships the display codecs', async () => {
  assert.match(matrixEntry('linux-arm64'), /kernel_features: --features chariox-kernel\/native-display\n/);
  assert.match(matrixEntry('linux-arm64'), /glibc_floor: "2\.39"\n/);
  assert.match(workflow, /- name: Build pinned LGPL FFmpeg display codec libraries\n\s+run: \|\n\s+CHARIOX_GLIBC_FLOOR=\$\{\{ matrix\.glibc_floor \}\} bash /);
  assert.match(workflow, /mkdir -p unsigned\/bin unsigned\/lib\/chariox\/display-codecs/);
  const { PLATFORMS } = await import('./release-bundle.mjs');
  assert.deepEqual(PLATFORMS['linux-arm64'].lib, PLATFORMS['linux-x64'].lib);
  assert.ok(PLATFORMS['linux-arm64'].lib.includes('chariox/display-codecs/libavcodec.so.61'));
});

test('macOS release kernels are built on the Mac and stay featureless', () => {
  assert.equal(matrixEntry('darwin-arm64'), '', 'GitHub build matrix builds Linux only; macOS builds on the Mac');
  const macBuilder = readFileSync(new URL('./build-macos-release.mjs', import.meta.url), 'utf8');
  const cargoArgs = macBuilder.match(/const cargoArgs = \[[\s\S]*?\];/)?.[0] ?? '';
  assert.ok(cargoArgs.includes("'chariox-kernel'"), 'build-macos-release.mjs compiles chariox-kernel');
  assert.doesNotMatch(cargoArgs, /native-display|--features/);
});

// MP-08/MP-10: exercise the actual ELF on a base image with no display stack.
test('the Linux release job executes the bundled kernel on minimal Ubuntu', () => {
  assert.match(workflow, /docker run --rm "\$\{labels\[@\]\}" -v "\$PWD\/unsigned:\/bundle:ro" \$\{\{ matrix\.minimal_image \}\} \/bundle\/bin\/chariox-kernel --help/);
  assert.match(matrixEntry('linux-x64'), /minimal_image: ubuntu:22\.04\n/);
  assert.match(matrixEntry('linux-arm64'), /minimal_image: ubuntu:24\.04\n/);
});

// MP-08/MP-09: a release kernel opens its App workers only beside itself, so each platform's kernel build also
// builds both workers, in the same cargo invocation so they get one profile, one feature set and one tokio.
test('the release build compiles the WASM and Node App workers with the kernel and ships them in bin/', () => {
  // The step may carry an env: block (the release version, #1611) before its run script; the script is what is checked.
  const build = workflow.match(/- name: Build the kernel, relay and helpers\n(?:\s{8}env:\n(?:\s{10}.*\n)+)?\s+run: \|\n((?:\s{10}.*\n)+)/)?.[1] ?? '';
  assert.match(build, /bins=\(chariox-kernel chariox-relay chariox-app-package chariox-app-wasm-worker chariox-app-node-worker chariox-claude-hook\)/);
  assert.match(build, /cargo build --release --locked \$\{\{ matrix\.kernel_features \}\} -p chariox-kernel .*-p chariox-app-wasm-worker -p chariox-app-node-worker -p chariox-claude-hook /);
  assert.match(build, /cp target\/release\/\{chariox-kernel,chariox-relay,chariox-app-package,chariox-app-wasm-worker,chariox-app-node-worker,chariox-claude-hook\} unsigned\/bin\//);
});

test('the release build refuses a worker that does not report its identity', () => {
  assert.match(workflow, /unsigned\/bin\/chariox-app-wasm-worker identity/);
  assert.match(workflow, /unsigned\/bin\/chariox-app-node-worker identity --node "\$\(which node\)"/);
});

// Each worker check must grep the exact field name its identity struct prints:
// AotRuntimeIdentity (WASM worker) uses serde camelCase ("workerBuild"), while
// NodeRuntimeIdentity (Node worker) uses snake_case ("worker_build").
test('both worker identity checks look for the field the worker prints', () => {
  const nodeConfig = readFileSync(
    new URL('../packages/app-runtime/src/worker_process/node_config.rs', import.meta.url),
    'utf8',
  );
  const nodeIdentityBlock = nodeConfig.match(/#\[derive[\s\S]*?pub struct NodeRuntimeIdentity \{[\s\S]*?\}/)?.[0] ?? '';
  assert.doesNotMatch(nodeIdentityBlock, /rename_all\s*=\s*"camelCase"/);
  assert.match(nodeIdentityBlock, /pub worker_build: String/);

  for (const [worker, field] of [
    ['chariox-app-wasm-worker', 'workerBuild'],
    ['chariox-app-node-worker', 'worker_build'],
  ]) {
    const checks = workflow.split('\n').filter((line) => line.includes(worker) && line.includes(' identity') && line.includes('| grep'));
    assert.equal(checks.length, 2, `${worker}: one check after the build and one after macOS signing`);
    for (const line of checks) assert.match(line, new RegExp(`grep -q "\\\\"${field}\\\\""`), line);
  }
});

test('the macOS release job starts the signed workers under the hardened runtime', () => {
  const signIndex = workflow.indexOf('node scripts/sign-macos-release.mjs --input "$RUNNER_TEMP/executables"');
  const assembleIndex = workflow.indexOf('- name: Assemble, sign and verify the bundle', workflow.indexOf('  macos:'));
  for (const needle of [
    '"$RUNNER_TEMP/signed/bin/chariox-app-wasm-worker" identity',
    '"$RUNNER_TEMP/signed/bin/chariox-app-node-worker" identity --node "$(which node)"',
  ]) {
    const signed = workflow.indexOf(needle);
    assert.ok(signed > signIndex, `${needle} runs after signing`);
    assert.ok(signed < assembleIndex, `${needle} runs before assembly`);
  }
});

// bun writes the executable's linked source maps beside it, and assemble refuses any file in bin/ that a bundle does not ship.
test('the release build moves the CLI source maps out of the executables', () => {
  const compile = workflow.indexOf('bun apps/cli/scripts/compile.mjs --target');
  const maps = workflow.indexOf('mv unsigned/bin/*.map "$RUNNER_TEMP/sourcemaps/"');
  assert.ok(maps > compile, 'the maps are moved after the compile');
  assert.ok(maps < workflow.indexOf('tar -czf unsigned-'), 'the maps are moved before the executables are archived');
});
