// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from 'node:assert/strict';
import { execFileSync, spawnSync } from 'node:child_process';
import { chmod, lstat, mkdir, mkdtemp, readFile, rm, symlink, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import test from 'node:test';
import { fileURLToPath } from 'node:url';

import {
  ARCHIVE_NAME,
  HANDOFF_PLATFORM,
  HANDOFF_SCHEMA,
  MACOS_RELEASE_BINARIES,
  MANIFEST_NAME,
  SUMS_NAME,
  buildMacosRelease,
  fileDigest,
  parseArgs as parseBuildArgs,
} from './build-macos-release.mjs';
import { verifyMacosUnsignedHandoff } from './verify-macos-unsigned-handoff.mjs';

const REPO_ROOT = fileURLToPath(new URL('..', import.meta.url));
const COMMIT = 'a'.repeat(40);
const OTHER_COMMIT = 'b'.repeat(40);
const PUBLIC_KEY = '1'.repeat(64);
const VERSION = '0.1.1';

async function makeFakeHandoff(root, {
  commit = COMMIT,
  kernelCommit = commit,
  version = VERSION,
  omitBinary = null,
  tamperArchive = false,
  tamperManifestFile = null,
} = {}) {
  const handoffDir = join(root, 'handoff');
  const stage = join(root, 'stage');
  const binDir = join(stage, 'bin');
  await mkdir(handoffDir, { recursive: true });
  await mkdir(binDir, { recursive: true });

  const files = [];
  for (const name of MACOS_RELEASE_BINARIES) {
    if (name === omitBinary) continue;
    const body = name === 'chariox-kernel'
      ? `#!/bin/sh\nif [ "$1" = "--source-commit" ]; then printf '%s\\n' '${kernelCommit}'; exit 0; fi\nprintf 'chariox-kernel %s\\n' '${version}'\n`
      : `#!/bin/sh\nprintf '%s\\n' '${name}'\n`;
    const filePath = join(binDir, name);
    await writeFile(filePath, body, { mode: 0o755 });
    await chmod(filePath, 0o755);
    const digest = await fileDigest(filePath);
    files.push({
      path: `bin/${name}`,
      size: digest.size,
      sha256: name === tamperManifestFile ? '0'.repeat(64) : digest.sha256,
    });
  }

  const archivePath = join(handoffDir, ARCHIVE_NAME);
  execFileSync('tar', ['-czf', archivePath, '-C', stage, '.']);
  const archiveDigest = await fileDigest(archivePath);
  if (tamperArchive) {
    await writeFile(archivePath, Buffer.concat([await readFile(archivePath), Buffer.from('x')]));
  }

  const manifest = {
    schema: HANDOFF_SCHEMA,
    platform: HANDOFF_PLATFORM,
    version,
    commit,
    archive: {
      name: ARCHIVE_NAME,
      size: archiveDigest.size,
      sha256: archiveDigest.sha256,
    },
    files,
  };
  await writeFile(join(handoffDir, MANIFEST_NAME), `${JSON.stringify(manifest, null, 2)}\n`);
  return handoffDir;
}

test('build-macos-release rejects wrong platform, dirty tree, wrong commit, missing processor check and unknown flags', async t => {
  assert.throws(
    () => parseBuildArgs(['--commit', COMMIT, '--version', VERSION, '--public-key', PUBLIC_KEY, '--output', '/tmp/x', '--signing-key', 'secret']),
    /unsupported or incomplete argument --signing-key/,
  );
  assert.throws(
    () => parseBuildArgs(['--commit', 'short', '--version', VERSION, '--public-key', PUBLIC_KEY, '--output', '/tmp/x']),
    /--commit must be a 40-character lowercase hexadecimal/,
  );

  const root = await mkdtemp(join(tmpdir(), 'chariox-mac-build-neg-'));
  t.after(() => rm(root, { recursive: true, force: true }));
  await mkdir(join(root, 'repo/scripts'), { recursive: true });
  await writeFile(join(root, 'repo/scripts/check-program-processor.mjs'), '#!/usr/bin/env node\n');

  const baseOptions = { commit: COMMIT, version: VERSION, publicKey: PUBLIC_KEY, output: join(root, 'out') };
  const fakeGit = ({ head = COMMIT, status = '' } = {}) => (cmd, args) => {
    if (cmd === 'git' && args.includes('rev-parse')) return `${head}\n`;
    if (cmd === 'git' && args.includes('status')) return status;
    throw new Error(`unexpected command ${cmd} ${args.join(' ')}`);
  };

  await assert.rejects(
    buildMacosRelease(baseOptions, { platform: 'linux', arch: 'x64', repoRoot: join(root, 'repo'), run: fakeGit() }),
    /must run on an Apple Silicon Mac/,
  );
  await assert.rejects(
    buildMacosRelease(baseOptions, { platform: 'darwin', arch: 'arm64', repoRoot: join(root, 'repo'), run: fakeGit({ head: OTHER_COMMIT }) }),
    new RegExp(`repository HEAD is ${OTHER_COMMIT}, expected ${COMMIT}`),
  );
  await assert.rejects(
    buildMacosRelease(baseOptions, { platform: 'darwin', arch: 'arm64', repoRoot: join(root, 'repo'), run: fakeGit({ status: ' M README.md\n' }) }),
    /working tree is not clean/,
  );
  await rm(join(root, 'repo/scripts/check-program-processor.mjs'));
  await assert.rejects(
    buildMacosRelease(baseOptions, { platform: 'darwin', arch: 'arm64', repoRoot: join(root, 'repo'), run: fakeGit() }),
    /check-program-processor\.mjs/,
  );
});

test('build-macos-release builds all 7 executables, runs processor check, and writes verifiable handoff files', async t => {
  const root = await mkdtemp(join(tmpdir(), 'chariox-mac-build-ok-'));
  t.after(() => rm(root, { recursive: true, force: true }));
  const fakeRepo = join(root, 'repo');
  const customCargoTarget = join(root, 'custom-cargo-target');
  await mkdir(join(fakeRepo, 'scripts'), { recursive: true });
  await mkdir(join(customCargoTarget, 'release'), { recursive: true });
  await writeFile(join(fakeRepo, 'scripts/check-program-processor.mjs'), '// stub\n');

  // Verify the real repository checkout carries scripts/check-program-processor.mjs.
  assert.ok((await lstat(join(REPO_ROOT, 'scripts/check-program-processor.mjs'))).isFile());

  const calls = [];
  const run = (cmd, args, opts = {}) => {
    calls.push([cmd, ...args]);
    if (cmd === 'git' && args.includes('rev-parse')) return `${COMMIT}\n`;
    if (cmd === 'git' && args.includes('status')) return '';
    if (cmd === 'cargo') {
      assert.equal(opts.env.CHARIOX_RELEASE_VERSION, VERSION);
      assert.equal(opts.env.CHARIOX_SOURCE_COMMIT, COMMIT);
      assert.equal(opts.env.CARGO_TARGET_DIR, customCargoTarget);
      assert.ok(!args.includes('--features'), 'macOS kernel stays featureless');
      for (const name of ['chariox-kernel', 'chariox-relay', 'chariox-app-package', 'chariox-app-wasm-worker', 'chariox-app-node-worker', 'chariox-claude-hook']) {
        execFileSync('sh', ['-c', `printf '#!/bin/sh\\necho ${name}\\n' > "$1" && chmod 0755 "$1"`, '--', join(customCargoTarget, 'release', name)]);
      }
      return '';
    }
    if (cmd.endsWith('/chariox-kernel') && args[0] === '--version') return `chariox-kernel ${VERSION}\n`;
    if (cmd.endsWith('/chariox-kernel') && args[0] === '--source-commit') return `${COMMIT}\n`;
    if (cmd.endsWith('/chariox-app-wasm-worker')) return '{"workerBuild":"ok"}\n';
    if (cmd.endsWith('/chariox-app-node-worker')) return '{"worker_build":"ok"}\n';
    if (cmd === 'pnpm') return '';
    if (cmd === 'bun') {
      const outfile = args[args.indexOf('--outfile') + 1];
      execFileSync('sh', ['-c', 'printf "#!/bin/sh\\necho chariox\\n" > "$1" && chmod 0755 "$1" && printf "{}" > "$1.map"', '--', outfile]);
      return '';
    }
    if (cmd === process.execPath && args[0] === 'apps/cli/scripts/release-smoke.mjs') return '';
    if (cmd === process.execPath && args[0] === 'scripts/build-chariox-setup.mjs') {
      const outDir = args[args.indexOf('--output') + 1];
      execFileSync('sh', ['-c', 'mkdir -p "$1" && printf "#!/bin/sh\\necho setup\\n" > "$1/chariox-setup" && chmod 0755 "$1/chariox-setup"', '--', outDir]);
      return '';
    }
    if (cmd.endsWith('/chariox-setup') && args[0] === '--version') return `Chariox Setup ${VERSION}\n`;
    if (cmd === process.execPath && args[0].endsWith('check-program-processor.mjs')) {
      assert.equal(args.slice(1).length, MACOS_RELEASE_BINARIES.length, 'processor check inspects all release executables');
      return '';
    }
    if (cmd === 'tar') {
      assert.equal(opts.env.COPYFILE_DISABLE, '1', 'BSD tar must not pack AppleDouble metadata');
      execFileSync('tar', args);
      return '';
    }
    throw new Error(`unexpected call: ${cmd} ${args.join(' ')}`);
  };

  const outDir = join(root, 'out');
  const built = await buildMacosRelease(
    { commit: COMMIT, version: VERSION, publicKey: PUBLIC_KEY, output: outDir },
    { platform: 'darwin', arch: 'arm64', repoRoot: fakeRepo, env: { ...process.env, CARGO_TARGET_DIR: customCargoTarget }, run },
  );

  assert.equal(built.manifest.commit, COMMIT);
  assert.equal(built.manifest.files.length, MACOS_RELEASE_BINARIES.length);
  const sums = await readFile(join(outDir, SUMS_NAME), 'utf8');
  assert.match(sums, new RegExp(`^${built.manifest.archive.sha256}  ${ARCHIVE_NAME}$`, 'm'));
  assert.ok(calls.some(([cmd, arg0]) => cmd === process.execPath && arg0.endsWith('check-program-processor.mjs')));

  // The output passes verify-macos-unsigned-handoff cleanly.
  const verified = await verifyMacosUnsignedHandoff({
    dir: outDir,
    version: VERSION,
    commit: COMMIT,
    extract: join(root, 'extracted'),
  });
  assert.equal(verified.files, MACOS_RELEASE_BINARIES.length);
  assert.equal(verified.commit, COMMIT);
});

test('release-bundle.yml removes GitHub macOS build, keeps macos signing, and exercises the real download+verify step', async t => {
  const workflow = await readFile(join(REPO_ROOT, '.github/workflows/release-bundle.yml'), 'utf8');
  const buildJob = workflow.slice(workflow.indexOf('\n  build:'), workflow.indexOf('\n  slice-image:'));
  const macosJob = workflow.slice(workflow.indexOf('\n  macos:'), workflow.indexOf('\n  draft-release:'));
  const draftJob = workflow.slice(workflow.indexOf('\n  draft-release:'));

  assert.doesNotMatch(buildJob, /darwin-arm64|macos-15/, 'GitHub build job builds Linux only');
  assert.match(macosJob, /^\s+needs: \[prepare, slice-image\]$/m, 'macos signing job no longer waits on GitHub build');
  assert.doesNotMatch(macosJob, /name: unsigned-darwin-arm64/, 'macos signing job takes Mac handoff, not GitHub build artifact');
  assert.match(draftJob, /^\s+needs: \[prepare, linux, linux-arm64, macos\]$/m, 'draft release never publishes without macos');

  const stepMatch = /^ {6}- name: Download and verify the Mac-built unsigned executables\n(?: {8}.*\n)*? {8}run: \|\n((?: {10}.*\n?)+)/m.exec(macosJob);
  assert.ok(stepMatch, 'macos job has the Mac unsigned handoff download and verification step');
  const stepScript = stepMatch[1].replace(/^ {10}/gm, '');

  async function runReleaseStep(caseName, { handoffDir, omitDownloadFile = null, missingRelease = false }) {
    const work = await mkdtemp(join(tmpdir(), `chariox-mac-step-${caseName}-`));
    t.after(() => rm(work, { recursive: true, force: true }));
    const runnerTemp = join(work, 'runner-temp');
    const stubBin = join(work, 'bin');
    await mkdir(runnerTemp, { recursive: true });
    await mkdir(stubBin, { recursive: true });
    const ghStub = `#!/bin/sh
set -eu
if [ "\${FAKE_MISSING_RELEASE:-0}" = "1" ]; then
  echo "release not found" >&2
  exit 1
fi
dir=""
while [ "$#" -gt 0 ]; do
  case "$1" in
    --dir) dir="$2"; shift 2 ;;
    *) shift ;;
  esac
done
for name in "${ARCHIVE_NAME}" "${MANIFEST_NAME}"; do
  if [ "$name" = "\${FAKE_OMIT_FILE:-}" ]; then continue; fi
  if [ -f "${handoffDir}/$name" ]; then cp "${handoffDir}/$name" "$dir/$name"; fi
done
`;
    await writeFile(join(stubBin, 'gh'), ghStub, { mode: 0o755 });
    return {
      runnerTemp,
      result: spawnSync('bash', ['-euo', 'pipefail', '-c', stepScript], {
        cwd: REPO_ROOT,
        encoding: 'utf8',
        env: {
          ...process.env,
          PATH: `${stubBin}:${process.env.PATH}`,
          RUNNER_TEMP: runnerTemp,
          VERSION,
          COMMIT,
          GITHUB_REPOSITORY: 'charioxai/chariox',
          GH_TOKEN: 'stub-token',
          FAKE_MISSING_RELEASE: missingRelease ? '1' : '0',
          FAKE_OMIT_FILE: omitDownloadFile ?? '',
        },
      }),
    };
  }

  // 1. Right files -> PASS.
  const goodRoot = await mkdtemp(join(tmpdir(), 'chariox-mac-case-good-'));
  t.after(() => rm(goodRoot, { recursive: true, force: true }));
  const goodDir = await makeFakeHandoff(goodRoot);
  const okRun = await runReleaseStep('good', { handoffDir: goodDir });
  assert.equal(okRun.result.status, 0, `${okRun.result.stdout}\n${okRun.result.stderr}`);

  // 2a. Missing draft release -> FAIL clearly.
  const missingRel = await runReleaseStep('missing-release', { handoffDir: goodDir, missingRelease: true });
  assert.notEqual(missingRel.result.status, 0);
  assert.match(missingRel.result.stderr, /macos-unsigned-v0\.1\.1/);

  // 2b. Missing archive file -> FAIL clearly.
  const missingArchive = await runReleaseStep('missing-archive', { handoffDir: goodDir, omitDownloadFile: ARCHIVE_NAME });
  assert.notEqual(missingArchive.result.status, 0);
  assert.match(missingArchive.result.stderr, /missing Mac handoff archive/);

  // 2c. Missing executable inside archive -> FAIL clearly and clean up extract dir.
  const missingBinRoot = await mkdtemp(join(tmpdir(), 'chariox-mac-case-missbin-'));
  t.after(() => rm(missingBinRoot, { recursive: true, force: true }));
  const missingBinDir = await makeFakeHandoff(missingBinRoot, { omitBinary: 'chariox-setup' });
  const missingBin = await runReleaseStep('missing-bin', { handoffDir: missingBinDir });
  assert.notEqual(missingBin.result.status, 0);
  assert.match(missingBin.result.stderr, /missing required executable bin\/chariox-setup/);

  // 3a. Wrong archive sum -> FAIL clearly.
  const badArcRoot = await mkdtemp(join(tmpdir(), 'chariox-mac-case-badarc-'));
  t.after(() => rm(badArcRoot, { recursive: true, force: true }));
  const badArcDir = await makeFakeHandoff(badArcRoot, { tamperArchive: true });
  const badArc = await runReleaseStep('bad-archive', { handoffDir: badArcDir });
  assert.notEqual(badArc.result.status, 0);
  assert.match(badArc.result.stderr, /size is|SHA-256 mismatch/);

  // 3b. Wrong file sum inside manifest -> FAIL clearly.
  const badFileRoot = await mkdtemp(join(tmpdir(), 'chariox-mac-case-badfile-'));
  t.after(() => rm(badFileRoot, { recursive: true, force: true }));
  const badFileDir = await makeFakeHandoff(badFileRoot, { tamperManifestFile: 'chariox-relay' });
  const badFile = await runReleaseStep('bad-file', { handoffDir: badFileDir });
  assert.notEqual(badFile.result.status, 0);
  assert.match(badFile.result.stderr, /bin\/chariox-relay SHA-256 mismatch/);

  // 4a. Files of another commit (manifest commit differs) -> FAIL clearly.
  const otherCommitRoot = await mkdtemp(join(tmpdir(), 'chariox-mac-case-commit-'));
  t.after(() => rm(otherCommitRoot, { recursive: true, force: true }));
  const otherCommitDir = await makeFakeHandoff(otherCommitRoot, { commit: OTHER_COMMIT });
  const otherCommit = await runReleaseStep('other-commit', { handoffDir: otherCommitDir });
  assert.notEqual(otherCommit.result.status, 0);
  assert.match(otherCommit.result.stderr, new RegExp(`for commit ${OTHER_COMMIT}, expected ${COMMIT}`));

  // 4b. Files of another commit (manifest forged, kernel --source-commit differs) -> FAIL clearly.
  const forgedRoot = await mkdtemp(join(tmpdir(), 'chariox-mac-case-forged-'));
  t.after(() => rm(forgedRoot, { recursive: true, force: true }));
  const forgedDir = await makeFakeHandoff(forgedRoot, { commit: COMMIT, kernelCommit: OTHER_COMMIT });
  const forged = await runReleaseStep('forged-kernel', { handoffDir: forgedDir });
  assert.notEqual(forged.result.status, 0);
  assert.match(forged.result.stderr, /--source-commit/);

  // 5. Symlink inside the handoff archive is refused BEFORE extraction creates the target directory.
  const symRoot = await mkdtemp(join(tmpdir(), 'chariox-mac-case-symlink-'));
  t.after(() => rm(symRoot, { recursive: true, force: true }));
  const symHandoff = join(symRoot, 'handoff');
  const symStage = join(symRoot, 'stage');
  await mkdir(symHandoff, { recursive: true });
  await mkdir(join(symStage, 'bin'), { recursive: true });
  const symFiles = [];
  for (const name of MACOS_RELEASE_BINARIES) {
    const filePath = join(symStage, 'bin', name);
    await writeFile(filePath, `#!/bin/sh\necho ${name}\n`, { mode: 0o755 });
    const digest = await fileDigest(filePath);
    symFiles.push({ path: `bin/${name}`, size: digest.size, sha256: digest.sha256 });
  }
  await symlink('/tmp', join(symStage, 'escape'));
  const symArchive = join(symHandoff, ARCHIVE_NAME);
  execFileSync('tar', ['-czf', symArchive, '-C', symStage, '.']);
  const symArchiveDigest = await fileDigest(symArchive);
  await writeFile(join(symHandoff, MANIFEST_NAME), JSON.stringify({
    schema: HANDOFF_SCHEMA,
    platform: HANDOFF_PLATFORM,
    version: VERSION,
    commit: COMMIT,
    archive: { name: ARCHIVE_NAME, size: symArchiveDigest.size, sha256: symArchiveDigest.sha256 },
    files: symFiles,
  }));
  const symExtract = join(symRoot, 'extract-never-created');
  await assert.rejects(
    verifyMacosUnsignedHandoff({ dir: symHandoff, version: VERSION, commit: COMMIT, extract: symExtract }),
    /non-regular\/non-directory entry/,
  );
  await assert.rejects(lstat(symExtract), { code: 'ENOENT' });
});
