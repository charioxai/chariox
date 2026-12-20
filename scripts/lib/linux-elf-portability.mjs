#!/usr/bin/env node
// MP-08 / MP-10 / MP-11 (Row 1452): one Linux release must run across every supported Linux distro.
// Inspects Linux ELF binaries and display codec libraries with `readelf` and refuses host-built
// artifacts whose GLIBC/GLIBCXX symbols, ELF machine, DT_NEEDED libraries, or codec RPATH break portability.
import { spawnSync } from 'node:child_process';
import { open } from 'node:fs/promises';
import { basename, resolve } from 'node:path';
import { pathToFileURL } from 'node:url';

const ELF_MAGIC = Buffer.from([0x7f, 0x45, 0x4c, 0x46]);

export const LINUX_ELF_CONTRACTS = {
  'linux-x64': {
    machine: 'Advanced Micro Devices X86-64',
    glibcFloor: '2.36',
    glibcxxFloor: '3.4.30',
    loader: 'ld-linux-x86-64.so.2',
  },
  'linux-arm64': {
    machine: 'AArch64',
    glibcFloor: '2.39',
    glibcxxFloor: '3.4.32',
    loader: 'ld-linux-aarch64.so.1',
  },
};

const BASE_LINUX_LIBRARIES = new Set([
  'libc.so.6',
  'libm.so.6',
  'libdl.so.2',
  'libpthread.so.0',
  'librt.so.1',
  'libgcc_s.so.1',
  'libstdc++.so.6',
]);

const BUNDLED_CODEC_LIBRARIES = new Set([
  'libavcodec.so.61',
  'libavutil.so.59',
  'libva.so.2',
  'libva-drm.so.2',
  'libdrm.so.2',
]);

const VERSION_PATTERN = /^[0-9]+(?:\.[0-9]+)*$/;

export function compareDottedVersions(a, b) {
  const left = String(a).split('.').map(Number);
  const right = String(b).split('.').map(Number);
  for (let i = 0; i < Math.max(left.length, right.length); i += 1) {
    const diff = (left[i] ?? 0) - (right[i] ?? 0);
    if (diff !== 0) return diff;
  }
  return 0;
}

function highestVersion(versions) {
  let max = null;
  for (const version of versions) {
    if (max === null || compareDottedVersions(version, max) > 0) max = version;
  }
  return max;
}

function assertValidVersion(value, label) {
  if (!VERSION_PATTERN.test(String(value ?? ''))) {
    throw new Error(`${label} must be a dotted version number (got ${JSON.stringify(value)})`);
  }
  return String(value);
}

export async function isElfFile(filePath) {
  const handle = await open(filePath, 'r');
  try {
    const header = Buffer.alloc(4);
    const { bytesRead } = await handle.read(header, 0, 4, 0);
    return bytesRead === 4 && header.equals(ELF_MAGIC);
  } finally {
    await handle.close();
  }
}

export function parseReadelfOutput(output) {
  const elfClass = /^\s*Class:\s+(.+)$/m.exec(output)?.[1]?.trim() ?? null;
  const data = /^\s*Data:\s+(.+)$/m.exec(output)?.[1]?.trim() ?? null;
  const machine = /^\s*Machine:\s+(.+)$/m.exec(output)?.[1]?.trim() ?? null;
  const needed = [...output.matchAll(/\(NEEDED\)\s+Shared library:\s+\[([^\]]+)\]/g)].map(m => m[1]);
  const rpath = /\(RPATH\)\s+Library rpath:\s+\[([^\]]*)\]/.exec(output)?.[1] ?? null;
  const runpath = /\(RUNPATH\)\s+Library runpath:\s+\[([^\]]*)\]/.exec(output)?.[1] ?? null;

  const glibcVersions = [];
  const glibcxxVersions = [];
  const needsMatch = /Version needs section '\.gnu\.version_r'[\s\S]*?(?=\n\n|\nVersion |\n*$)/.exec(output);
  if (needsMatch) {
    for (const match of needsMatch[0].matchAll(/Name:\s+(GLIBC|GLIBCXX)_([0-9]+(?:\.[0-9]+)*)/g)) {
      if (match[1] === 'GLIBC') glibcVersions.push(match[2]);
      else if (match[1] === 'GLIBCXX') glibcxxVersions.push(match[2]);
    }
  }
  return {
    isElf: true,
    elfClass,
    data,
    machine,
    needed,
    rpath,
    runpath,
    maxGlibc: highestVersion(glibcVersions),
    maxGlibcxx: highestVersion(glibcxxVersions),
  };
}

export async function inspectLinuxElf(filePath) {
  const resolved = resolve(filePath);
  if (!(await isElfFile(resolved))) {
    return { isElf: false, path: resolved };
  }
  const result = spawnSync('readelf', ['-W', '-h', '-d', '-V', resolved], {
    encoding: 'utf8',
    maxBuffer: 16 * 1024 * 1024,
  });
  if (result.error) {
    throw new Error(`readelf is required to verify Linux ELF portability of ${basename(resolved)}: ${result.error.message}`);
  }
  if (result.status !== 0) {
    throw new Error(`readelf failed on ${basename(resolved)}: ${(result.stderr || '').trim()}`);
  }
  return { ...parseReadelfOutput(result.stdout), path: resolved };
}

export async function assertLinuxElfPortability(filePath, options = {}) {
  const platform = options.platform ?? 'linux-x64';
  const contract = LINUX_ELF_CONTRACTS[platform];
  if (!contract) {
    throw new Error(`unsupported Linux portability platform: ${platform}`);
  }
  const glibcFloor = assertValidVersion(options.glibcFloor ?? contract.glibcFloor, 'glibcFloor');
  const glibcxxFloor = assertValidVersion(options.glibcxxFloor ?? contract.glibcxxFloor, 'glibcxxFloor');
  const kind = options.kind ?? (BUNDLED_CODEC_LIBRARIES.has(basename(filePath)) ? 'codec' : 'executable');
  const label = options.label ?? basename(filePath);
  const inspected = await inspectLinuxElf(filePath);

  if (!inspected.isElf) {
    if (options.requireElf) {
      throw new Error(`${label} is not a Linux ELF binary: ${filePath}`);
    }
    return inspected;
  }

  const problems = [];
  if (inspected.elfClass !== 'ELF64' || !inspected.data?.includes('little endian')) {
    problems.push(`expected 64-bit little-endian ELF (got ${inspected.elfClass ?? 'unknown'} / ${inspected.data ?? 'unknown'})`);
  }
  if (inspected.machine !== contract.machine) {
    problems.push(`ELF machine ${inspected.machine ?? 'unknown'} does not match ${platform} (${contract.machine})`);
  }
  if (inspected.maxGlibc && compareDottedVersions(inspected.maxGlibc, glibcFloor) > 0) {
    problems.push(`requires GLIBC_${inspected.maxGlibc}, which exceeds ${platform} floor ${glibcFloor}`);
  }
  if (inspected.maxGlibcxx && compareDottedVersions(inspected.maxGlibcxx, glibcxxFloor) > 0) {
    problems.push(`requires GLIBCXX_${inspected.maxGlibcxx}, which exceeds ${platform} floor ${glibcxxFloor}`);
  }

  const allowedNeeded = new Set([...BASE_LINUX_LIBRARIES, contract.loader]);
  if (kind === 'codec') {
    for (const lib of BUNDLED_CODEC_LIBRARIES) allowedNeeded.add(lib);
    if (inspected.rpath !== '$ORIGIN') {
      problems.push(`codec library must set DT_RPATH=[$ORIGIN] (got ${inspected.rpath === null ? 'none' : `[${inspected.rpath}]`})`);
    }
    if (inspected.runpath !== null) {
      problems.push(`codec library must not set DT_RUNPATH (got [${inspected.runpath}])`);
    }
  }
  const unexpectedNeeded = inspected.needed.filter(lib => !allowedNeeded.has(lib));
  if (unexpectedNeeded.length) {
    problems.push(`links non-portable host libraries (${unexpectedNeeded.join(', ')})`);
  }

  if (problems.length) {
    throw new Error(
      `Linux portability check failed for ${label}: ${problems.join('; ')}. `
      + 'Build portable Linux release binaries in the pinned Debian 12 builder '
      + '(docker buildx build --build-context cli-source=. --target managed-release-artifacts -f apps/kernel/slice-linux-docker/docker/Dockerfile .) '
      + 'or on the release-bundle runner instead of packaging a host build.',
    );
  }
  return inspected;
}

if (typeof Bun === 'undefined' && process.argv[1] && import.meta.url === pathToFileURL(resolve(process.argv[1])).href) {
  let platform = 'linux-x64';
  let glibcFloor;
  let glibcxxFloor;
  let requireElf = false;
  const files = [];
  const args = process.argv.slice(2);
  for (let i = 0; i < args.length; i += 1) {
    const arg = args[i];
    if (arg === '--platform' || arg === '--glibc-floor' || arg === '--glibcxx-floor') {
      if (i + 1 >= args.length || args[i + 1].startsWith('--')) {
        process.stderr.write(`linux-elf-portability: ${arg} requires a value\n`);
        process.exit(2);
      }
      const value = args[++i];
      if (arg === '--platform') platform = value;
      else if (arg === '--glibc-floor') glibcFloor = value;
      else glibcxxFloor = value;
    } else if (arg === '--require-elf') { requireElf = true; }
    else if (arg.startsWith('--')) {
      process.stderr.write(`linux-elf-portability: unknown option ${arg}\n`);
      process.exit(2);
    } else {
      files.push(arg);
    }
  }
  if (!files.length) {
    process.stderr.write('usage: linux-elf-portability.mjs [--platform linux-x64|linux-arm64] [--glibc-floor X.Y] [--glibcxx-floor X.Y.Z] [--require-elf] <elf...>\n');
    process.exit(2);
  }
  try {
    const results = [];
    for (const file of files) {
      const inspected = await assertLinuxElfPortability(file, { platform, glibcFloor, glibcxxFloor, requireElf });
      results.push({
        file: basename(file),
        isElf: inspected.isElf,
        machine: inspected.machine ?? null,
        maxGlibc: inspected.maxGlibc ?? null,
        maxGlibcxx: inspected.maxGlibcxx ?? null,
        needed: inspected.needed ?? [],
      });
    }
    process.stdout.write(`${JSON.stringify({ platform, glibcFloor: glibcFloor ?? LINUX_ELF_CONTRACTS[platform].glibcFloor, glibcxxFloor: glibcxxFloor ?? LINUX_ELF_CONTRACTS[platform].glibcxxFloor, checked: results }, null, 2)}\n`);
  } catch (error) {
    process.stderr.write(`${error instanceof Error ? error.message : String(error)}\n`);
    process.exit(1);
  }
}
