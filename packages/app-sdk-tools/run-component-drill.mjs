#!/usr/bin/env node
// Runs a standalone App's Rust component drill against this OSS checkout's
// chariox-app-sdk-tools (including catalog_path) and packages/app-wit/wit.
// Usage: node packages/app-sdk-tools/run-component-drill.mjs <path/to/drill.rs> [-- <cargo test args...>]
import { spawnSync } from 'node:child_process';
import { copyFileSync, existsSync, mkdirSync, mkdtempSync, rmSync, symlinkSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { basename, dirname, extname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

const rawArgs = process.argv.slice(2);
const drillArg = rawArgs[0];
if (!drillArg || drillArg === '-h' || drillArg === '--help') {
  console.error('usage: node packages/app-sdk-tools/run-component-drill.mjs <path/to/drill.rs> [-- <cargo test args...>]');
  process.exit(2);
}
const drillPath = resolve(drillArg);
if (!existsSync(drillPath)) {
  console.error(`drill source not found: ${drillPath}`);
  process.exit(2);
}
const extraArgs = rawArgs[1] === '--' ? rawArgs.slice(2) : rawArgs.slice(1);
const stem = basename(drillPath, extname(drillPath)).replace(/[^A-Za-z0-9_-]/g, '-');
const ossRoot = resolve(dirname(fileURLToPath(import.meta.url)), '../..');
const sdkToolsDir = join(ossRoot, 'packages/app-sdk-tools');
const appPackageDir = join(ossRoot, 'packages/app-package');
const appRuntimeDir = join(ossRoot, 'packages/app-runtime');
const appWitDir = join(ossRoot, 'packages/app-wit');
const lockfile = join(ossRoot, 'Cargo.lock');

const tempRoot = mkdtempSync(join(tmpdir(), 'chariox-app-drill-'));
try {
  const drillDir = join(tempRoot, 'packages/drill');
  mkdirSync(drillDir, { recursive: true });
  symlinkSync(appWitDir, join(tempRoot, 'packages/app-wit'), 'dir');
  if (existsSync(lockfile)) {
    copyFileSync(lockfile, join(drillDir, 'Cargo.lock'));
  }
  const tomlEscape = value => JSON.stringify(value);
  const manifest = `[package]
name = "chariox-standalone-app-drill"
version = "0.1.0"
edition = "2021"
publish = false

[workspace]

[dependencies]
chariox-app-package = { path = ${tomlEscape(appPackageDir)} }
chariox-app-runtime = { path = ${tomlEscape(appRuntimeDir)} }
chariox-app-sdk-tools = { path = ${tomlEscape(sdkToolsDir)}, features = ["component-drills"] }
serde_json = "1.0.140"
tokio = { version = "1", features = ["rt", "macros", "sync", "time"] }
wasmtime = "=50.0.0"
wasmtime-wasi = "=50.0.0"

[[test]]
name = ${tomlEscape(stem)}
path = ${tomlEscape(drillPath)}
`;
  writeFileSync(join(drillDir, 'Cargo.toml'), manifest);
  const env = {
    ...process.env,
    CARGO_TARGET_DIR: process.env.CARGO_TARGET_DIR ? resolve(process.env.CARGO_TARGET_DIR) : join(ossRoot, 'target'),
  };
  // Preserve caller-relative component paths before running Cargo in ossRoot
  // (where rust-toolchain.toml pins the workspace Rust toolchain).
  for (const [key, value] of Object.entries(env)) {
    if (/^CHARIOX_[A-Z0-9_]+_COMPONENT$/.test(key) && value) {
      env[key] = resolve(value);
    }
  }
  const cargoArgs = [
    'test',
    '--manifest-path',
    join(drillDir, 'Cargo.toml'),
    '--test',
    stem,
    ...extraArgs,
  ];
  const result = spawnSync('cargo', cargoArgs, { stdio: 'inherit', env, cwd: ossRoot });
  process.exitCode = result.error ? 1 : (result.status ?? 1);
} finally {
  rmSync(tempRoot, { recursive: true, force: true });
}
