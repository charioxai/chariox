// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { copyFile, mkdtemp, readFile, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { test } from 'node:test';

const root = new URL('../', import.meta.url);

test('the GitHub release publishes the licence texts beside its downloads', async t => {
  const workflow = await readFile(new URL('.github/workflows/release-bundle.yml', root), 'utf8');
  const job = workflow.slice(workflow.indexOf('\n  draft-release:'));
  // Checkout empties the directory, so it comes before the downloads.
  assert.ok(job.indexOf('actions/checkout@') > 0 && job.indexOf('actions/checkout@') < job.indexOf('actions/download-artifact@'), 'the texts come from the release commit');
  const script = /^ {6}- name: Draft the GitHub release[^\n]*\n(?: {8}.*\n)*? {8}run: \|\n((?: {10}.*\n?)+)/m.exec(job)[1].replace(/^ {10}/gm, '');
  const release = await mkdtemp(join(tmpdir(), 'chariox-release-notices-'));
  t.after(() => rm(release, { recursive: true, force: true }));
  for (const name of ['install.sh', 'chariox-1.2.3-linux-x64.tar.gz', 'chariox-setup-1.2.3-linux-x64']) await writeFile(join(release, name), name);
  for (const name of ['LICENSE', 'THIRD_PARTY_LICENSES.md']) await copyFile(new URL(name, root), join(release, name));
  await writeFile(join(release, 'gh'), '#!/bin/sh\nprintf \'%s\\n\' "$@" > uploaded\n', { mode: 0o755 });
  const run = spawnSync('bash', ['-euo', 'pipefail', '-c', script], { cwd: release, encoding: 'utf8',
    env: { PATH: `${release}:${process.env.PATH}`, VERSION: '1.2.3', GITHUB_REPOSITORY: 'example/chariox' } });
  assert.equal(run.status, 0, run.stderr);
  const uploaded = (await readFile(join(release, 'uploaded'), 'utf8')).split('\n');
  const sums = await readFile(join(release, 'SHA256SUMS'), 'utf8');
  for (const name of ['LICENSE', 'THIRD_PARTY_LICENSES.md']) {
    assert.ok(uploaded.includes(name), `${name} is uploaded`);
    assert.match(sums, new RegExp(`^[0-9a-f]{64}  ${name.replace('.', '\\.')}$`, 'm'));
  }
});
