#!/usr/bin/env node
// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
/**
 * Builds, signs, and validates the built-in `com.chariox.mail` v2 package
 * (`com.chariox.mail.chariox-app` + `com.chariox.mail.publisher.json`) into a
 * target `share/chariox/apps/` directory for release bundles and local builds.
 *
 * Secret-isolation modes for CI release workflows:
 *   1. `--bundle-only --stage-out <dir>`
 *      Runs esbuild over `apps/mail/` with ZERO signing secrets in the environment.
 *   2. `--from-stage <dir> (--key <key> --trust <trust> | --ephemeral-dev-key) [--out-dir <dir>] [--pack-bin <path>]`
 *      Signs and validates the already-bundled stage using only `chariox-app-package`
 *      (never invokes esbuild or third-party package scripts).
 *   3. Combined single-shot mode (local dev/drills): omit `--bundle-only` and `--from-stage`.
 */
import { execFileSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import fs from 'node:fs';
import { createRequire } from 'node:module';
import os from 'node:os';
import path from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { encodeView } from '../packages/app-view-host/bundle.mjs';
import { npmPackages } from '../packages/app-sdk-tools/npm-notices.mjs';
import { npmPackage, renderNotices } from './licensing/licence-texts.mjs';

function argValue(flag) {
  const idx = process.argv.indexOf(flag);
  return idx >= 0 && idx + 1 < process.argv.length ? process.argv[idx + 1] : null;
}

function hasFlag(flag) {
  return process.argv.includes(flag);
}

// Mail, Calendar and Music use the same signed v2 bundle layout and build pipeline.
const appName = argValue('--app') || 'mail';
if (!['mail', 'calendar', 'music'].includes(appName)) throw new Error('Expected --app mail, calendar or music');
const repoRoot = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');

function listStageFilesSorted(dir, prefix = '') {
  const entries = fs.readdirSync(dir, { withFileTypes: true });
  entries.sort((a, b) => (a.name < b.name ? -1 : a.name > b.name ? 1 : 0));
  const out = [];
  for (const entry of entries) {
    const rel = prefix ? `${prefix}/${entry.name}` : entry.name;
    const full = path.join(dir, entry.name);
    if (entry.isDirectory()) {
      out.push(...listStageFilesSorted(full, rel));
    } else if (entry.isFile()) {
      out.push({ rel, full });
    }
  }
  return out;
}

/**
 * Derives a deterministic SemVer build version (`<base>+b.<hash12>`) from the
 * bundled stage files, base manifest, kernel protocol version, and publisher
 * identity/public key so built-in releases with changed bytes or rotated keys
 * always produce a distinct version and upgrade cleanly without ImmutableVersion.
 */
export function deriveBuiltinVersion(manifest, stageDir, protocolVersion, trust) {
  const baseVersion = String(manifest.version || '0.1.0').split('+')[0];
  const hash = createHash('sha256');
  const normalizedManifest = {
    ...manifest,
    version: baseVersion,
    publisher: {
      id: trust?.publisher?.id ?? '',
      keyId: trust?.publisher?.keyId ?? '',
      name: trust?.publisher?.name ?? '',
    },
  };
  hash.update('manifest\0');
  hash.update(JSON.stringify(normalizedManifest));
  hash.update('\0protocol\0');
  hash.update(String(protocolVersion));
  hash.update('\0publicKey\0');
  hash.update(String(trust?.publicKey ?? trust?.publisher?.publicKey ?? ''));
  for (const file of listStageFilesSorted(stageDir)) {
    const bytes = fs.readFileSync(file.full);
    hash.update('\0file\0');
    hash.update(file.rel);
    hash.update('\0');
    hash.update(String(bytes.length));
    hash.update('\0');
    hash.update(bytes);
  }
  return `${baseVersion}+b.${hash.digest('hex').slice(0, 12)}`;
}
async function main() {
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
      console.error('Usage: node scripts/pack-builtin-mail.mjs --bundle-only --stage-out <dir>');
      process.exit(1);
    }
  } else if (!ephemeralDevKey && (!keyArg || !trustArg)) {
    console.error(
      'Usage: node scripts/pack-builtin-mail.mjs [--from-stage <dir>] (--key <ed25519-key> --trust <trust-json> | --ephemeral-dev-key) [--out-dir <dir>] [--pack-bin <path>]',
    );
    process.exit(1);
  }

  if (bundleOnly) {
    const stageDir = path.resolve(stageOutArg);
    await buildBundleStage(stageDir);
    console.log(JSON.stringify({ ok: true, stageDir }));
    process.exit(0);
  }

  const workDir = fs.mkdtempSync(path.join(os.tmpdir(), 'chariox-mail-pack-'));
  try {
    const appSrc = path.join(repoRoot, 'apps', appName);
    let stageDir;
    if (fromStageArg) {
      stageDir = path.resolve(fromStageArg);
      if (!fs.existsSync(path.join(stageDir, 'runtime/index.mjs'))) {
        throw new Error(`--from-stage missing bundled runtime/index.mjs in ${stageDir}`);
      }
    } else {
      stageDir = path.join(workDir, 'bundle');
      await buildBundleStage(stageDir);
    }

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
      if (!keygenJson.ok) throw new Error(`chariox-app-package keygen failed: ${JSON.stringify(keygenJson)}`);
    }

    const trust = JSON.parse(fs.readFileSync(trustPath, 'utf8'));
    const protocolVersion = resolveKernelProtocolVersion();
    const manifest = JSON.parse(fs.readFileSync(path.join(appSrc, 'app.json'), 'utf8'));
    manifest.publisher = {
      id: trust.publisher.id,
      keyId: trust.publisher.keyId,
      name: trust.publisher.name,
    };
    manifest.version = deriveBuiltinVersion(manifest, stageDir, protocolVersion, trust);
    const manifestOut = path.join(workDir, 'app.json');
    fs.writeFileSync(manifestOut, JSON.stringify(manifest, null, 2) + '\n', 'utf8');

    fs.mkdirSync(outDir, { recursive: true });
    const archiveOut = path.join(outDir, manifest.appId + '.chariox-app');
    const pinOut = path.join(outDir, manifest.appId + '.publisher.json');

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
    if (!packJson.ok) throw new Error(`chariox-app-package pack failed: ${JSON.stringify(packJson)}`);

    const validateJson = JSON.parse(
      execFileSync(
        packBin,
        ['validate', archiveOut, '--trust', trustPath, '--kernel-protocol', protocolVersion],
        { encoding: 'utf8' },
      ),
    );
    if (!validateJson.ok) throw new Error(`chariox-app-package validate failed: ${JSON.stringify(validateJson)}`);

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
        version: manifest.version,
        packageDigest: packJson.result?.packageDigest,
        keyId: trust.publisher.keyId,
        protocolVersion: Number(protocolVersion),
      }),
    );
  } finally {
    fs.rmSync(workDir, { recursive: true, force: true });
  }
}

function resolveKernelProtocolVersion() {
  const typesRs = fs.readFileSync(path.join(repoRoot, 'apps/kernel/base/src/local/api/types.rs'), 'utf8');
  const match = /^pub const LOCAL_DAEMON_PROTOCOL_VERSION: u32 = (\d+);$/m.exec(typesRs);
  if (!match) throw new Error('Could not read LOCAL_DAEMON_PROTOCOL_VERSION from apps/kernel/base/src/local/api/types.rs');
  return match[1];
}

async function loadEsbuild() {
  for (const root of [
    path.join(repoRoot, 'apps', appName),
    repoRoot,
    path.join(repoRoot, 'node_modules/.pnpm'),
  ]) {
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
  throw new Error('Could not resolve esbuild from App directory or repository root');
}

async function buildSelfContainedView(appSrc, esbuild) {
  const html = fs.readFileSync(path.join(appSrc, 'ui/index.html'), 'utf8');
  const bodyMatch = /<body[^>]*>([\s\S]*?)<\/body>/i.exec(html);
  if (!bodyMatch) {
    throw new Error('App ui/index.html is missing a <body> element');
  }
  const bodyMarkup = bodyMatch[1]
    .replace(/<script\b[^>]*src=["']\.\/app\.mjs["'][^>]*>\s*<\/script>/gi, '')
    .trim();
  const bundledUi = await esbuild.build({
    entryPoints: [path.join(appSrc, 'ui/app.mjs')],
    bundle: true,
    minify: true,
    legalComments: 'none',
    write: false,
    platform: 'browser',
    format: 'iife',
    target: 'es2022',
  });
  const uiJs = bundledUi.outputFiles?.[0]?.text;
  if (!uiJs) {
    throw new Error('esbuild produced no bundled App UI script');
  }
  const stylesCss = fs.readFileSync(path.join(appSrc, 'ui/styles.css'), 'utf8');
  const phonePath = path.join(appSrc, 'ui/phone.css');
  const phoneCss = fs.existsSync(phonePath) ? fs.readFileSync(phonePath, 'utf8') : '';
  const minifiedCss = await esbuild.transform(`${stylesCss}\n${phoneCss}`, {
    loader: 'css',
    minify: true,
    legalComments: 'none',
  });
  const style = minifiedCss.code;
  const script =
    `(function(){var r=document.getElementById('${appName}-root');if(r){r.innerHTML=${JSON.stringify(bodyMarkup)};}})();\n` +
    uiJs;
  return encodeView({
    schema: 'chariox.app-view-source.v1',
    rootId: appName + '-root',
    script,
    style,
  });
}

async function buildBundleStage(stageDir) {
  const appSrc = path.join(repoRoot, 'apps', appName);
  fs.rmSync(stageDir, { recursive: true, force: true });
  fs.mkdirSync(path.join(stageDir, 'runtime'), { recursive: true });
  fs.mkdirSync(path.join(stageDir, 'ui'), { recursive: true });
  fs.copyFileSync(path.join(appSrc, 'ui/icon.svg'), path.join(stageDir, 'ui/icon.svg'));
  fs.cpSync(path.join(appSrc, 'schemas'), path.join(stageDir, 'schemas'), { recursive: true });

  const esbuild = await loadEsbuild();
  fs.writeFileSync(
    path.join(stageDir, 'ui/index.html'),
    await buildSelfContainedView(appSrc, esbuild),
  );

  const runtime = await esbuild.build({
    metafile: true,
    entryPoints: [path.join(appSrc, 'runtime/index.mjs')],
    outfile: path.join(stageDir, 'runtime/index.mjs'),
    bundle: true,
    // Keep syntax/identifiers intact so V8's fast preparser skips giant
    // iconv/encoding tables while stripping ~1.14 MB of whitespace & comments.
    minifyWhitespace: true,
    legalComments: 'none',
    platform: 'node',
    format: 'esm',
    target: 'node24',
    external: ['chariox:*', 'node:*'],
    nodePaths: [path.join(appSrc, 'node_modules'), path.join(repoRoot, 'node_modules')],
    banner: {
      js: 'import { createRequire as __charioxCreateRequire } from "node:module"; const require = __charioxCreateRequire(import.meta.url);',
    },
  });
  // The bundle drops the licence comments of the npm packages it contains.
  const packages = (await npmPackages(runtime.metafile.inputs)).map(entry => npmPackage(entry.directory));
  const notices = renderNotices(
    ['Third-party software in this App. Each package keeps its own licence;', 'the numbers point to the texts below, and each link leads to its source.'],
    [['npm packages', packages]],
    name => fs.readFileSync(path.join(repoRoot, 'LICENSES', `${name}.txt`), 'utf8'),
  );
  fs.writeFileSync(path.join(stageDir, 'THIRD_PARTY_LICENSES.md'), notices);
  fs.copyFileSync(path.join(repoRoot, 'LICENSE'), path.join(stageDir, 'LICENSE'));
}

if (process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  await main();
}
