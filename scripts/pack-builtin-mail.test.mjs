// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { describe, it } from 'node:test';
import { execFileSync } from 'node:child_process';
import { fileURLToPath } from 'node:url';
import { deriveBuiltinVersion } from './pack-builtin-mail.mjs';

const SEMVER_WITH_BUILD = /^\d+\.\d+\.\d+\+b\.[0-9a-f]{12}$/;

function writeStage(dir, uiContent) {
  fs.mkdirSync(path.join(dir, 'ui'), { recursive: true });
  fs.mkdirSync(path.join(dir, 'runtime'), { recursive: true });
  fs.writeFileSync(path.join(dir, 'ui/index.html'), uiContent, 'utf8');
  fs.writeFileSync(path.join(dir, 'runtime/index.mjs'), 'export default 1;\n', 'utf8');
}

describe('Row 1152: pack-builtin-mail deterministic content-derived version', () => {
  it('derives distinct valid SemVer versions on bundle, protocol, or publisher key change and stays deterministic for identical inputs', () => {
    const root = fs.mkdtempSync(path.join(os.tmpdir(), 'pack-builtin-mail-test-'));
    try {
      const stageA = path.join(root, 'stage-a');
      const stageB = path.join(root, 'stage-b');
      writeStage(stageA, '<html>v1</html>');
      writeStage(stageB, '<html>v2</html>');

      const manifest = { appId: 'com.chariox.mail', version: '0.1.0' };
      const trustA = { publicKey: 'AAAA', publisher: { id: 'com.chariox', keyId: 'builtin-1', name: 'Chariox' } };
      const trustB = { publicKey: 'BBBB', publisher: { id: 'com.chariox', keyId: 'builtin-2', name: 'Chariox' } };

      const vA1 = deriveBuiltinVersion(manifest, stageA, '1041', trustA);
      const vA2 = deriveBuiltinVersion({ ...manifest, version: '0.1.0+old' }, stageA, '1041', trustA);
      const vB = deriveBuiltinVersion(manifest, stageB, '1041', trustA);
      const vProto = deriveBuiltinVersion(manifest, stageA, '1042', trustA);
      const vKey = deriveBuiltinVersion(manifest, stageA, '1041', trustB);

      assert.match(vA1, SEMVER_WITH_BUILD);
      assert.notEqual(vA1, '0.1.0', 'must never stay stuck at bare 0.1.0');
      assert.equal(vA1, vA2, 'identical stage/protocol/publisher inputs must yield identical version');
      assert.notEqual(vA1, vB, 'changed bundle contents must produce a new version so builtin upgrade never hits ImmutableVersion');
      assert.notEqual(vA1, vProto, 'changed kernel protocol must produce a new version');
      assert.notEqual(vA1, vKey, 'rotated publisher key must produce a new version');
    } finally {
      fs.rmSync(root, { recursive: true, force: true });
    }
  });
});

it('the bundled App carries its own licence and those of the npm packages it contains', () => {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), 'pack-builtin-mail-test-'));
  try {
    const stage = path.join(root, 'stage');
    execFileSync(process.execPath, [fileURLToPath(new URL('./pack-builtin-mail.mjs', import.meta.url)), '--bundle-only', '--stage-out', stage]);
    const notices = fs.readFileSync(path.join(stage, 'THIRD_PARTY_LICENSES.md'), 'utf8');
    for (const name of ['imapflow', 'mailparser', 'nodemailer']) assert.match(notices, new RegExp(`^${name} \\d`, 'm'));
    assert.match(notices, /Permission is hereby granted, free of charge/);
    assert.deepEqual(fs.readFileSync(path.join(stage, 'LICENSE')), fs.readFileSync(new URL('../LICENSE', import.meta.url)));
  } finally {
    fs.rmSync(root, { recursive: true, force: true });
  }
});
