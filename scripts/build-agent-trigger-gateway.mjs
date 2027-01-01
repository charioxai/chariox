#!/usr/bin/env node
// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Builds the self-contained local HTTP agent-trigger gateway bundle shipped in
// Chariox releases under `share/chariox/agent-trigger-gateway/` so release
// kernels never run `pnpm` or build anything on a person's machine.
//
//   node scripts/build-agent-trigger-gateway.mjs --output DIR [--skip-compile]
import { execFileSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { chmod, copyFile, lstat, mkdir, readdir, readFile, rm } from 'node:fs/promises';
import { createRequire } from 'node:module';
import { dirname, join, relative, resolve } from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { gzipSync } from 'node:zlib';

export const GATEWAY_ENTRY = 'agent-trigger-main.mjs';
export const WORKFLOW_PUBLICATION_GATEWAY_ENTRY = 'workflow-publication-main.mjs';
export const GATEWAY_ASSETS_DIR = 'agent-trigger-assets';

const REPO_ROOT = resolve(dirname(fileURLToPath(import.meta.url)), '..');
const fail = (message) => {
  throw new Error(message);
};

async function loadEsbuild(repoRoot) {
  const candidates = [
    join(repoRoot, 'apps/server/package.json'),
    join(repoRoot, 'packages/agent-trigger-gateway/package.json'),
    join(repoRoot, 'package.json'),
  ];
  for (const pkgJson of candidates) {
    try {
      const req = createRequire(pkgJson);
      const mod = await import(pathToFileURL(req.resolve('esbuild')).href);
      return mod.default ?? mod;
    } catch {
      // try next candidate
    }
  }
  const pnpmDirect = join(repoRoot, 'node_modules/.pnpm/node_modules/esbuild/lib/main.js');
  if (await lstat(pnpmDirect).then((info) => info.isFile(), () => false)) {
    const mod = await import(pathToFileURL(pnpmDirect).href);
    return mod.default ?? mod;
  }
  fail('Could not resolve esbuild from apps/server or repository root');
}

async function copyRegularTree(sourceRoot, targetRoot) {
  const copied = [];
  async function walk(directory) {
    for (const name of (await readdir(directory)).sort()) {
      const source = join(directory, name);
      const info = await lstat(source);
      const rel = relative(sourceRoot, source).split('\\').join('/');
      if (info.isDirectory()) {
        await walk(source);
      } else if (info.isFile()) {
        const dest = join(targetRoot, rel);
        await mkdir(dirname(dest), { recursive: true, mode: 0o755 });
        await copyFile(source, dest);
        await chmod(dest, 0o644);
        copied.push(rel);
      } else {
        fail(`unexpected symlink or special file in gateway assets: ${rel}`);
      }
    }
  }
  await walk(sourceRoot);
  return copied;
}

export async function buildAgentTriggerGateway({ output, repoRoot = REPO_ROOT, skipCompile = false }) {
  const root = resolve(repoRoot);
  const outDir = resolve(output ?? fail('--output is required'));
  if (!skipCompile) {
    execFileSync('pnpm', ['--filter', '@chariox/server', 'run', 'build'], {
      cwd: root,
      stdio: 'inherit',
      timeout: 300_000,
    });
  }
  const entrySource = join(root, 'apps/server/dist/agent-trigger-main.js');
  const publicationSource = join(root, 'apps/server/dist/index.js');
  const publicationViewerSource = join(root, 'apps/server/dist/publication-viewer.js');
  const assetsSource = join(root, 'packages/agent-trigger-gateway/dist/agent-trigger-assets');
  const viewerFontsSource = join(root, 'packages/ui-shell/src/assets/fonts');
  if (!(await lstat(entrySource).then((info) => info.isFile(), () => false))) {
    fail(`missing compiled server entrypoint ${entrySource}; run pnpm --filter @chariox/server run build first`);
  }
  if (!(await lstat(publicationSource).then((info) => info.isFile(), () => false))) {
    fail(`missing compiled workflow publication entrypoint ${publicationSource}; run pnpm --filter @chariox/server run build first`);
  }
  if (!(await lstat(publicationViewerSource).then((info) => info.isFile(), () => false))) {
    fail(`missing compiled publication viewer module ${publicationViewerSource}; run pnpm --filter @chariox/server run build first`);
  }
  if (!(await lstat(join(assetsSource, 'viewer.js')).then((info) => info.isFile(), () => false))) {
    fail(`missing compiled gateway viewer assets at ${assetsSource}; run pnpm --filter @chariox/agent-trigger-gateway run build first`);
  }
  const {
    PUBLICATION_VIEWER_FONT_FILES: viewerFontFiles,
    PUBLICATION_VIEWER_EMBEDDED_FONTS_GLOBAL: embeddedViewerFontsGlobal,
  } = await import(pathToFileURL(publicationViewerSource).href);
  if (!Array.isArray(viewerFontFiles) || viewerFontFiles.length === 0 || typeof embeddedViewerFontsGlobal !== 'string') {
    fail(`compiled publication viewer module ${publicationViewerSource} is missing font manifest exports`);
  }

  await rm(outDir, { recursive: true, force: true });
  await mkdir(outDir, { recursive: true, mode: 0o755 });
  const assetsDest = join(outDir, GATEWAY_ASSETS_DIR);
  const triggerAssets = await copyRegularTree(assetsSource, assetsDest);
  if (!triggerAssets.includes('viewer.js')) {
    fail('bundled gateway assets are missing viewer.js');
  }
  // Embed the viewer asset tree inside `agent-trigger-main.mjs` so single-file
  // managed machine releases boot without a separate 100+ file directory.
  const embeddedAssets = {};
  for (const rel of triggerAssets) {
    embeddedAssets[rel] = (await readFile(join(assetsDest, rel))).toString('base64');
  }
  const embeddedAssetsGzBase64 = gzipSync(Buffer.from(JSON.stringify(embeddedAssets), 'utf8'), {
    level: 9,
  }).toString('base64');

  // Copy the publication viewer fonts from their single repository source beside
  // the other gateway page assets, and embed them in `workflow-publication-main.mjs`
  // so single-file managed machine installs serve them too.
  const embeddedViewerFonts = {};
  const assets = [...triggerAssets];
  for (const fontFile of viewerFontFiles) {
    const fontSrc = join(viewerFontsSource, fontFile);
    if (!(await lstat(fontSrc).then((info) => info.isFile(), () => false))) {
      fail(`missing publication viewer font file ${fontSrc}`);
    }
    const fontDest = join(assetsDest, fontFile);
    await copyFile(fontSrc, fontDest);
    await chmod(fontDest, 0o644);
    embeddedViewerFonts[fontFile] = (await readFile(fontDest)).toString('base64');
    if (!assets.includes(fontFile)) assets.push(fontFile);
  }
  assets.sort();

  const esbuild = await loadEsbuild(root);
  const sharedBuild = {
    bundle: true,
    platform: 'node',
    format: 'esm',
    target: 'node22',
    minify: true,
    banner: {
      js:
        'import { createRequire as __charioxCreateRequire } from "node:module"; const require = __charioxCreateRequire(import.meta.url);' +
        ` globalThis.__charioxEmbeddedAgentTriggerAssetsGzBase64 = ${JSON.stringify(embeddedAssetsGzBase64)};`,
    },
  };
  const entryDest = join(outDir, GATEWAY_ENTRY);
  await esbuild.build({
    entryPoints: [entrySource],
    outfile: entryDest,
    ...sharedBuild,
  });
  await chmod(entryDest, 0o644);
  const publicationDest = join(outDir, WORKFLOW_PUBLICATION_GATEWAY_ENTRY);
  await esbuild.build({
    entryPoints: [publicationSource],
    outfile: publicationDest,
    ...sharedBuild,
    banner: {
      js:
        'import { createRequire as __charioxCreateRequire } from "node:module"; const require = __charioxCreateRequire(import.meta.url);' +
        ` globalThis[${JSON.stringify(embeddedViewerFontsGlobal)}] = ${JSON.stringify(embeddedViewerFonts)};`,
    },
  });
  await chmod(publicationDest, 0o644);
  const entryBytes = await readFile(entryDest);
  const publicationBytes = await readFile(publicationDest);
  return {
    output: outDir,
    entry: GATEWAY_ENTRY,
    publicationEntry: WORKFLOW_PUBLICATION_GATEWAY_ENTRY,
    assetsDir: GATEWAY_ASSETS_DIR,
    files: [GATEWAY_ENTRY, WORKFLOW_PUBLICATION_GATEWAY_ENTRY, ...assets.map((asset) => `${GATEWAY_ASSETS_DIR}/${asset}`)],
    entrySha256: createHash('sha256').update(entryBytes).digest('hex'),
    publicationEntrySha256: createHash('sha256').update(publicationBytes).digest('hex'),
  };
}

export function parseArgs(argv) {
  const options = { output: undefined, skipCompile: false };
  for (let index = 0; index < argv.length; index += 1) {
    const arg = argv[index];
    if (arg === '--skip-compile') {
      options.skipCompile = true;
    } else if (arg === '--output') {
      const value = argv[index + 1];
      if (!value || value.startsWith('--')) fail('--output needs a directory path');
      if (options.output !== undefined) fail('--output given twice');
      options.output = value;
      index += 1;
    } else {
      fail(`unknown argument: ${arg}`);
    }
  }
  if (!options.output) fail('usage: build-agent-trigger-gateway.mjs --output DIR [--skip-compile]');
  return options;
}

if (typeof Bun === 'undefined' && process.argv[1] && import.meta.url === pathToFileURL(resolve(process.argv[1])).href) {
  try {
    const receipt = await buildAgentTriggerGateway(parseArgs(process.argv.slice(2)));
    process.stdout.write(`${JSON.stringify(receipt, null, 2)}\n`);
  } catch (error) {
    process.stderr.write(`build-agent-trigger-gateway: ${error.message}\n`);
    process.exit(1);
  }
}
