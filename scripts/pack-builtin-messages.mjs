#!/usr/bin/env node
/**
 * Builds, signs, and validates the built-in `com.chariox.messages` v2 package
 * (`com.chariox.messages.chariox-app` + `com.chariox.messages.publisher.json`) into a
 * target `share/chariox/apps/` directory for release bundles and local builds.
 *
 * Secret-isolation modes match `scripts/pack-builtin-mail.mjs`:
 *   1. `--bundle-only --stage-out <dir>`
 *   2. `--from-stage <dir> (--key <key> --trust <trust> | --ephemeral-dev-key) [--out-dir <dir>] [--pack-bin <path>]`
 *   3. Combined single-shot mode (local dev/drills): omit `--bundle-only` and `--from-stage`.
 */
import { execFileSync } from 'node:child_process';
import fs from 'node:fs';
import { createRequire } from 'node:module';
import os from 'node:os';
import path from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { encodeView } from '../packages/app-view-host/bundle.mjs';

function argValue(flag) {
  const idx = process.argv.indexOf(flag);
  return idx >= 0 && idx + 1 < process.argv.length ? process.argv[idx + 1] : null;
}

function hasFlag(flag) {
  return process.argv.includes(flag);
}

const repoRoot = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');
const bundleOnly = hasFlag('--bundle-only');
const stageOutArg = argValue('--stage-out');
const fromStageArg = argValue('--from-stage');
const ephemeralDevKey = hasFlag('--ephemeral-dev-key');
const keyArg = argValue('--key');
const trustArg = argValue('--trust');
const outDir = path.resolve(argValue('--out-dir') || path.join(repoRoot, 'target/share/chariox/apps'));
const packBin = path.resolve(argValue('--pack-bin') || path.join(repoRoot, 'target/debug/chariox-app-package'));

if (bundleOnly) {
  if (!stageOutArg) {
    console.error('Usage: node scripts/pack-builtin-messages.mjs --bundle-only --stage-out <dir>');
    process.exit(1);
  }
} else if (!ephemeralDevKey && (!keyArg || !trustArg)) {
  console.error(
    'Usage: node scripts/pack-builtin-messages.mjs [--from-stage <dir>] (--key <ed25519-key> --trust <trust-json> | --ephemeral-dev-key) [--out-dir <dir>] [--pack-bin <path>]',
  );
  process.exit(1);
}

function resolveKernelProtocolVersion() {
  const typesRs = fs.readFileSync(path.join(repoRoot, 'apps/kernel/src/local/api/types.rs'), 'utf8');
  const match = /^pub const LOCAL_DAEMON_PROTOCOL_VERSION: u32 = (\d+);$/m.exec(typesRs);
  if (!match) throw new Error('Could not read LOCAL_DAEMON_PROTOCOL_VERSION');
  return match[1];
}

async function loadEsbuild() {
  for (const root of [path.join(repoRoot, 'apps/mail'), repoRoot, path.join(repoRoot, 'node_modules/.pnpm')]) {
    try {
      const req = createRequire(path.join(root, 'package.json'));
      const mod = await import(pathToFileURL(req.resolve('esbuild')).href);
      return mod.default ?? mod;
    } catch {}
  }
  const pnpmDirect = path.join(repoRoot, 'node_modules/.pnpm/node_modules/esbuild/lib/main.js');
  if (fs.existsSync(pnpmDirect)) {
    const mod = await import(pathToFileURL(pnpmDirect).href);
    return mod.default ?? mod;
  }
  throw new Error('Could not resolve esbuild');
}

async function buildSelfContainedMessagesView(srcDir, esbuild) {
  const html = fs.readFileSync(path.join(srcDir, 'ui/index.html'), 'utf8');
  const bodyMatch = /<body[^>]*>([\s\S]*?)<\/body>/i.exec(html);
  if (!bodyMatch) throw new Error('apps/messages/ui/index.html is missing a <body> element');
  const bodyMarkup = bodyMatch[1]
    .replace(/<script\b[^>]*src=["']\.\/app\.mjs["'][^>]*>\s*<\/script>/gi, '')
    .trim();
  const bundledUi = await esbuild.build({
    entryPoints: [path.join(srcDir, 'ui/app.mjs')],
    bundle: true,
    write: false,
    platform: 'browser',
    format: 'iife',
    target: 'es2022',
  });
  const uiJs = bundledUi.outputFiles?.[0]?.text;
  if (!uiJs) throw new Error('esbuild produced no bundled Messages UI script');
  const stylesCss = fs.readFileSync(path.join(srcDir, 'ui/styles.css'), 'utf8');
  const phoneCss = fs.readFileSync(path.join(srcDir, 'ui/phone.css'), 'utf8');
  const style = `${stylesCss}\n${phoneCss}`;
  const script =
    `(function(){var r=document.getElementById('messages-root');if(r){r.innerHTML=${JSON.stringify(bodyMarkup)};}})();\n` +
    uiJs;
  return encodeView({
    schema: 'chariox.app-view-source.v1',
    rootId: 'messages-root',
    script,
    style,
  });
}

async function buildBundleStage(stageDir) {
  const srcDir = path.join(repoRoot, 'apps/messages');
  fs.rmSync(stageDir, { recursive: true, force: true });
  fs.mkdirSync(path.join(stageDir, 'runtime'), { recursive: true });
  fs.mkdirSync(path.join(stageDir, 'ui'), { recursive: true });
  fs.mkdirSync(path.join(stageDir, 'schemas'), { recursive: true });

  const esbuild = await loadEsbuild();
  await esbuild.build({
    entryPoints: [path.join(srcDir, 'runtime/index.mjs')],
    outfile: path.join(stageDir, 'runtime/index.mjs'),
    bundle: true,
    platform: 'node',
    format: 'esm',
    target: 'node22',
    external: ['node:*', 'chariox:app/*'],
  });

  const viewHtml = await buildSelfContainedMessagesView(srcDir, esbuild);
  fs.writeFileSync(path.join(stageDir, 'ui/index.html'), viewHtml);
  fs.copyFileSync(path.join(srcDir, 'ui/icon.svg'), path.join(stageDir, 'ui/icon.svg'));
  fs.copyFileSync(path.join(srcDir, 'app.json'), path.join(stageDir, 'app.json'));
  for (const name of ['tools.json', 'events.json', 'ui-actions.json']) {
    fs.copyFileSync(path.join(srcDir, 'schemas', name), path.join(stageDir, 'schemas', name));
  }
}

function signAndValidateStage(stageDir) {
  if (!fs.existsSync(packBin)) {
    throw new Error(`chariox-app-package binary not found at ${packBin}`);
  }
  const workDir = fs.mkdtempSync(path.join(os.tmpdir(), 'chariox-messages-sign-'));

  try {
    let keyPath = keyArg ? path.resolve(keyArg) : null;
    let trustPath = trustArg ? path.resolve(trustArg) : null;
    if (ephemeralDevKey) {
      keyPath = path.join(workDir, 'dev.key');
      trustPath = path.join(workDir, 'dev.trust.json');
      const keygenJson = JSON.parse(
        execFileSync(
          packBin,
          [
            'keygen',
            '--publisher-id', 'com.chariox',
            '--publisher-name', 'Chariox',
            '--key-out', keyPath,
            '--trust-out', trustPath,
          ],
          { encoding: 'utf8' },
        ),
      );
      if (!keygenJson.ok) {
        throw new Error(`chariox-app-package keygen failed: ${JSON.stringify(keygenJson)}`);
      }
    }

    const trust = JSON.parse(fs.readFileSync(trustPath, 'utf8'));
    const manifest = JSON.parse(fs.readFileSync(path.join(stageDir, 'app.json'), 'utf8'));
    manifest.publisher = {
      id: trust.publisher.id,
      keyId: trust.publisher.keyId,
      name: trust.publisher.name,
    };
    const manifestOut = path.join(workDir, 'app.json');
    fs.writeFileSync(manifestOut, JSON.stringify(manifest, null, 2) + '\n', 'utf8');

    const protocolVersion = resolveKernelProtocolVersion();
    fs.mkdirSync(outDir, { recursive: true });
    const archiveOut = path.join(outDir, 'com.chariox.messages.chariox-app');
    const pinOut = path.join(outDir, 'com.chariox.messages.publisher.json');

    const packJson = JSON.parse(
      execFileSync(
        packBin,
        [
          'pack',
          '--bundle', stageDir,
          '--manifest', manifestOut,
          '--key', keyPath,
          '--output', archiveOut,
          '--kernel-protocol', protocolVersion,
        ],
        { encoding: 'utf8' },
      ),
    );
    if (!packJson.ok) {
      throw new Error(`chariox-app-package pack failed: ${JSON.stringify(packJson)}`);
    }

    const validateJson = JSON.parse(
      execFileSync(
        packBin,
        ['validate', archiveOut, '--trust', trustPath, '--kernel-protocol', protocolVersion],
        { encoding: 'utf8' },
      ),
    );
    if (!validateJson.ok) {
      throw new Error(`chariox-app-package validate failed: ${JSON.stringify(validateJson)}`);
    }

    fs.writeFileSync(
      pinOut,
      JSON.stringify(
        {
          publisher_id: trust.publisher.id,
          key_id: trust.publisher.keyId,
          public_key_base64: trust.publicKey,
        },
        null,
        2,
      ) + '\n',
      'utf8',
    );
    console.log(
      JSON.stringify({
        ok: true,
        archive: archiveOut,
        pin: pinOut,
        packageDigest: packJson.result?.packageDigest,
        keyId: trust.publisher.keyId,
        protocolVersion: Number(protocolVersion),
      }),
    );
  } finally {
    fs.rmSync(workDir, { recursive: true, force: true });
  }
}

if (bundleOnly) {
  await buildBundleStage(path.resolve(stageOutArg));
} else if (fromStageArg) {
  signAndValidateStage(path.resolve(fromStageArg));
} else {
  const tmpStage = fs.mkdtempSync(path.join(os.tmpdir(), 'chariox-messages-stage-'));
  try {
    await buildBundleStage(tmpStage);
    signAndValidateStage(tmpStage);
  } finally {
    fs.rmSync(tmpStage, { recursive: true, force: true });
  }
}
