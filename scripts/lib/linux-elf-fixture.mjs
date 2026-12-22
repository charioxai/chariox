// Minimal valid 64-bit little-endian Linux ELF64 fixtures for packaging unit tests.
// Produces genuine ELF64 binaries accepted by GNU readelf and linux-elf-portability.mjs
// on both Linux and macOS test hosts without requiring cross-compilers.
const MACHINES = {
  'linux-x64': 62,
  amd64: 62,
  'linux-arm64': 183,
  arm64: 183,
};

export function createMinimalLinuxElfFixture(platform = 'linux-x64', kind = 'executable', marker = '') {
  const machine = MACHINES[platform];
  if (!machine) throw new Error(`unsupported ELF fixture platform: ${platform}`);
  const markerBytes = marker ? Buffer.from(`${marker}\0`, 'utf8') : Buffer.alloc(0);

  if (kind !== 'codec') {
    const buf = Buffer.alloc(64 + markerBytes.length);
    buf.set([0x7f, 0x45, 0x4c, 0x46, 2, 1, 1, 0], 0);
    buf.writeUInt16LE(3, 16); // ET_DYN
    buf.writeUInt16LE(machine, 18);
    buf.writeUInt32LE(1, 20);
    buf.writeUInt16LE(64, 52); // e_ehsize
    markerBytes.copy(buf, 64);
    return buf;
  }

  const dynstr = Buffer.concat([Buffer.from('\0$ORIGIN\0', 'utf8'), markerBytes]);
  const shstrtab = Buffer.from('\0.dynstr\0.dynamic\0.shstrtab\0', 'utf8');
  const ehdrSize = 64;
  const phdrOff = 64;
  const phdrSize = 56;
  const phnum = 2;
  const dynstrOff = phdrOff + phdrSize * phnum;
  const dynamicOff = (dynstrOff + dynstr.length + 7) & ~7;
  const dynamicEntries = [
    [5n, BigInt(dynstrOff)],      // DT_STRTAB
    [10n, BigInt(dynstr.length)], // DT_STRSZ
    [15n, 1n],                    // DT_RPATH -> "$ORIGIN"
    [0n, 0n],                     // DT_NULL
  ];
  const dynamicSize = dynamicEntries.length * 16;
  const shstrOff = dynamicOff + dynamicSize;
  const shoff = (shstrOff + shstrtab.length + 7) & ~7;
  const shnum = 4;
  const shentsize = 64;
  const total = shoff + shnum * shentsize;

  const buf = Buffer.alloc(total);
  buf.set([0x7f, 0x45, 0x4c, 0x46, 2, 1, 1, 0], 0);
  buf.writeUInt16LE(3, 16); // ET_DYN
  buf.writeUInt16LE(machine, 18);
  buf.writeUInt32LE(1, 20);
  buf.writeBigUInt64LE(BigInt(phdrOff), 32);
  buf.writeBigUInt64LE(BigInt(shoff), 40);
  buf.writeUInt16LE(ehdrSize, 52);
  buf.writeUInt16LE(phdrSize, 54);
  buf.writeUInt16LE(phnum, 56);
  buf.writeUInt16LE(shentsize, 58);
  buf.writeUInt16LE(shnum, 60);
  buf.writeUInt16LE(3, 62); // e_shstrndx = 3

  // PT_LOAD
  buf.writeUInt32LE(1, phdrOff);
  buf.writeUInt32LE(5, phdrOff + 4);
  buf.writeBigUInt64LE(0n, phdrOff + 8);
  buf.writeBigUInt64LE(0n, phdrOff + 16);
  buf.writeBigUInt64LE(0n, phdrOff + 24);
  buf.writeBigUInt64LE(BigInt(total), phdrOff + 32);
  buf.writeBigUInt64LE(BigInt(total), phdrOff + 40);
  buf.writeBigUInt64LE(0x1000n, phdrOff + 48);

  // PT_DYNAMIC
  const p2 = phdrOff + phdrSize;
  buf.writeUInt32LE(2, p2);
  buf.writeUInt32LE(6, p2 + 4);
  buf.writeBigUInt64LE(BigInt(dynamicOff), p2 + 8);
  buf.writeBigUInt64LE(BigInt(dynamicOff), p2 + 16);
  buf.writeBigUInt64LE(BigInt(dynamicOff), p2 + 24);
  buf.writeBigUInt64LE(BigInt(dynamicSize), p2 + 32);
  buf.writeBigUInt64LE(BigInt(dynamicSize), p2 + 40);
  buf.writeBigUInt64LE(8n, p2 + 48);

  dynstr.copy(buf, dynstrOff);
  dynamicEntries.forEach(([tag, val], idx) => {
    buf.writeBigInt64LE(tag, dynamicOff + idx * 16);
    buf.writeBigUInt64LE(val, dynamicOff + idx * 16 + 8);
  });
  shstrtab.copy(buf, shstrOff);

  // Section 1: .dynstr
  const s1 = shoff + 64;
  buf.writeUInt32LE(1, s1);
  buf.writeUInt32LE(3, s1 + 4);
  buf.writeBigUInt64LE(2n, s1 + 8);
  buf.writeBigUInt64LE(BigInt(dynstrOff), s1 + 16);
  buf.writeBigUInt64LE(BigInt(dynstrOff), s1 + 24);
  buf.writeBigUInt64LE(BigInt(dynstr.length), s1 + 32);
  buf.writeBigUInt64LE(1n, s1 + 48);

  // Section 2: .dynamic
  const s2 = shoff + 128;
  buf.writeUInt32LE(9, s2);
  buf.writeUInt32LE(6, s2 + 4);
  buf.writeBigUInt64LE(3n, s2 + 8);
  buf.writeBigUInt64LE(BigInt(dynamicOff), s2 + 16);
  buf.writeBigUInt64LE(BigInt(dynamicOff), s2 + 24);
  buf.writeBigUInt64LE(BigInt(dynamicSize), s2 + 32);
  buf.writeUInt32LE(1, s2 + 40);
  buf.writeBigUInt64LE(8n, s2 + 48);
  buf.writeBigUInt64LE(16n, s2 + 56);

  // Section 3: .shstrtab
  const s3 = shoff + 192;
  buf.writeUInt32LE(18, s3);
  buf.writeUInt32LE(3, s3 + 4);
  buf.writeBigUInt64LE(BigInt(shstrOff), s3 + 24);
  buf.writeBigUInt64LE(BigInt(shstrtab.length), s3 + 32);
  buf.writeBigUInt64LE(1n, s3 + 48);

  return buf;
}
