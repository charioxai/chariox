#!/usr/bin/env node
// MP-08 / MP-10 / MP-11 (Row 1452): one Linux release must run across every supported Linux distro.
// Parses Linux ELF64 headers, dynamic entries, and GNU version requirements directly and refuses
// non-ELF files or host-built artifacts whose GLIBC/GLIBCXX symbols, machine architecture,
// DT_NEEDED libraries, or codec RPATH break cross-distro portability.
import { readFile } from 'node:fs/promises';
import { basename, resolve } from 'node:path';
import { pathToFileURL } from 'node:url';

const ELF_MAGIC = Buffer.from([0x7f, 0x45, 0x4c, 0x46]);
const ELFCLASS64 = 2;
const ELFDATA2LSB = 1;
const EM_X86_64 = 62;
const EM_AARCH64 = 183;
const SHT_STRTAB = 3;
const SHT_DYNAMIC = 6;
const SHT_GNU_VERNEED = 0x6ffffffe;
const DT_NULL = 0n;
const DT_NEEDED = 1n;
const DT_RPATH = 15n;
const DT_RUNPATH = 29n;

const MACHINE_NAMES = new Map([
  [EM_X86_64, 'Advanced Micro Devices X86-64'],
  [EM_AARCH64, 'AArch64'],
]);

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

function safeNumber(value, label) {
  if (value < 0n || value > BigInt(Number.MAX_SAFE_INTEGER)) {
    throw new Error(`malformed ELF64 ${label}`);
  }
  return Number(value);
}

function readCString(bytes, start, end, offset) {
  const pos = start + offset;
  if (pos < start || pos >= end) return '';
  let stop = pos;
  while (stop < end && bytes[stop] !== 0) stop += 1;
  return bytes.subarray(pos, stop).toString('utf8');
}

export function parseElfBuffer(bytes) {
  if (bytes.length < 4 || !bytes.subarray(0, 4).equals(ELF_MAGIC)) {
    return { isElf: false };
  }
  if (bytes.length < 16) {
    throw new Error('truncated ELF header');
  }
  const eiClass = bytes[4];
  const eiData = bytes[5];
  const elfClass = eiClass === ELFCLASS64 ? 'ELF64' : eiClass === 1 ? 'ELF32' : `class(${eiClass})`;
  const data = eiData === ELFDATA2LSB ? "2's complement, little endian" : eiData === 2 ? "2's complement, big endian" : `data(${eiData})`;
  if (eiClass !== ELFCLASS64 || eiData !== ELFDATA2LSB) {
    return {
      isElf: true,
      elfClass,
      data,
      machine: null,
      needed: [],
      rpath: null,
      runpath: null,
      maxGlibc: null,
      maxGlibcxx: null,
    };
  }
  if (bytes.length < 64) {
    throw new Error('truncated ELF64 header');
  }
  const eMachine = bytes.readUInt16LE(18);
  const machine = MACHINE_NAMES.get(eMachine) ?? `machine(${eMachine})`;
  const phoff = safeNumber(bytes.readBigUInt64LE(32), 'program header offset');
  const shoff = safeNumber(bytes.readBigUInt64LE(40), 'section header offset');
  const phentsize = bytes.readUInt16LE(54);
  const phnum = bytes.readUInt16LE(56);
  const shentsize = bytes.readUInt16LE(58);
  const shnum = bytes.readUInt16LE(60);

  const sections = [];
  if (shoff > 0 && shnum > 0) {
    if (shentsize < 64 || shoff + shnum * shentsize > bytes.length) {
      throw new Error('ELF64 section header table exceeds file length');
    }
    for (let i = 0; i < shnum; i += 1) {
      const base = shoff + i * shentsize;
      const shType = bytes.readUInt32LE(base + 4);
      const shOffset = safeNumber(bytes.readBigUInt64LE(base + 24), 'section offset');
      const shSize = safeNumber(bytes.readBigUInt64LE(base + 32), 'section size');
      const shLink = bytes.readUInt32LE(base + 40);
      const shInfo = bytes.readUInt32LE(base + 44);
      sections.push({ shType, shOffset, shSize, shLink, shInfo });
    }
  } else if (phoff > 0 && phnum > 0) {
    if (phentsize < 56 || phoff + phnum * phentsize > bytes.length) {
      throw new Error('ELF64 program header table exceeds file length');
    }
    for (let i = 0; i < phnum; i += 1) {
      if (bytes.readUInt32LE(phoff + i * phentsize) === 2) {
        throw new Error('ELF64 has PT_DYNAMIC without section headers; cannot verify symbol versions');
      }
    }
  }

  const getStrtab = (index) => {
    const sec = sections[index];
    if (!sec || sec.shType !== SHT_STRTAB || sec.shOffset + sec.shSize > bytes.length) {
      throw new Error(`ELF64 string table section ${index} is missing or out of bounds`);
    }
    return [sec.shOffset, sec.shOffset + sec.shSize];
  };

  const needed = [];
  let rpath = null;
  let runpath = null;
  const glibcVersions = [];
  const glibcxxVersions = [];

  for (const sec of sections) {
    if (sec.shType === SHT_DYNAMIC && sec.shSize > 0) {
      if (sec.shOffset + sec.shSize > bytes.length) {
        throw new Error('ELF64 SHT_DYNAMIC section exceeds file length');
      }
      const [strStart, strEnd] = getStrtab(sec.shLink);
      for (let off = sec.shOffset; off + 16 <= sec.shOffset + sec.shSize; off += 16) {
        const tag = bytes.readBigInt64LE(off);
        const val = bytes.readBigUInt64LE(off + 8);
        if (tag === DT_NULL) break;
        if (tag === DT_NEEDED) {
          needed.push(readCString(bytes, strStart, strEnd, safeNumber(val, 'DT_NEEDED')));
        } else if (tag === DT_RPATH) {
          rpath = readCString(bytes, strStart, strEnd, safeNumber(val, 'DT_RPATH'));
        } else if (tag === DT_RUNPATH) {
          runpath = readCString(bytes, strStart, strEnd, safeNumber(val, 'DT_RUNPATH'));
        }
      }
    } else if (sec.shType === SHT_GNU_VERNEED && sec.shSize > 0) {
      if (sec.shOffset + sec.shSize > bytes.length) {
        throw new Error('ELF64 SHT_GNU_VERNEED section exceeds file length');
      }
      const [strStart, strEnd] = getStrtab(sec.shLink);
      const secEnd = sec.shOffset + sec.shSize;
      let vnOff = sec.shOffset;
      const maxEntries = sec.shInfo > 0 ? sec.shInfo : Math.floor(sec.shSize / 16);
      for (let i = 0; i < maxEntries && vnOff + 16 <= secEnd; i += 1) {
        const vnCnt = bytes.readUInt16LE(vnOff + 2);
        const vnAux = bytes.readUInt32LE(vnOff + 8);
        const vnNext = bytes.readUInt32LE(vnOff + 12);
        let auxOff = vnOff + vnAux;
        for (let j = 0; j < vnCnt && auxOff + 16 <= secEnd; j += 1) {
          const vnaName = bytes.readUInt32LE(auxOff + 8);
          const vnaNext = bytes.readUInt32LE(auxOff + 12);
          const name = readCString(bytes, strStart, strEnd, vnaName);
          const match = /^(GLIBC|GLIBCXX)_([0-9]+(?:\.[0-9]+)*)$/.exec(name);
          if (match) {
            if (match[1] === 'GLIBC') glibcVersions.push(match[2]);
            else glibcxxVersions.push(match[2]);
          }
          if (vnaNext === 0) break;
          auxOff += vnaNext;
        }
        if (vnNext === 0) break;
        vnOff += vnNext;
      }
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
  const bytes = await readFile(resolved);
  return { ...parseElfBuffer(bytes), path: resolved };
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
    throw new Error(`Linux portability check failed for ${label}: not a Linux ELF binary (${filePath})`);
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
    } else if (arg === '--require-elf') {
      // ELF binaries are always required; kept as an accepted flag for CLI callers.
    } else if (arg.startsWith('--')) {
      process.stderr.write(`linux-elf-portability: unknown option ${arg}\n`);
      process.exit(2);
    } else {
      files.push(arg);
    }
  }
  if (!files.length) {
    process.stderr.write('usage: linux-elf-portability.mjs [--platform linux-x64|linux-arm64] [--glibc-floor X.Y] [--glibcxx-floor X.Y.Z] <elf...>\n');
    process.exit(2);
  }
  try {
    const results = [];
    for (const file of files) {
      const inspected = await assertLinuxElfPortability(file, { platform, glibcFloor, glibcxxFloor });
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
