// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from 'node:assert/strict';
import { execFileSync, spawnSync } from 'node:child_process';
import { chmod, lstat, mkdir, mkdtemp, readFile, readdir, rm, symlink, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { dirname, join } from 'node:path';
import test from 'node:test';
import { fileURLToPath } from 'node:url';

import { sliceContextRevision } from './slice-build-context.mjs';
import {
  SLICE_PREBUILT_FILES,
  stagePrebuiltSliceRuntime,
  writeUnsignedManifest,
} from './stage-prebuilt-slice-runtime.mjs';

const REPO_ROOT = fileURLToPath(new URL('..', import.meta.url));
const COMMIT = 'c'.repeat(40);
const OTHER_COMMIT = 'd'.repeat(40);
const RUN_ID = '51599900001';
const OTHER_RUN_ID = '51599900002';
const VERSION = '0.1.1';

async function makeUnsignedArtifact(root, { omitSource = null, tamperArchive = false, tamperFileHash = null } = {}) {
  const unsignedDir = join(root, 'unsigned');
  const artifactDir = join(root, 'artifact');
  await mkdir(unsignedDir, { recursive: true });
  await mkdir(artifactDir, { recursive: true });

  const extraBins = ['bin/chariox-app-package', 'bin/chariox-app-wasm-worker', 'bin/chariox-app-node-worker', 'bin/chariox-setup'];
  for (const spec of SLICE_PREBUILT_FILES) {
    if (spec.source === omitSource) continue;
    const target = join(unsignedDir, spec.source);
    await mkdir(dirname(target), { recursive: true });
    await writeFile(target, `content:${spec.source}\n`, { mode: spec.mode });
    await chmod(target, spec.mode);
  }
  for (const rel of extraBins) {
    const target = join(unsignedDir, rel);
    await mkdir(dirname(target), { recursive: true });
    await writeFile(target, `content:${rel}\n`, { mode: 0o755 });
    await chmod(target, 0o755);
  }

  const archivePath = join(artifactDir, 'unsigned-linux-x64.tar.gz');
  execFileSync('tar', ['-czf', archivePath, '-C', unsignedDir, '.']);

  const manifestPath = join(artifactDir, 'unsigned-linux-x64.manifest.json');
  await writeUnsignedManifest({
    dir: unsignedDir,
    archive: archivePath,
    platform: 'linux-x64',
    version: VERSION,
    commit: COMMIT,
    runId: RUN_ID,
    output: manifestPath,
  });

  if (tamperArchive) {
    await writeFile(archivePath, Buffer.concat([await readFile(archivePath), Buffer.from('x')]));
  }
  if (tamperFileHash) {
    const manifest = JSON.parse(await readFile(manifestPath, 'utf8'));
    const entry = manifest.files.find(item => item.path === tamperFileHash);
    assert.ok(entry);
    entry.sha256 = '0'.repeat(64);
    await writeFile(manifestPath, `${JSON.stringify(manifest, null, 2)}\n`);
  }
  return artifactDir;
}

async function makeSliceContext(root) {
  const ctx = join(root, 'slice-context');
  await mkdir(join(ctx, 'apps/kernel/slice-linux-docker/prebuilt'), { recursive: true });
  await writeFile(join(ctx, 'apps/kernel/slice-linux-docker/runtime-source-roots.txt'), 'apps/kernel\n');
  await writeFile(join(ctx, 'apps/kernel/slice-linux-docker/prebuilt/.gitkeep'), '');
  await writeFile(join(ctx, 'apps/kernel/src.rs'), 'fn main() {}\n');
  return ctx;
}

test('stage-prebuilt-slice-runtime verifies same commit, same run and every checksum, keeping sliceContextRevision unchanged', async t => {
  const root = await mkdtemp(join(tmpdir(), 'chariox-prebuilt-stage-ok-'));
  t.after(() => rm(root, { recursive: true, force: true }));
  const artifactDir = await makeUnsignedArtifact(root);
  const ctx = await makeSliceContext(root);

  const cleanRevision = await sliceContextRevision(ctx);
  const staged = await stagePrebuiltSliceRuntime({
    dir: artifactDir,
    commit: COMMIT,
    runId: RUN_ID,
    sliceContext: ctx,
  });

  assert.equal(staged.stagedFiles, SLICE_PREBUILT_FILES.length);
  assert.equal(staged.commit, COMMIT);
  assert.equal(staged.runId, RUN_ID);
  assert.equal(await sliceContextRevision(ctx), cleanRevision, 'staging prebuilt binaries must not alter sliceContextRevision');

  const prebuiltDir = join(ctx, 'apps/kernel/slice-linux-docker/prebuilt');
  const marker = await readFile(join(prebuiltDir, '.managed-release'), 'utf8');
  assert.equal(marker, `commit=${COMMIT} run=${RUN_ID}\n`);
  for (const spec of SLICE_PREBUILT_FILES) {
    const info = await lstat(join(prebuiltDir, spec.target));
    assert.ok(info.isFile(), spec.target);
    assert.equal(Boolean(info.mode & 0o100), spec.executable, spec.target);
  }
});

test('stage-prebuilt-slice-runtime refuses wrong commit, wrong run, wrong sum, or missing file without leaving partial state', async t => {
  for (const [label, opts, pattern] of [
    ['wrong-commit', { commit: OTHER_COMMIT }, /is for commit .* expected/],
    ['wrong-run', { runId: OTHER_RUN_ID }, /is from run .* expected current run/],
    ['tampered-archive', { tamperArchive: true }, /size is|SHA-256 mismatch/],
    ['tampered-binary', { tamperFileHash: 'bin/chariox-kernel' }, /bin\/chariox-kernel SHA-256 mismatch/],
    ['missing-codec', { omitSource: 'lib/chariox/display-codecs/libavcodec.so.61' }, /missing required slice runtime file/],
  ]) {
    const root = await mkdtemp(join(tmpdir(), `chariox-prebuilt-stage-${label}-`));
    t.after(() => rm(root, { recursive: true, force: true }));
    const artifactDir = await makeUnsignedArtifact(root, opts);
    const ctx = await makeSliceContext(root);
    await assert.rejects(
      stagePrebuiltSliceRuntime({
        dir: artifactDir,
        commit: opts.commit ?? COMMIT,
        runId: opts.runId ?? RUN_ID,
        sliceContext: ctx,
      }),
      pattern,
      label,
    );
    const entries = (await readdir(join(ctx, 'apps/kernel/slice-linux-docker/prebuilt'))).sort();
    assert.deepEqual(entries, ['.gitkeep'], `${label}: prebuilt/ stays clean after rejection`);
  }

  // Symlink inside unsigned-linux-x64.tar.gz is refused before extraction.
  const symRoot = await mkdtemp(join(tmpdir(), 'chariox-prebuilt-stage-symlink-'));
  t.after(() => rm(symRoot, { recursive: true, force: true }));
  const symUnsigned = join(symRoot, 'unsigned');
  const symArt = join(symRoot, 'artifact');
  await mkdir(symArt, { recursive: true });
  for (const spec of SLICE_PREBUILT_FILES) {
    const target = join(symUnsigned, spec.source);
    await mkdir(dirname(target), { recursive: true });
    await writeFile(target, `content:${spec.source}\n`, { mode: spec.mode });
    await chmod(target, spec.mode);
  }
  const symArchive = join(symArt, 'unsigned-linux-x64.tar.gz');
  const symManifest = join(symArt, 'unsigned-linux-x64.manifest.json');
  await writeFile(symArchive, 'placeholder');
  await writeUnsignedManifest({
    dir: symUnsigned,
    archive: symArchive,
    platform: 'linux-x64',
    version: VERSION,
    commit: COMMIT,
    runId: RUN_ID,
    output: symManifest,
  });
  await symlink('/tmp', join(symUnsigned, 'escape'));
  execFileSync('tar', ['-czf', symArchive, '-C', symUnsigned, '.']);
  const manifestObj = JSON.parse(await readFile(symManifest, 'utf8'));
  const { fileDigest } = await import('./build-macos-release.mjs');
  const arcDigest = await fileDigest(symArchive);
  manifestObj.archive.size = arcDigest.size;
  manifestObj.archive.sha256 = arcDigest.sha256;
  await writeFile(symManifest, JSON.stringify(manifestObj));
  const symCtx = await makeSliceContext(symRoot);
  await assert.rejects(
    stagePrebuiltSliceRuntime({ dir: symArt, commit: COMMIT, runId: RUN_ID, sliceContext: symCtx }),
    /non-regular\/non-directory entry/,
  );
  assert.deepEqual((await readdir(join(symCtx, 'apps/kernel/slice-linux-docker/prebuilt'))).sort(), ['.gitkeep']);
});

test('provisioner runtime_source_revision ignores staged prebuilt files and passes CHARIOX_SOURCE_COMMIT to Docker', async t => {
  const root = await mkdtemp(join(tmpdir(), 'chariox-prebuilt-rev-'));
  t.after(() => rm(root, { recursive: true, force: true }));
  const ctx = await makeSliceContext(root);
  const provisionerPath = join(REPO_ROOT, 'apps/kernel/slice-linux-docker/provision-linux-docker-slice.sh');
  const guardPath = join(REPO_ROOT, 'apps/kernel/slice-linux-docker/slice-command-guard.py');
  const provisioner = await readFile(provisionerPath, 'utf8');
  const runtimeFn = provisioner.match(/^runtime_source_revision\(\) \{[\s\S]*?^\}/m)?.[0];
  assert.ok(runtimeFn, 'provisioner defines runtime_source_revision');

  // Copy slice-command-guard.py and its sibling files into the test slice context so runtime_source_revision runs verbatim.
  for (const name of ['slice-command-guard.py', 'owned_process_signals.py', 'home-archive-policy.json']) {
    await writeFile(
      join(ctx, 'apps/kernel/slice-linux-docker', name),
      await readFile(join(REPO_ROOT, 'apps/kernel/slice-linux-docker', name)),
    );
  }
  const cleanRevision = await sliceContextRevision(ctx);
  const runRev = () => spawnSync('bash', ['-euo', 'pipefail', '-c', `
    REPO_ROOT=${JSON.stringify(ctx)}
    SCRIPT_DIR=${JSON.stringify(join(ctx, 'apps/kernel/slice-linux-docker'))}
    run_with_timeout() { shift; "$@"; }
    fail() { echo "$*" >&2; exit 1; }
    ${runtimeFn}
    runtime_source_revision
  `], { encoding: 'utf8', env: { ...process.env, PYTHONDONTWRITEBYTECODE: '1' } });

  const before = runRev();
  assert.equal(before.status, 0, before.stderr);
  assert.equal(before.stdout.trim(), cleanRevision);

  // Stage prebuilt files + .managed-release and confirm runtime_source_revision stays identical.
  await writeFile(join(ctx, 'apps/kernel/slice-linux-docker/prebuilt/chariox-kernel'), 'binary\n');
  await writeFile(join(ctx, 'apps/kernel/slice-linux-docker/prebuilt/.managed-release'), 'commit=abc\n');
  const after = runRev();
  assert.equal(after.status, 0, after.stderr);
  assert.equal(after.stdout.trim(), cleanRevision, 'staged prebuilt binaries must not change runtime_source_revision');

  // Provisioner passes CHARIOX_SOURCE_COMMIT and CHARIOX_RELEASE_VERSION in both prebuilt and source builds.
  assert.match(
    provisioner,
    /--build-arg "CHARIOX_PREBUILT_RUNTIME=1"[\s\S]*?--build-arg "CHARIOX_SOURCE_COMMIT=\$\{CHARIOX_SOURCE_COMMIT:-\}"[\s\S]*?--build-arg "CHARIOX_RELEASE_VERSION=\$\{CHARIOX_RELEASE_VERSION:-\}"/,
  );
  assert.match(
    provisioner,
    /--build-arg "CHARIOX_CARGO_BUILD_JOBS=\$cargo_jobs"[\s\S]*?--build-arg "CHARIOX_SOURCE_COMMIT=\$\{CHARIOX_SOURCE_COMMIT:-\}"[\s\S]*?--build-arg "CHARIOX_RELEASE_VERSION=\$\{CHARIOX_RELEASE_VERSION:-\}"/,
  );
});

test('release-bundle.yml and Dockerfile keep glibc, source-commit, release-version, runtime checks, amd64 prebuilt reuse and arm64 source build', async () => {
  const workflow = await readFile(join(REPO_ROOT, '.github/workflows/release-bundle.yml'), 'utf8');
  const buildJob = workflow.slice(workflow.indexOf('\n  build:'), workflow.indexOf('\n  slice-image:'));
  assert.match(buildJob, /test "\$\(unsigned\/bin\/chariox-kernel --version\)" = "chariox-kernel \$VERSION"/);
  const sliceJob = workflow.slice(workflow.indexOf('\n  slice-image:'), workflow.indexOf('\n  linux:'));
  assert.match(sliceJob, /^\s+needs: \[prepare, build\]$/m);
  assert.match(sliceJob, /^\s+VERSION: \$\{\{ needs\.prepare\.outputs\.version \}\}$/m);
  assert.match(sliceJob, /Free disk space and add swap for the image build\n\s+if: matrix\.architecture == 'arm64'/);
  assert.match(sliceJob, /Download prebuilt Linux x64 runtime from this run\n\s+if: matrix\.architecture == 'amd64'/);
  assert.match(sliceJob, /stage-prebuilt-slice-runtime\.mjs stage[\s\S]*?--commit "\$COMMIT"[\s\S]*?--run-id "\$\{\{ github\.run_id \}\}"/);
  assert.match(sliceJob, /CHARIOX_RELEASE_VERSION="\$VERSION" CHARIOX_SOURCE_COMMIT="\$COMMIT" "\$RUNNER_TEMP\/slice-build-context\/apps\/kernel\/slice-linux-docker\/provision-linux-docker-slice\.sh" build-source-image/);

  const dockerfile = await readFile(join(REPO_ROOT, 'apps/kernel/slice-linux-docker/docker/Dockerfile'), 'utf8');
  assert.match(dockerfile, /check-prebuilt-glibc\.sh \/opt\/chariox-prebuilt\/chariox-kernel \/opt\/chariox-prebuilt\/chariox-relay/);
  assert.match(dockerfile, /check-prebuilt-glibc\.sh \/opt\/chariox-prebuilt\/chariox\b/);
  assert.match(dockerfile, /chariox-kernel --source-commit/);
  assert.match(dockerfile, /check-prebuilt-glibc\.sh \/opt\/chariox-prebuilt\/libavcodec\.so\.61/);
  assert.match(dockerfile, /RUN \/opt\/chariox-slice\/check-runtime\.sh/);
});
