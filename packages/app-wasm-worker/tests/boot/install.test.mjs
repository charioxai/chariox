import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { chmod, mkdtemp, readFile, rm, stat, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { dirname, join } from 'node:path';
import { test } from 'node:test';
import { fileURLToPath } from 'node:url';
import { createMinimalLinuxElfFixture } from '../../../../scripts/lib/linux-elf-fixture.mjs';

const installScript = fileURLToPath(new URL('./install.mjs', import.meta.url));

test('boot install harness packages and installs the worker with bundled display codecs', {
  skip: process.getuid?.() !== 0 && 'boot-release.mjs requires root-owned trust material',
}, async t => {
  const root = await mkdtemp(join(tmpdir(), 'chariox-wasm-boot-install-'));
  t.after(() => rm(root, { recursive: true, force: true }));
  const worker = join(root, 'fake-worker');
  // The packager accepts only Linux ELF executables.
  const workerBytes = createMinimalLinuxElfFixture('linux-x64', 'executable', 'chariox-app-wasm-worker');
  await writeFile(worker, workerBytes);
  await chmod(worker, 0o755);

  const installedWorker = execFileSync(process.execPath, [installScript, root, worker], {
    encoding: 'utf8',
  }).trim();
  assert.deepEqual(await readFile(installedWorker), Buffer.from(workerBytes));
  assert.equal((await stat(installedWorker)).mode & 0o777, 0o555);
  const codecsDir = join(dirname(dirname(installedWorker)), 'lib/chariox/display-codecs');
  for (const name of ['libavcodec.so.61', 'libavutil.so.59', 'COPYING.LGPLv2.1', 'FFMPEG-NOTICE.txt']) {
    assert.equal((await stat(join(codecsDir, name))).mode & 0o777, 0o644);
  }
});
