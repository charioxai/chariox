#!/usr/bin/env node
// Verifies that apps/kernel/state/src/runtime/kernel_browser_assets.rs embeds every
// controller module and helper imported by kernel-browser-host.mjs, then proves
// the materialized bundle imports cleanly in Node outside the source checkout.
//
//   node scripts/check-kernel-browser-embedded-assets.mjs [--repo DIR] [--rev COMMIT]
import { execFileSync } from "node:child_process";
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";

const ASSETS_SOURCE = "apps/kernel/state/src/runtime/kernel_browser_assets.rs";
const ASSETS_DIR = path.posix.dirname(ASSETS_SOURCE);
const ENTRYPOINT = "kernel-browser-host.mjs";
const ASSET_ENTRY_PATTERN = /"([^"/]+)",\s*include_bytes!\(\s*"([^"]+)"\s*\)/g;
const GIT_ENV = {
  PATH: process.env.PATH ?? "/usr/bin:/bin",
  HOME: "/nonexistent",
  GIT_CONFIG_NOSYSTEM: "1",
  GIT_CONFIG_GLOBAL: "/dev/null",
  LC_ALL: "C",
};

function readGitFile(repo, rev, repoPath) {
  try {
    return execFileSync("git", ["-C", repo, "show", `${rev}:${repoPath}`], {
      env: GIT_ENV,
      maxBuffer: 16 << 20,
    });
  } catch (error) {
    const detail = error.stderr?.toString("utf8").trim() || error.message;
    throw new Error(`cannot read ${rev}:${repoPath}: ${detail}`);
  }
}

function readRepoFile(repo, rev, repoPath) {
  if (rev) return readGitFile(repo, rev, repoPath);
  return readFileSync(path.resolve(repo, repoPath));
}

function parseAssets(sourceText) {
  const block = /^const ASSETS:[\s\S]*?^\];/m.exec(sourceText)?.[0];
  if (!block) {
    throw new Error(`${ASSETS_SOURCE} does not declare a complete const ASSETS slice`);
  }
  const assets = [];
  const seen = new Set();
  for (const [, name, relativePath] of block.matchAll(ASSET_ENTRY_PATTERN)) {
    if (seen.has(name)) {
      throw new Error(`${ASSETS_SOURCE} lists duplicate asset ${name}`);
    }
    seen.add(name);
    const repoPath = path.posix.normalize(path.posix.join(ASSETS_DIR, relativePath));
    if (repoPath.startsWith("../") || path.posix.isAbsolute(repoPath)) {
      throw new Error(`${ASSETS_SOURCE} asset ${name} escapes repository: ${relativePath}`);
    }
    assets.push({ name, repoPath });
  }
  if (assets.length === 0) {
    throw new Error(`${ASSETS_SOURCE} declares no embedded browser controller assets`);
  }
  if (!seen.has(ENTRYPOINT)) {
    throw new Error(`${ASSETS_SOURCE} omits ${ENTRYPOINT}`);
  }
  return assets;
}

function findMissingRelativeReferences(entries) {
  const embedded = new Set(entries.map((entry) => entry.name));
  const missing = [];
  for (const { name, bytes } of entries) {
    const text = bytes.toString("utf8");
    for (const quote of ['"', "'"]) {
      for (const part of text.split(`${quote}./`).slice(1)) {
        const imported = part.split(quote)[0] ?? "";
        if (imported.endsWith(".mjs") && !embedded.has(imported)) {
          missing.push(`${name} imports missing ${imported}`);
        }
      }
      for (const part of text.split(`with_name(${quote}`).slice(1)) {
        const helper = part.split(quote)[0] ?? "";
        if (helper.endsWith(".py") && !embedded.has(helper)) {
          missing.push(`${name} references missing ${helper}`);
        }
      }
    }
  }
  return missing;
}

export function checkEmbeddedKernelBrowserAssets({ repo, rev = null } = {}) {
  const repoRoot = path.resolve(repo ?? path.resolve(path.dirname(fileURLToPath(import.meta.url)), ".."));
  const inventoryText = readRepoFile(repoRoot, rev, ASSETS_SOURCE).toString("utf8");
  const parsed = parseAssets(inventoryText);
  const entries = parsed.map(({ name, repoPath }) => ({
    name,
    repoPath,
    bytes: readRepoFile(repoRoot, rev, repoPath),
  }));

  const missing = findMissingRelativeReferences(entries);
  if (missing.length > 0) {
    throw new Error(
      `${ASSETS_SOURCE} is missing embedded browser controller assets:\n` +
        missing.map((line) => `  - ${line}`).join("\n"),
    );
  }

  const directory = mkdtempSync(path.join(tmpdir(), "chariox-embedded-assets-check-"));
  try {
    for (const { name, bytes } of entries) {
      writeFileSync(path.join(directory, name), bytes);
    }
    execFileSync(
      process.execPath,
      ["--input-type=module", "-e", "await import(process.argv[1])", path.join(directory, ENTRYPOINT)],
      { cwd: directory, encoding: "utf8", timeout: 30_000, stdio: ["ignore", "pipe", "pipe"] },
    );
  } catch (error) {
    const detail = error.stderr?.trim() || error.message;
    throw new Error(`embedded ${ENTRYPOINT} failed isolated import check:\n${detail}`);
  } finally {
    rmSync(directory, { recursive: true, force: true });
  }

  return { assetCount: entries.length, rev };
}

function parseArgs(argv) {
  let repo;
  let rev = null;
  for (let i = 0; i < argv.length; i += 1) {
    const arg = argv[i];
    if (arg === "--repo") {
      repo = argv[++i];
      if (!repo) throw new Error("--repo requires a directory");
    } else if (arg === "--rev") {
      rev = argv[++i];
      if (!rev) throw new Error("--rev requires a git commit");
    } else {
      throw new Error(`unknown argument: ${arg}`);
    }
  }
  return { repo, rev };
}

if (process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  try {
    const result = checkEmbeddedKernelBrowserAssets(parseArgs(process.argv.slice(2)));
    const target = result.rev ? `rev ${result.rev.slice(0, 12)}` : "working tree";
    console.log(`embedded browser controller assets ok (${result.assetCount} assets, ${target})`);
  } catch (error) {
    console.error(`check-kernel-browser-embedded-assets: ${error.message}`);
    process.exit(1);
  }
}
