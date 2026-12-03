// Predecessor App Tab cutover barrier (L17 -> L18):
// Prevents unsaved draft loss across legacy App Tab -> Chariox Desktop upgrades
// by fencing new Tab and edit admission, settling in-flight opens before
// inventorying, protecting outgoing documents before Page.navigate/Page.reload,
// pinning foreground and background Tabs against idle retirement, directly
// inventorying persisted Chromium LocalStorage and IndexedDB profile stores
// without initializing any legacy App view, committing verified migration-exempt
// recovery copies, and requiring verified save/export/discard resolutions.
import { createHash, randomUUID } from "node:crypto";
import { mkdir, open as openFile, readdir, readFile, rename, rm, stat } from "node:fs/promises";
import { dirname, isAbsolute, join } from "node:path";
import { BrowserControllerError } from "./browser-controller-cdp.mjs";

const DEFAULT_CAPTURE_TIMEOUT_MS = 5_000;
const DEFAULT_LEASE_TTL_MS = 300_000;
const MAX_ABORTED_OPERATIONS = 256;
const MAX_DRAFT_BYTES = 2 * 1024 * 1024;
const LEVELDB_MAGIC_LO = 0x8b80fb57;
const LEVELDB_MAGIC_HI = 0xdb477524;
const ALLOWED_CUTOVER_AGENT_CALLS = new Set(["state", "registrations", "changes", "clear_confirmation"]);
const ALLOWED_CUTOVER_CALL_METHODS = new Set([
  "view_state", "view_changes", "view_actions", "view_account",
  "write_file",
  "save_draft", "export_document", "export_scene", "export_workbook",
  "save", "save_document", "save_scene", "save_workbook",
]);

function sha256Hex(buffer) {
  return createHash("sha256").update(buffer).digest("hex");
}

async function atomicWriteFsyncAndVerify(filePath, content) {
  if (!filePath || !isAbsolute(filePath)) {
    throw new BrowserControllerError("app_cutover_recovery_unavailable", "Cutover recovery path must be absolute");
  }
  await mkdir(dirname(filePath), { recursive: true, mode: 0o700 });
  const tempPath = `${filePath}.${process.pid}.${randomUUID()}.tmp`;
  const data = Buffer.isBuffer(content) ? content : Buffer.from(String(content), "utf8");
  const expectedSha = sha256Hex(data);
  const handle = await openFile(tempPath, "wx", 0o600);
  try {
    await handle.writeFile(data);
    await handle.sync();
  } catch (error) {
    await handle.close().catch(() => {});
    await rm(tempPath, { force: true }).catch(() => {});
    throw error;
  }
  await handle.close();
  await rename(tempPath, filePath);
  const readBack = await readFile(filePath);
  if (sha256Hex(readBack) !== expectedSha) {
    throw new BrowserControllerError("app_cutover_recovery_corrupt", "Cutover recovery copy failed read-back verification");
  }
  return { bytes: data.byteLength, sha256: expectedSha };
}

function readVarint(buf, offset) {
  let result = 0;
  let shift = 0;
  let pos = offset;
  while (pos < buf.length && shift <= 35) {
    const byte = buf[pos++];
    result += (byte & 0x7f) * (2 ** shift);
    if ((byte & 0x80) === 0) return { value: result, next: pos };
    shift += 7;
  }
  throw new Error("corrupt LevelDB varint");
}

function snappyDecompress(input) {
  const { value: uncompressedLen, next: start } = readVarint(input, 0);
  if (uncompressedLen > 32 * 1024 * 1024) throw new Error("Snappy block exceeds 32 MiB bound");
  const out = Buffer.allocUnsafe(uncompressedLen);
  let inPos = start;
  let outPos = 0;
  while (inPos < input.length) {
    const tag = input[inPos++];
    const type = tag & 0x03;
    if (type === 0) {
      let len = (tag >>> 2) + 1;
      if (len > 60) {
        const extraBytes = len - 60;
        if (inPos + extraBytes > input.length) throw new Error("truncated Snappy literal length");
        len = 0;
        for (let i = 0; i < extraBytes; i++) len += input[inPos++] * (2 ** (8 * i));
        len += 1;
      }
      if (inPos + len > input.length || outPos + len > uncompressedLen) throw new Error("truncated Snappy literal");
      input.copy(out, outPos, inPos, inPos + len);
      inPos += len;
      outPos += len;
    } else {
      let len;
      let offset;
      if (type === 1) {
        if (inPos >= input.length) throw new Error("truncated Snappy copy-1");
        len = ((tag >>> 2) & 0x07) + 4;
        offset = ((tag & 0xe0) << 3) | input[inPos++];
      } else if (type === 2) {
        if (inPos + 2 > input.length) throw new Error("truncated Snappy copy-2");
        len = (tag >>> 2) + 1;
        offset = input.readUInt16LE(inPos);
        inPos += 2;
      } else {
        if (inPos + 4 > input.length) throw new Error("truncated Snappy copy-4");
        len = (tag >>> 2) + 1;
        offset = input.readUInt32LE(inPos);
        inPos += 4;
      }
      if (offset === 0 || offset > outPos || outPos + len > uncompressedLen) throw new Error("invalid Snappy back-reference");
      for (let i = 0; i < len; i++) out[outPos + i] = out[outPos - offset + i];
      outPos += len;
    }
  }
  if (outPos !== uncompressedLen) throw new Error("Snappy decompressed length mismatch");
  return out;
}

function parseLevelDbBlock(buf) {
  if (buf.length < 4) throw new Error("corrupt LevelDB block");
  const numRestarts = buf.readUInt32LE(buf.length - 4);
  const limit = buf.length - 4 - numRestarts * 4;
  if (limit < 0) throw new Error("corrupt LevelDB restart array");
  const entries = [];
  let pos = 0;
  let lastKey = Buffer.alloc(0);
  while (pos < limit) {
    const shared = readVarint(buf, pos);
    const nonShared = readVarint(buf, shared.next);
    const valueLen = readVarint(buf, nonShared.next);
    pos = valueLen.next;
    if (shared.value > lastKey.length || pos + nonShared.value + valueLen.value > limit) {
      throw new Error("corrupt LevelDB block entry");
    }
    const key = Buffer.concat([lastKey.subarray(0, shared.value), buf.subarray(pos, pos + nonShared.value)]);
    pos += nonShared.value;
    const value = buf.subarray(pos, pos + valueLen.value);
    pos += valueLen.value;
    lastKey = key;
    entries.push({ key, value });
  }
  return entries;
}

function readLevelDbHandleBlock(fileBuf, offset, size) {
  if (offset + size + 5 > fileBuf.length) throw new Error("LevelDB block handle out of range");
  const raw = fileBuf.subarray(offset, offset + size);
  const compressionType = fileBuf[offset + size];
  if (compressionType === 0) return raw;
  if (compressionType === 1) return snappyDecompress(raw);
  throw new Error(`unsupported LevelDB compression type ${compressionType}`);
}

function parseLevelDbTable(fileBuf) {
  if (fileBuf.length < 48) throw new Error("corrupt LevelDB table (smaller than 48-byte footer)");
  const footer = fileBuf.subarray(fileBuf.length - 48);
  const magicLo = footer.readUInt32LE(40);
  const magicHi = footer.readUInt32LE(44);
  if (magicLo !== LEVELDB_MAGIC_LO || magicHi !== LEVELDB_MAGIC_HI) {
    throw new Error("corrupt LevelDB table magic");
  }
  const metaOff = readVarint(footer, 0);
  const metaSize = readVarint(footer, metaOff.next);
  const idxOff = readVarint(footer, metaSize.next);
  const idxSize = readVarint(footer, idxOff.next);
  const indexBlock = readLevelDbHandleBlock(fileBuf, idxOff.value, idxSize.value);
  const indexEntries = parseLevelDbBlock(indexBlock);
  const records = [];
  for (const idx of indexEntries) {
    const dataOff = readVarint(idx.value, 0);
    const dataSize = readVarint(idx.value, dataOff.next);
    const dataBlock = readLevelDbHandleBlock(fileBuf, dataOff.value, dataSize.value);
    for (const entry of parseLevelDbBlock(dataBlock)) {
      if (entry.key.length < 8) continue;
      const userKey = entry.key.subarray(0, entry.key.length - 8);
      const tagBuf = entry.key.subarray(entry.key.length - 8);
      const valueType = tagBuf[0];
      const seq = Number(tagBuf.readBigUInt64LE(0) >> 8n);
      records.push({ seq, type: valueType, key: userKey, value: entry.value });
    }
  }
  return records;
}

function parseLevelDbLog(fileBuf) {
  const BLOCK_SIZE = 32768;
  const records = [];
  let fragments = [];
  let blockStart = 0;
  while (blockStart < fileBuf.length) {
    const blockEnd = Math.min(blockStart + BLOCK_SIZE, fileBuf.length);
    let pos = blockStart;
    while (pos + 7 <= blockEnd) {
      const length = fileBuf.readUInt16LE(pos + 4);
      const type = fileBuf[pos + 6];
      if (type === 0 && length === 0) break; // zero-padded block trailer
      pos += 7;
      if (pos + length > blockEnd) throw new Error("corrupt LevelDB WAL record");
      const chunk = fileBuf.subarray(pos, pos + length);
      pos += length;
      let batch = null;
      if (type === 1) { // FULL
        fragments = [];
        batch = chunk;
      } else if (type === 2) { // FIRST
        fragments = [chunk];
      } else if (type === 3) { // MIDDLE
        fragments.push(chunk);
      } else if (type === 4) { // LAST
        fragments.push(chunk);
        batch = Buffer.concat(fragments);
        fragments = [];
      } else {
        throw new Error(`unknown LevelDB WAL record type ${type}`);
      }
      if (batch && batch.length >= 12) {
        let seq = Number(batch.readBigUInt64LE(0));
        const count = batch.readUInt32LE(8);
        let bpos = 12;
        for (let i = 0; i < count && bpos < batch.length; i++) {
          const op = batch[bpos++];
          const klen = readVarint(batch, bpos);
          const key = batch.subarray(klen.next, klen.next + klen.value);
          bpos = klen.next + klen.value;
          if (op === 1) {
            const vlen = readVarint(batch, bpos);
            const value = batch.subarray(vlen.next, vlen.next + vlen.value);
            bpos = vlen.next + vlen.value;
            records.push({ seq: seq++, type: 1, key, value });
          } else if (op === 0) {
            records.push({ seq: seq++, type: 0, key, value: Buffer.alloc(0) });
          } else {
            throw new Error(`unknown LevelDB WriteBatch op ${op}`);
          }
        }
      }
    }
    blockStart += BLOCK_SIZE;
  }
  return records;
}

/**
 * Replays all `.ldb`/`.sst` and `.log` records in a Chromium LevelDB directory
 * in sequence-number order and returns a Map of live key hex -> { key, value }.
 */
async function readLevelDbLiveEntries(dirPath) {
  let entries;
  try {
    entries = await readdir(dirPath, { withFileTypes: true });
  } catch (error) {
    if (error?.code === "ENOENT") return null;
    throw new Error(`predecessor LevelDB directory unreadable (${dirPath}): ${error?.message ?? error}`);
  }
  const allRecords = [];
  for (const entry of entries.sort((a, b) => a.name.localeCompare(b.name))) {
    if (!entry.isFile()) continue;
    const full = join(dirPath, entry.name);
    if (entry.name.endsWith(".ldb") || entry.name.endsWith(".sst")) {
      const buf = await readFile(full);
      if (buf.length > 0) allRecords.push(...parseLevelDbTable(buf));
    } else if (entry.name.endsWith(".log")) {
      const buf = await readFile(full);
      if (buf.length > 0) allRecords.push(...parseLevelDbLog(buf));
    }
  }
  allRecords.sort((a, b) => a.seq - b.seq);
  const live = new Map();
  for (const record of allRecords) {
    const id = record.key.toString("hex");
    if (record.type === 1) live.set(id, { key: record.key, value: record.value });
    else if (record.type === 0) live.delete(id);
  }
  return live;
}

function decodeChromiumString(buf) {
  if (!buf || buf.length === 0) return "";
  const encoding = buf[0];
  const body = buf.subarray(1);
  // Chromium DOMStorage tags: 0 = UTF-16LE, 1 = 8-bit Latin-1 (ISO-8859-1, NOT UTF-8).
  if (encoding === 1) return body.toString("latin1");
  if (encoding === 0) return body.toString("utf16le");
  return buf.toString("utf8");
}

function canonicalJson(value) {
  if (value === null || typeof value !== "object") return JSON.stringify(value);
  if (Array.isArray(value)) return `[${value.map((item) => canonicalJson(item)).join(",")}]`;
  const keys = Object.keys(value).sort();
  const pairs = [];
  for (const key of keys) {
    if (value[key] === undefined) continue;
    pairs.push(`${JSON.stringify(key)}:${canonicalJson(value[key])}`);
  }
  return `{${pairs.join(",")}}`;
}

function sha256CanonicalJson(value) {
  return sha256Hex(Buffer.from(canonicalJson(value), "utf8"));
}

function extractRevisionFromPayload(value, depth = 0) {
  if (depth > 4 || value === null || value === undefined) return null;
  if (typeof value === "string") {
    const trimmed = value.trim();
    if (trimmed.startsWith("{")) {
      try {
        return extractRevisionFromPayload(JSON.parse(trimmed), depth + 1);
      } catch {}
    }
    return null;
  }
  if (typeof value === "object" && !Array.isArray(value)) {
    const rev = value.baseRevision ?? value.base_revision ?? value.revision ?? value.base ?? null;
    if (rev !== null && rev !== undefined && (typeof rev === "string" || typeof rev === "number")) {
      return String(rev);
    }
    for (const nested of Object.values(value)) {
      const found = extractRevisionFromPayload(nested, depth + 1);
      if (found !== null) return found;
    }
  }
  return null;
}

const UNIVER_DRAFT_META_KEYS = new Set([
  "workbook",
  "base",
  "baseVersion",
  "baseRevision",
  "base_revision",
]);

const UNIVER_SAVE_FILE_KEYS = new Set([
  "format",
  "version",
  "workbook",
]);

function isUniverDraftStorageKey(key) {
  return key === "chariox.univer.draft"
    || (typeof key === "string" && key.startsWith("chariox.univer.draft."));
}

function canonicalizeJsonNumberToken(raw) {
  const m = /^(-?)(\d+)(?:\.(\d+))?(?:[eE]([+-]?\d+))?$/.exec(raw);
  if (!m) throw new Error(`invalid JSON number token: ${raw}`);
  const [, sign, intPart, fracPart = "", expPart = "0"] = m;
  let combined = intPart + fracPart;
  combined = combined.replace(/^0+/, "");
  if (!combined) return "0";
  const withoutTrailingZeros = combined.replace(/0+$/, "");
  const trailingZeros = BigInt(combined.length - withoutTrailingZeros.length);
  const exp = BigInt(expPart) - BigInt(fracPart.length) + trailingZeros;
  return `${sign}${withoutTrailingZeros}e${exp.toString()}`;
}

/**
 * Lossless RFC 8259 JSON parser that preserves arbitrary-precision numeric tokens
 * without IEEE-754 Number rounding (so distinct 64-bit IDs like 9007199254740993
 * and 9007199254740992 never collide under canonical hashing).
 */
function parseLosslessJson(text) {
  if (typeof text !== "string") return null;
  const len = text.length;
  let pos = 0;
  const skipWs = () => {
    while (pos < len) {
      const c = text.charCodeAt(pos);
      if (c === 0x20 || c === 0x09 || c === 0x0a || c === 0x0d) pos += 1;
      else break;
    }
  };
  const parseString = () => {
    const start = pos;
    pos += 1; // '"'
    while (pos < len) {
      const c = text.charCodeAt(pos);
      if (c === 0x5c) { // '\\'
        pos += 2;
        continue;
      }
      if (c === 0x22) { // '"'
        pos += 1;
        return JSON.parse(text.slice(start, pos));
      }
      if (c < 0x20) throw new Error("invalid control char in JSON string");
      pos += 1;
    }
    throw new Error("unterminated JSON string");
  };
  const parseValue = (depth) => {
    if (depth > 128) throw new Error("JSON nesting limit exceeded");
    skipWs();
    if (pos >= len) throw new Error("unexpected EOF");
    const c = text[pos];
    if (c === "{") {
      pos += 1;
      skipWs();
      const entries = new Map();
      if (pos < len && text[pos] === "}") {
        pos += 1;
        return { kind: "object", entries };
      }
      while (true) {
        skipWs();
        if (pos >= len || text[pos] !== '"') throw new Error("expected object key");
        const key = parseString();
        skipWs();
        if (pos >= len || text[pos] !== ":") throw new Error("expected colon");
        pos += 1;
        const val = parseValue(depth + 1);
        entries.set(key, val);
        skipWs();
        if (pos < len && text[pos] === ",") {
          pos += 1;
          continue;
        }
        if (pos < len && text[pos] === "}") {
          pos += 1;
          return { kind: "object", entries };
        }
        throw new Error("expected ',' or '}'");
      }
    }
    if (c === "[") {
      pos += 1;
      skipWs();
      const items = [];
      if (pos < len && text[pos] === "]") {
        pos += 1;
        return { kind: "array", items };
      }
      while (true) {
        items.push(parseValue(depth + 1));
        skipWs();
        if (pos < len && text[pos] === ",") {
          pos += 1;
          continue;
        }
        if (pos < len && text[pos] === "]") {
          pos += 1;
          return { kind: "array", items };
        }
        throw new Error("expected ',' or ']'");
      }
    }
    if (c === '"') return { kind: "string", value: parseString() };
    if (c === "t" && text.startsWith("true", pos)) { pos += 4; return { kind: "boolean", value: true }; }
    if (c === "f" && text.startsWith("false", pos)) { pos += 5; return { kind: "boolean", value: false }; }
    if (c === "n" && text.startsWith("null", pos)) { pos += 4; return { kind: "null" }; }
    const numMatch = /^-?(?:0|[1-9]\d*)(?:\.\d+)?(?:[eE][+-]?\d+)?/.exec(text.slice(pos));
    if (numMatch) {
      pos += numMatch[0].length;
      return { kind: "number", canonical: canonicalizeJsonNumberToken(numMatch[0]) };
    }
    throw new Error("unexpected JSON token");
  };
  try {
    const node = parseValue(0);
    skipWs();
    if (pos !== len) return null;
    return node;
  } catch {
    return null;
  }
}

function canonicalizeLosslessJsonNode(node) {
  switch (node.kind) {
    case "null": return "null";
    case "boolean": return node.value ? "true" : "false";
    case "string": return JSON.stringify(node.value);
    case "number": return node.canonical;
    case "array": return `[${node.items.map(canonicalizeLosslessJsonNode).join(",")}]`;
    case "object": {
      const sorted = [...node.entries.entries()].sort(([a], [b]) => (a < b ? -1 : a > b ? 1 : 0));
      return `{${sorted.map(([k, v]) => `${JSON.stringify(k)}:${canonicalizeLosslessJsonNode(v)}`).join(",")}}`;
    }
    default: throw new Error(`unknown lossless JSON node kind: ${node.kind}`);
  }
}

function sha256LosslessJsonNode(node) {
  return sha256Hex(Buffer.from(canonicalizeLosslessJsonNode(node), "utf8"));
}

function extractSemanticDigestsFromJsonText(
  rawText,
  out,
  { allowUniverDraftProjection = false, allowUniverSaveProjection = false } = {},
) {
  const node = parseLosslessJson(rawText);
  if (!node || node.kind !== "object") return;
  out.add(sha256LosslessJsonNode(node));
  // Require whole-record equivalence (without IEEE-754 number rounding) for generic drafts and
  // saves; only project `workbook` under a tagged digest when BOTH sides match shipped Univer:
  // - draft side: Univer's `chariox.univer.draft*` key with `{ base/baseVersion/baseRevision, workbook }`
  // - save side: `save_workbook` committing `{ format: "chariox-univer-workbook", version: 1, workbook }`
  const wbNode = node.entries.get("workbook");
  if (
    allowUniverDraftProjection
    && wbNode?.kind === "object"
    && [...node.entries.keys()].every((k) => UNIVER_DRAFT_META_KEYS.has(k))
  ) {
    out.add(`univer-workbook:${sha256LosslessJsonNode(wbNode)}`);
  }
  const fmtNode = node.entries.get("format");
  const verNode = node.entries.get("version");
  if (
    allowUniverSaveProjection
    && fmtNode?.kind === "string"
    && fmtNode.value === "chariox-univer-workbook"
    && verNode?.kind === "number"
    && verNode.canonical === "1e0"
    && wbNode?.kind === "object"
    && [...node.entries.keys()].every((k) => UNIVER_SAVE_FILE_KEYS.has(k))
  ) {
    out.add(`univer-workbook:${sha256LosslessJsonNode(wbNode)}`);
  }
}

function extractSemanticDigestsFromDraftPayload(payload) {
  const digests = new Set();
  if (typeof payload === "string") {
    digests.add(sha256Hex(Buffer.from(payload, "utf8")));
    extractSemanticDigestsFromJsonText(payload, digests);
    return [...digests];
  }
  if (!payload || typeof payload !== "object" || Array.isArray(payload)) return [];
  // Live-Tab capture wraps { localStorage, formDrafts, indexedDB? }. Only derive a single-document
  // semantic digest when there are no separate dirty formDrafts or App-owned indexedDB drafts and
  // exactly one localStorage draft entry, so a workbook-only save cannot attest unrelated
  // form or IndexedDB edits.
  if (Object.hasOwn(payload, "localStorage") || Object.hasOwn(payload, "formDrafts") || Object.hasOwn(payload, "indexedDB")) {
    const formDrafts = payload.formDrafts && typeof payload.formDrafts === "object" ? payload.formDrafts : {};
    const hasFormDrafts = Object.values(formDrafts).some(
      (entry) => entry && typeof entry === "object" && Object.keys(entry).length > 0,
    );
    const idbDrafts = payload.indexedDB && typeof payload.indexedDB === "object" ? payload.indexedDB : null;
    const hasIndexedDbDrafts = Array.isArray(idbDrafts)
      ? idbDrafts.length > 0
      : Boolean(idbDrafts && Object.keys(idbDrafts).length > 0);
    if (hasFormDrafts || hasIndexedDbDrafts) return [];
    const ls = payload.localStorage && typeof payload.localStorage === "object" ? payload.localStorage : {};
    const lsEntries = Object.entries(ls).filter(([, v]) => typeof v === "string");
    if (lsEntries.length === 1) {
      const [storageKey, raw] = lsEntries[0];
      digests.add(sha256Hex(Buffer.from(raw, "utf8")));
      extractSemanticDigestsFromJsonText(raw, digests, {
        allowUniverDraftProjection: isUniverDraftStorageKey(storageKey),
      });
    }
    return [...digests];
  }
  // Disk LocalStorage profile drafts store a plain { [storageKey]: rawString } map.
  // When there is exactly one string value, unwrap it identically to live localStorage.
  const entries = Object.entries(payload);
  if (entries.length === 1 && typeof entries[0][1] === "string") {
    const [storageKey, raw] = entries[0];
    digests.add(sha256Hex(Buffer.from(raw, "utf8")));
    extractSemanticDigestsFromJsonText(raw, digests, {
      allowUniverDraftProjection: isUniverDraftStorageKey(storageKey),
    });
  }
  extractSemanticDigestsFromJsonText(JSON.stringify(payload), digests);
  return [...digests];
}

function extractSemanticDigestsFromCommittedBytes(bytes, { method = null } = {}) {
  const digests = new Set([sha256Hex(bytes)]);
  extractSemanticDigestsFromJsonText(bytes.toString("utf8"), digests, {
    allowUniverSaveProjection: method === "save_workbook",
  });
  return [...digests];
}

function extractTopLevelDocumentKey(parsed) {
  if (!parsed || typeof parsed !== "object" || Array.isArray(parsed)) return null;
  // Univer persists a single durable workbook per installation under backend state key
  // `workbook` regardless of the embedded `workbook.id`: bind all Univer workbooks to
  // that single installation slot so saving a new workbook with a distinct ID always
  // supersedes earlier Univer drafts and recovery copies.
  if (parsed.workbook && typeof parsed.workbook === "object" && !Array.isArray(parsed.workbook)) {
    return "slot:workbook";
  }
  const explicitKey = [parsed.documentKey, parsed.document_key].find(
    (v) => typeof v === "string" && v.trim(),
  );
  if (explicitKey) {
    const trimmed = explicitKey.trim();
    return trimmed.startsWith("slot:") || trimmed.startsWith("document:")
      ? trimmed
      : `document:${trimmed}`;
  }
  const explicitId = [
    parsed.document && typeof parsed.document === "object" ? parsed.document.id : null,
    parsed.documentId,
    parsed.document_id,
    parsed.docId,
    parsed.doc_id,
    parsed.sceneId,
    parsed.scene_id,
    parsed.noteId,
    parsed.note_id,
    parsed.entityId,
    parsed.entity_id,
    parsed.fileId,
    parsed.file_id,
  ].find((v) => typeof v === "string" && v.trim());
  if (explicitId) {
    return `document:${explicitId.trim()}`;
  }
  return null;
}

function extractDocumentKeyFromJsonValue(parsed, depth = 0) {
  if (depth > 4 || !parsed || typeof parsed !== "object" || Array.isArray(parsed)) return null;
  const topLevel = extractTopLevelDocumentKey(parsed);
  if (topLevel) return topLevel;
  for (const key of Object.keys(parsed)) {
    const val = parsed[key];
    if (typeof val === "string" && val.trim().startsWith("{")) {
      try {
        const nested = extractDocumentKeyFromJsonValue(JSON.parse(val), depth + 1);
        if (nested) return nested;
      } catch {}
    } else if (
      val
      && typeof val === "object"
      && !Array.isArray(val)
      && (key === "localStorage" || key === "payload" || key === "document" || key === "content" || key === "snapshot" || key === "scene")
    ) {
      const nested = extractDocumentKeyFromJsonValue(val, depth + 1);
      if (nested) return nested;
    }
  }
  return null;
}

function extractDocumentKeyFromPayload(payload) {
  if (typeof payload === "string") {
    try {
      return extractDocumentKeyFromJsonValue(JSON.parse(payload));
    } catch {
      return null;
    }
  }
  return extractDocumentKeyFromJsonValue(payload);
}

function extractDocumentKeyFromCommittedBytes(bytes, params = {}, method = null) {
  if (method === "save_workbook" || (typeof params?.name === "string" && params.name.endsWith(".univer.json"))) {
    return "slot:workbook";
  }
  // Shared target-identity precedence with `app_cutover_runtime.rs::extract_document_key_from_call`:
  // 1. Operation-level target identity directly on `params` (explicit document keys, then `params.id`)
  // 2. Nested payload/content/bytes ONLY when the operation supplied no top-level target identity.
  const topLevelTarget = extractTopLevelDocumentKey(params);
  if (topLevelTarget) return topLevelTarget;
  if (typeof params?.id === "string" && params.id.trim()) {
    return `document:${params.id.trim()}`;
  }
  const fromNestedParams = extractDocumentKeyFromJsonValue(params);
  if (fromNestedParams) return fromNestedParams;
  try {
    const fromJson = extractDocumentKeyFromJsonValue(JSON.parse(bytes.toString("utf8")));
    if (fromJson) return fromJson;
  } catch {}
  return null;
}

function isBaseRevisionCompatibleWithSaved(baseRevision, savedRevision) {
  if (baseRevision === null || baseRevision === undefined || savedRevision === null || savedRevision === undefined) {
    return true;
  }
  const baseStr = String(baseRevision).trim();
  const savedStr = String(savedRevision).trim();
  if (/^\d+$/.test(baseStr) && /^\d+$/.test(savedStr)) {
    return Number(baseStr) <= Number(savedStr);
  }
  return true;
}

const CUTOVER_DRAFT_INDEX_KEY = "chariox.cutover.draft-keys.v1";
const CUTOVER_PREFERENCE_INDEX_KEY = "chariox.cutover.preference-keys.v1";
const REGISTERED_DRAFT_STORAGE_KEY_RE = /^chariox\.(?:[a-z0-9-]+\.)*(?:form-)?draft(?:[.:].*)?$/i;
const ORDINARY_PREFERENCE_KEY_RE = /^(?:(?:chariox\.ui\.|ui\.|app\.ui\.)?[a-z0-9_.-]*(?:theme|color[-_]?scheme|dark[-_]?mode|locale|lang|language|sidebar(?:[-_]?width|[-_]?collapsed|[-_]?open)?|panel(?:[-_]?width|[-_]?collapsed|[-_]?open)?|layout|zoom|font[-_]?size|density|collapsed|expanded|sort[-_]?order|view[-_]?mode|prefs?|preferences?|settings?))$/i;
const DRAFT_HINT_KEY_RE = /(?:draft|unsaved|editor|document|workbook|backup|recovery)/i;

export function isRegisteredDraftStorageKey(key) {
  return typeof key === "string" && REGISTERED_DRAFT_STORAGE_KEY_RE.test(key);
}

export function isOrdinaryPreferenceEntry(key, value) {
  if (typeof key !== "string" || typeof value !== "string") return false;
  if (DRAFT_HINT_KEY_RE.test(key) || !ORDINARY_PREFERENCE_KEY_RE.test(key)) return false;
  const trimmed = value.trim();
  if (!trimmed || trimmed.length > 64 || /[\r\n]/.test(trimmed)) return false;
  if (trimmed.startsWith("{") || trimmed.startsWith("[")) return false;
  return true;
}

function normalizeDraftRecord(raw, fallback) {
  if (!raw || typeof raw !== "object") return null;
  const payload = raw.payload ?? raw.data ?? raw.value ?? null;
  const dirty = Boolean(raw.dirty ?? (payload != null && payload !== "" && JSON.stringify(payload) !== "{}"));
  if (!dirty && payload == null) return null;
  const encoded = typeof payload === "string"
    ? Buffer.from(payload, "utf8")
    : Buffer.from(JSON.stringify(payload ?? {}), "utf8");
  if (encoded.byteLength > MAX_DRAFT_BYTES) {
    throw new BrowserControllerError("app_cutover_draft_too_large", "App draft exceeds the 2 MiB cutover recovery limit");
  }
  const revision = raw.baseRevision ?? raw.base_revision ?? raw.revision ?? extractRevisionFromPayload(payload);
  return {
    dirty,
    entityId: String(raw.entityId ?? raw.entity_id ?? fallback.entityId ?? "default"),
    origin: String(raw.origin ?? fallback.origin ?? ""),
    installation: String(raw.installation ?? fallback.installation ?? ""),
    baseRevision: revision === null || revision === undefined ? null : String(revision),
    payloadBytes: encoded,
    sha256: sha256Hex(encoded),
    semanticDigests: extractSemanticDigestsFromDraftPayload(payload),
    documentKey: raw.documentKey ?? extractDocumentKeyFromPayload(payload),
    storageKey: raw.storageKey ?? raw.key ?? null,
  };
}

function parseAppOriginLabel(origin) {
  const match = /^https:\/\/app\.([a-z0-9-]+)\.invalid$/i.exec(String(origin ?? ""));
  return match ? match[1] : null;
}

/**
 * Direct predecessor-profile Chromium storage draft reader.
 * Reads BOTH:
 * 1. Chromium LocalStorage LevelDB (`Default/Local Storage/leveldb`) for all
 *    `https://app.<label>.invalid` origins (including Univer workbook drafts).
 * 2. Chromium IndexedDB LevelDB (`Default/IndexedDB/https_app.<label>.invalid_0.indexeddb.leveldb`)
 *    written by `browser-app-drafts.mjs` (`chariox-form-drafts`).
 * 3. Any explicit `app-web-storage-drafts/*.json` directory if present.
 * Never launches or initializes any legacy App view. Throws on unreadable
 * profile directories or corrupt LevelDB/JSON records so cutover holds.
 */
/**
 * Decodes a real Chromium IndexedDB LevelDB ObjectStoreDataKey string key.
 * Chromium (`indexed_db_leveldb_coding.cc`) encodes ObjectStoreDataKey as:
 *   keyPrefix(databaseId, objectStoreId, indexId=1) + encodedIDBKey
 * where a string IDBKey is: type=0x01 (`kIndexedDBKeyStringTypeByte`) +
 * varint(utf16CodeUnitCount) + UTF-16BE bytes.
 * Returns the decoded string if this key is an ObjectStoreDataKey with a string IDBKey,
 * or null for metadata / ExistsEntryKey (indexId=2) / non-string keys.
 */
export function parseChromiumIdbRecordKey(buf) {
  if (!Buffer.isBuffer(buf) || buf.length < 5) return null;
  // Chromium KeyPrefix header byte: bits 5..7 = db_id_bytes-1, bits 2..4 = os_id_bytes-1, bits 0..1 = idx_id_bytes-1.
  const first = buf[0];
  const dbBytes = ((first >> 5) & 0x07) + 1;
  const osBytes = ((first >> 2) & 0x07) + 1;
  const idxBytes = (first & 0x03) + 1;
  const prefixLen = 1 + dbBytes + osBytes + idxBytes;
  if (prefixLen >= buf.length || dbBytes > 8 || osBytes > 8 || idxBytes > 4) return null;
  let dbId = 0n;
  for (let i = 0; i < dbBytes; i++) dbId = (dbId << 8n) | BigInt(buf[1 + i]);
  let osId = 0n;
  for (let i = 0; i < osBytes; i++) osId = (osId << 8n) | BigInt(buf[1 + dbBytes + i]);
  let idxId = 0n;
  for (let i = 0; i < idxBytes; i++) idxId = (idxId << 8n) | BigInt(buf[1 + dbBytes + osBytes + i]);
  // ObjectStoreDataIndexId === 1, BlobEntryIndexId === 3; dbId === 0 or osId === 0 are metadata.
  if (dbId === 0n || osId === 0n || (idxId !== 1n && idxId !== 3n)) return null;
  const encodedKeyHex = buf.subarray(prefixLen).toString("hex");
  const keyType = buf[prefixLen];
  if (keyType === 0x01) {
    let pos = prefixLen + 1;
    const lenInfo = readVarint(buf, pos);
    if (lenInfo) {
      pos = lenInfo.next;
      const byteLen = lenInfo.value * 2;
      if (pos + byteLen === buf.length) {
        const out = new Uint16Array(lenInfo.value);
        for (let i = 0; i < lenInfo.value; i++) {
          out[i] = (buf[pos + i * 2] << 8) | buf[pos + i * 2 + 1];
        }
        const stringKey = String.fromCharCode(...out);
        return { dbId, osId, idxId, encodedKeyHex, stringKey, keyLabel: `str:${JSON.stringify(stringKey)}` };
      }
    }
  }
  if (keyType === 0x03 && prefixLen + 9 === buf.length) {
    // Chromium encodes IDBKeyNumber (0x03) as 8-byte IEEE-754 little-endian double.
    const numVal = buf.readDoubleLE(prefixLen + 1);
    const numStr = Object.is(numVal, -0) ? "-0" : String(numVal);
    return { dbId, osId, idxId, encodedKeyHex, stringKey: null, keyLabel: `num:${numStr}` };
  }
  return { dbId, osId, idxId, encodedKeyHex, stringKey: null, keyLabel: `hex:${encodedKeyHex}` };
}

function decodeUtf16BeCodeUnits(buf, offset, count) {
  const out = new Uint16Array(count);
  for (let i = 0; i < count; i += 1) {
    out[i] = (buf[offset + i * 2] << 8) | buf[offset + i * 2 + 1];
  }
  return String.fromCharCode(...out);
}

/**
 * Resolves Chromium IndexedDB database IDs and object-store IDs to their real names
 * from LevelDB metadata records (`DatabaseNameKey` 0xc9, `DatabaseMetaDataKey::kDatabaseName` 1,
 * `ObjectStoreMetaDataKey::kName` 0x32/0x00, `ObjectStoreNamesKey` 0xc8) so built-in
 * `chariox-form-drafts`/`drafts` tombstone rules NEVER apply to App-owned databases.
 */
function extractChromiumIdbMetadata(live) {
  const dbNamesById = new Map();
  const storeNamesByKey = new Map();
  for (const { key, value } of live.values()) {
    if (!Buffer.isBuffer(key) || key.length < 5 || !Buffer.isBuffer(value)) continue;
    const first = key[0];
    const dbBytes = ((first >> 5) & 0x07) + 1;
    const osBytes = ((first >> 2) & 0x07) + 1;
    const idxBytes = (first & 0x03) + 1;
    const prefixLen = 1 + dbBytes + osBytes + idxBytes;
    if (prefixLen >= key.length || dbBytes > 8 || osBytes > 8 || idxBytes > 4) continue;
    let dbId = 0n;
    for (let i = 0; i < dbBytes; i += 1) dbId = (dbId << 8n) | BigInt(key[1 + i]);
    let osId = 0n;
    for (let i = 0; i < osBytes; i += 1) osId = (osId << 8n) | BigInt(key[1 + dbBytes + i]);
    let idxId = 0n;
    for (let i = 0; i < idxBytes; i += 1) idxId = (idxId << 8n) | BigInt(key[1 + dbBytes + osBytes + i]);
    if (osId !== 0n || idxId !== 0n) continue;
    const metaType = key[prefixLen];
    if (dbId === 0n && metaType === 0xc9) {
      // DatabaseNameKey: prefix(0,0,0) + 0xc9 + UTF16BE(origin) + UTF16BE(dbName) -> varint(dbId)
      const originLen = readVarint(key, prefixLen + 1);
      if (!originLen) continue;
      const nameStart = originLen.next + originLen.value * 2;
      if (nameStart >= key.length) continue;
      const nameLen = readVarint(key, nameStart);
      if (!nameLen || nameLen.next + nameLen.value * 2 !== key.length) continue;
      const targetDbId = readVarint(value, 0);
      if (!targetDbId) continue;
      dbNamesById.set(BigInt(targetDbId.value), decodeUtf16BeCodeUnits(key, nameLen.next, nameLen.value));
    } else if (dbId > 0n && metaType === 0x01 && prefixLen + 1 === key.length && value.length % 2 === 0) {
      // DatabaseMetaDataKey::kDatabaseName -> raw UTF-16BE dbName
      dbNamesById.set(dbId, decodeUtf16BeCodeUnits(value, 0, value.length / 2));
    } else if (dbId > 0n && metaType === 0x32) {
      // ObjectStoreMetaDataKey: prefix(dbId,0,0) + 0x32 + varint(osId) + metaByte(0=name) -> raw UTF-16BE storeName
      const osIdInfo = readVarint(key, prefixLen + 1);
      if (osIdInfo && osIdInfo.next + 1 === key.length && key[osIdInfo.next] === 0x00 && value.length % 2 === 0) {
        storeNamesByKey.set(`${dbId}:${BigInt(osIdInfo.value)}`, decodeUtf16BeCodeUnits(value, 0, value.length / 2));
      }
    } else if (dbId > 0n && metaType === 0xc8) {
      // ObjectStoreNamesKey: prefix(dbId,0,0) + 0xc8 + UTF16BE(storeName) -> varint(osId)
      const nameLen = readVarint(key, prefixLen + 1);
      if (!nameLen || nameLen.next + nameLen.value * 2 !== key.length) continue;
      const osIdInfo = readVarint(value, 0);
      if (!osIdInfo) continue;
      storeNamesByKey.set(`${dbId}:${BigInt(osIdInfo.value)}`, decodeUtf16BeCodeUnits(key, nameLen.next, nameLen.value));
    }
  }
  return { dbNamesById, storeNamesByKey };
}

export function parseChromiumIdbObjectStoreDataKey(buf) {
  const parsed = parseChromiumIdbRecordKey(buf);
  return parsed?.idxId === 1n ? parsed : null;
}

/**
 * Decodes Chromium's IndexedDB `BlobEntryKey` (idxId=3) value (`backing_store.cc`):
 * sequence of IndexedDBExternalObject entries linking a specific (dbId, osId, userKey)
 * record to its exact blob files and MIME/File metadata on disk.
 */
export function decodeChromiumIdbBlobEntryValue(buf) {
  if (!Buffer.isBuffer(buf) || buf.length === 0) return [];
  const entries = [];
  let pos = 0;
  const readUtf16BeString = () => {
    const lenInfo = readVarint(buf, pos);
    if (!lenInfo) throw new Error("corrupt predecessor IndexedDB BlobEntry string length");
    pos = lenInfo.next;
    const byteLen = lenInfo.value * 2;
    if (pos + byteLen > buf.length) throw new Error("corrupt predecessor IndexedDB BlobEntry truncated string");
    const out = new Uint16Array(lenInfo.value);
    for (let i = 0; i < lenInfo.value; i++) {
      out[i] = (buf[pos + i * 2] << 8) | buf[pos + i * 2 + 1];
    }
    pos += byteLen;
    return String.fromCharCode(...out);
  };
  while (pos < buf.length) {
    const objectType = buf[pos++];
    if (objectType !== 0 && objectType !== 1) {
      throw new Error(`unsupported predecessor IndexedDB external object type ${objectType}`);
    }
    const blobNumInfo = readVarint(buf, pos);
    if (!blobNumInfo) throw new Error("corrupt predecessor IndexedDB BlobEntry blob_number");
    pos = blobNumInfo.next;
    const mimeType = readUtf16BeString();
    const sizeInfo = readVarint(buf, pos);
    if (!sizeInfo) throw new Error("corrupt predecessor IndexedDB BlobEntry size");
    pos = sizeInfo.next;
    const entry = {
      index: entries.length,
      objectType: objectType === 1 ? "File" : "Blob",
      blobNumber: blobNumInfo.value,
      mimeType,
      size: sizeInfo.value,
    };
    if (objectType === 1) {
      entry.fileName = readUtf16BeString();
      const lmInfo = readVarint(buf, pos);
      if (!lmInfo) throw new Error("corrupt predecessor IndexedDB BlobEntry last_modified");
      pos = lmInfo.next;
      entry.lastModifiedUs = lmInfo.value;
    }
    entries.push(entry);
  }
  return entries;
}

export function decodeChromiumIdbStringKey(buf) {
  return parseChromiumIdbObjectStoreDataKey(buf)?.stringKey ?? null;
}

/**
 * Decodes a real Chromium IndexedDB ObjectStoreDataValue containing:
 *   varint(idbVersion)
 *   + optional Blink SerializedScriptValue envelope:
 *       0xFF <blinkVersion>
 *       [0xFE <uint64BE trailerOffset> <uint32BE trailerSize>]
 *   + V8 ValueSerializer header: 0xFF <v8Version> (with optional 0x00 kPadding bytes)
 *   + V8 serialized JS value (skipping 0x00 kPadding alignment bytes before tags)
 * Supports plain JS objects/strings/primitives produced by `browser-app-drafts.mjs`
 * (including cleared empty `{}` tombstones encoded as `'o'` `'{'` 0x00).
 * Throws on truncated or corrupt wire bytes so cutover fails closed.
 */
export function decodeBlinkSerializedValue(inputBuf) {
  if (!Buffer.isBuffer(inputBuf) || inputBuf.length < 4) {
    throw new Error("corrupt predecessor IndexedDB value: truncated header");
  }
  const ver = readVarint(inputBuf, 0);
  if (!ver) throw new Error("corrupt predecessor IndexedDB value: invalid version varint");
  let buf = inputBuf;
  let envelopeStart = ver.next;
  let pos = envelopeStart;
  let v8End = buf.length;
  let sawHeader = false;
  let v8Version = 0;

  // Chromium IndexedDB `IDBValueWrapper` wraps compressible values (> ~64 KiB) with
  // `0xFF 0x11 0x02 <snappy-compressed Blink SerializedScriptValue>`. Unwrap Snappy so
  // large closed-profile drafts decode to one lossless JS value instead of raw bytes.
  if (pos + 3 < buf.length && buf[pos] === 0xff && buf[pos + 1] === 0x11 && buf[pos + 2] === 0x02) {
    buf = snappyDecompress(buf.subarray(pos + 3));
    envelopeStart = 0;
    pos = 0;
    v8End = buf.length;
  }

  if (pos + 1 < v8End && buf[pos] === 0xff) {
    // First 0xFF <ver> may be either the Blink envelope header (followed by 0xFE trailer
    // offset header and/or V8 0xFF <v8Ver>) or a direct V8 ValueSerializer header.
    v8Version = buf[pos + 1];
    pos += 2;
    sawHeader = true;
    if (pos < buf.length && buf[pos] === 0xfe) {
      // Blink kTrailerOffsetTag: 1B tag + 8B uint64BE trailer_offset + 4B uint32BE trailer_size.
      if (pos + 13 > buf.length) {
        throw new Error("corrupt predecessor IndexedDB value: truncated Blink trailer offset header");
      }
      const trailerOffset = buf.readBigUInt64BE(pos + 1);
      const trailerSize = buf.readUInt32BE(pos + 9);
      pos += 13;
      if (trailerSize > 0) {
        const trailerStart = envelopeStart + Number(trailerOffset);
        if (!Number.isSafeInteger(trailerStart) || trailerStart < pos || trailerStart + trailerSize > buf.length) {
          throw new Error("corrupt predecessor IndexedDB value: invalid Blink trailer bounds");
        }
        v8End = trailerStart;
      } else if (trailerOffset !== 0n) {
        throw new Error("corrupt predecessor IndexedDB value: non-zero Blink trailer offset with zero size");
      }
    }
    while (pos < v8End && buf[pos] === 0x00) pos += 1; // V8 kPadding before V8 version header
    if (pos + 1 < v8End && buf[pos] === 0xff) {
      v8Version = buf[pos + 1];
      pos += 2; // V8 ValueSerializer version header
    }
  }
  if (!sawHeader || pos >= v8End) {
    throw new Error("corrupt predecessor IndexedDB value: missing Blink/V8 serialization header");
  }
  const skipPadding = () => {
    while (pos < v8End && buf[pos] === 0x00) pos += 1;
  };
  const objectTable = [];
  const readArrayBufferView = (ab) => {
    pos += 1; // 'V'
    if (pos >= v8End) throw new Error("corrupt predecessor IndexedDB value: truncated ArrayBufferView");
    const viewTag = buf[pos++];
    const offsetInfo = readVarint(buf, pos);
    if (!offsetInfo || offsetInfo.next > v8End) {
      throw new Error("corrupt predecessor IndexedDB value: invalid ArrayBufferView offset");
    }
    pos = offsetInfo.next;
    const lenInfo = readVarint(buf, pos);
    if (!lenInfo || lenInfo.next > v8End) {
      throw new Error("corrupt predecessor IndexedDB value: invalid ArrayBufferView length");
    }
    pos = lenInfo.next;
    // V8 format >= 14 appends a varint flags field (BitField for length-tracking/resizable views).
    if (v8Version >= 14) {
      const flagsInfo = readVarint(buf, pos);
      if (!flagsInfo || flagsInfo.next > v8End) {
        throw new Error("corrupt predecessor IndexedDB value: invalid ArrayBufferView flags");
      }
      pos = flagsInfo.next;
    }
    const viewCtors = {
      0x62: Int8Array, // 'b'
      0x42: Uint8Array, // 'B'
      0x43: Uint8ClampedArray, // 'C'
      0x77: Int16Array, // 'w'
      0x57: Uint16Array, // 'W'
      0x64: Int32Array, // 'd'
      0x44: Uint32Array, // 'D'
      0x66: Float32Array, // 'f'
      0x46: Float64Array, // 'F'
      0x71: BigInt64Array, // 'q'
      0x51: BigUint64Array, // 'Q'
    };
    let view;
    if (viewTag === 0x3f) { // '?' DataView
      view = new DataView(ab, offsetInfo.value, lenInfo.value);
    } else if (viewCtors[viewTag]) {
      const Ctor = viewCtors[viewTag];
      view = new Ctor(ab, offsetInfo.value, lenInfo.value / Ctor.BYTES_PER_ELEMENT);
    } else {
      throw new Error(`corrupt predecessor IndexedDB value: unsupported ArrayBufferView tag 0x${viewTag.toString(16)}`);
    }
    objectTable.push(view);
    return view;
  };
  const readValue = () => {
    skipPadding();
    if (pos >= v8End) throw new Error("corrupt predecessor IndexedDB value: unexpected EOF");
    const tag = buf[pos++];
    if (tag === 0x30) return null; // '0' Null (V8 SerializationTag::kNull)
    if (tag === 0x5f) return undefined; // '_' Undefined (V8 SerializationTag::kUndefined)
    if (tag === 0x54) return true; // 'T' True
    if (tag === 0x46) return false; // 'F' False
    if (tag === 0x42) { // 'B' ArrayBuffer
      const lenInfo = readVarint(buf, pos);
      if (!lenInfo || lenInfo.next + lenInfo.value > v8End) {
        throw new Error("corrupt predecessor IndexedDB value: invalid ArrayBuffer length");
      }
      pos = lenInfo.next;
      const slice = buf.subarray(pos, pos + lenInfo.value);
      pos += lenInfo.value;
      const ab = slice.buffer.slice(slice.byteOffset, slice.byteOffset + slice.byteLength);
      objectTable.push(ab);
      if (pos < v8End && buf[pos] === 0x56) { // 'V' ArrayBufferView attached directly to this buffer
        return readArrayBufferView(ab);
      }
      return ab;
    }
    if (tag === 0x5e) { // '^' ObjectReference (V8 SerializationTag::kObjectReference)
      const idInfo = readVarint(buf, pos);
      if (!idInfo || idInfo.next > v8End || idInfo.value >= objectTable.length) {
        throw new Error("corrupt predecessor IndexedDB value: invalid ObjectReference");
      }
      pos = idInfo.next;
      const target = objectTable[idInfo.value];
      if (target instanceof ArrayBuffer && pos < v8End && buf[pos] === 0x56) {
        return readArrayBufferView(target);
      }
      return target;
    }
    if (tag === 0x49) { // 'I' Int32 (zigzag varint)
      const v = readVarint(buf, pos);
      if (!v || v.next > v8End) throw new Error("corrupt predecessor IndexedDB value: invalid Int32");
      pos = v.next;
      return (v.value >>> 1) ^ -(v.value & 1);
    }
    if (tag === 0x4e) { // 'N' Double (8-byte LE)
      if (pos + 8 > v8End) throw new Error("corrupt predecessor IndexedDB value: truncated Double");
      const num = buf.readDoubleLE(pos);
      pos += 8;
      return num;
    }
    if (tag === 0x22) { // '"' OneByteString
      const len = readVarint(buf, pos);
      if (!len) throw new Error("corrupt predecessor IndexedDB value: invalid OneByteString length");
      pos = len.next;
      if (pos + len.value > v8End) {
        throw new Error("corrupt predecessor IndexedDB value: truncated OneByteString");
      }
      const str = buf.subarray(pos, pos + len.value).toString("latin1");
      pos += len.value;
      return str;
    }
    if (tag === 0x63) { // 'c' TwoByteString (UTF-16LE, often preceded by 0x00 alignment padding)
      const len = readVarint(buf, pos);
      if (!len) throw new Error("corrupt predecessor IndexedDB value: invalid TwoByteString length");
      pos = len.next;
      if (pos + len.value > v8End || len.value % 2 !== 0) {
        throw new Error("corrupt predecessor IndexedDB value: truncated TwoByteString");
      }
      const str = buf.subarray(pos, pos + len.value).toString("utf16le");
      pos += len.value;
      return str;
    }
    if (tag === 0x6f) { // 'o' BeginJSObject
      const obj = {};
      objectTable.push(obj);
      let count = 0;
      skipPadding();
      while (pos < v8End && buf[pos] !== 0x7b) {
        const key = readValue();
        const val = readValue();
        Object.defineProperty(obj, String(key), {
          value: val,
          enumerable: true,
          writable: true,
          configurable: true,
        });
        count += 1;
        skipPadding();
      }
      if (pos >= v8End || buf[pos] !== 0x7b) {
        throw new Error("corrupt predecessor IndexedDB value: unterminated JSObject");
      }
      pos += 1; // '{' EndJSObject
      const declared = readVarint(buf, pos);
      if (!declared || declared.next > v8End || declared.value !== count) {
        throw new Error("corrupt predecessor IndexedDB value: JSObject property count mismatch");
      }
      pos = declared.next;
      return obj;
    }
    if (tag === 0x41) { // 'A' BeginDenseJSArray
      const lenInfo = readVarint(buf, pos);
      if (!lenInfo || lenInfo.next > v8End) {
        throw new Error("corrupt predecessor IndexedDB value: invalid DenseJSArray length");
      }
      pos = lenInfo.next;
      const arr = new Array(lenInfo.value);
      objectTable.push(arr);
      for (let i = 0; i < lenInfo.value; i += 1) {
        skipPadding();
        if (pos < v8End && buf[pos] === 0x2d) { // '-' kTheHole
          pos += 1;
        } else {
          arr[i] = readValue();
        }
      }
      skipPadding();
      let extraProps = 0;
      while (pos < v8End && buf[pos] !== 0x24) { // '$' EndDenseJSArray
        const key = readValue();
        const val = readValue();
        Object.defineProperty(arr, String(key), {
          value: val,
          enumerable: true,
          writable: true,
          configurable: true,
        });
        extraProps += 1;
        skipPadding();
      }
      if (pos >= v8End || buf[pos] !== 0x24) {
        throw new Error("corrupt predecessor IndexedDB value: unterminated DenseJSArray");
      }
      pos += 1; // '$'
      const propCount = readVarint(buf, pos);
      if (!propCount || propCount.next > v8End || propCount.value !== extraProps) {
        throw new Error("corrupt predecessor IndexedDB value: DenseJSArray property count mismatch");
      }
      pos = propCount.next;
      const declaredLen = readVarint(buf, pos);
      if (!declaredLen || declaredLen.next > v8End || declaredLen.value !== lenInfo.value) {
        throw new Error("corrupt predecessor IndexedDB value: DenseJSArray trailing length mismatch");
      }
      pos = declaredLen.next;
      return arr;
    }
    if (tag === 0x61) { // 'a' BeginSparseJSArray
      const lenInfo = readVarint(buf, pos);
      if (!lenInfo || lenInfo.next > v8End) {
        throw new Error("corrupt predecessor IndexedDB value: invalid SparseJSArray length");
      }
      pos = lenInfo.next;
      const arr = new Array(lenInfo.value);
      objectTable.push(arr);
      let count = 0;
      skipPadding();
      while (pos < v8End && buf[pos] !== 0x40) { // '@' EndSparseJSArray
        const key = readValue();
        const val = readValue();
        Object.defineProperty(arr, String(key), {
          value: val,
          enumerable: true,
          writable: true,
          configurable: true,
        });
        count += 1;
        skipPadding();
      }
      if (pos >= v8End || buf[pos] !== 0x40) {
        throw new Error("corrupt predecessor IndexedDB value: unterminated SparseJSArray");
      }
      pos += 1; // '@'
      const propCount = readVarint(buf, pos);
      if (!propCount || propCount.next > v8End || propCount.value !== count) {
        throw new Error("corrupt predecessor IndexedDB value: SparseJSArray property count mismatch");
      }
      pos = propCount.next;
      const declaredLen = readVarint(buf, pos);
      if (!declaredLen || declaredLen.next > v8End || declaredLen.value !== lenInfo.value) {
        throw new Error("corrupt predecessor IndexedDB value: SparseJSArray trailing length mismatch");
      }
      pos = declaredLen.next;
      return arr;
    }
    if (tag === 0x3b) { // ';' BeginJSMap
      const map = new Map();
      objectTable.push(map);
      let entryCount = 0;
      skipPadding();
      while (pos < v8End && buf[pos] !== 0x3a) {
        const mk = readValue();
        const mv = readValue();
        map.set(mk, mv);
        entryCount += 1;
        skipPadding();
      }
      if (pos >= v8End || buf[pos] !== 0x3a) {
        throw new Error("corrupt predecessor IndexedDB value: unterminated JSMap");
      }
      pos += 1; // ':' EndJSMap
      const declared = readVarint(buf, pos);
      if (!declared || declared.next > v8End || declared.value !== entryCount * 2) {
        throw new Error("corrupt predecessor IndexedDB value: JSMap entry count mismatch");
      }
      pos = declared.next;
      return map;
    }
    throw new Error(`corrupt predecessor IndexedDB value: unsupported V8 tag 0x${tag.toString(16)}`);
  };
  return readValue();
}

function encodeColdIdbValue(root) {
  const refCounts = new Map();
  const countWalk = (val) => {
    if (val === null || val === undefined || typeof val !== "object") return;
    const prev = refCounts.get(val) ?? 0;
    refCounts.set(val, prev + 1);
    if (prev > 0) return;
    if (ArrayBuffer.isView(val)) {
      countWalk(val.buffer);
    } else if (val instanceof ArrayBuffer) {
      return;
    } else if (val instanceof Map) {
      for (const [mk, mv] of val.entries()) { countWalk(mk); countWalk(mv); }
    } else if (Array.isArray(val)) {
      for (const k of Object.keys(val)) countWalk(val[k]);
    } else {
      for (const k of Object.keys(val)) countWalk(val[k]);
    }
  };
  countWalk(root);
  const assignedIds = new Map();
  let nextRefId = 1;
  const encode = (val) => {
    if (val === undefined) return { __type: "Undefined" };
    if (val === null || typeof val === "boolean" || typeof val === "string") return val;
    if (typeof val === "number") {
      if (Number.isNaN(val)) return { __type: "Number", value: "NaN" };
      if (!Number.isFinite(val)) return { __type: "Number", value: val > 0 ? "Infinity" : "-Infinity" };
      if (Object.is(val, -0)) return { __type: "Number", value: "-0" };
      return val;
    }
    if (typeof val !== "object") return val;
    if (assignedIds.has(val)) return { __type: "Ref", id: assignedIds.get(val) };
    const sharedId = (refCounts.get(val) ?? 0) > 1 ? nextRefId++ : null;
    if (sharedId !== null) assignedIds.set(val, sharedId);
    const wrap = (body) => (sharedId !== null ? { __type: "Def", id: sharedId, value: body } : body);
    if (ArrayBuffer.isView(val)) {
      return wrap({
        __type: val.constructor?.name || "TypedArray",
        buffer: encode(val.buffer),
        byteOffset: val.byteOffset,
        byteLength: val.byteLength,
      });
    }
    if (val instanceof ArrayBuffer) {
      return wrap({
        __type: "ArrayBuffer",
        bytesBase64: Buffer.from(new Uint8Array(val)).toString("base64"),
      });
    }
    if (val instanceof Map) {
      return wrap({
        __type: "Map",
        entries: [...val.entries()].map(([mk, mv]) => [encode(mk), encode(mv)]),
      });
    }
    if (Array.isArray(val)) {
      const ownKeys = Object.keys(val);
      const elements = [];
      const properties = [];
      for (const k of ownKeys) {
        const idx = Number(k);
        if (Number.isInteger(idx) && idx >= 0 && idx < val.length && String(idx) === k) {
          elements.push([idx, encode(val[idx])]);
        } else {
          properties.push([k, encode(val[k])]);
        }
      }
      const hasHole = elements.length !== val.length;
      if (hasHole || properties.length > 0) {
        return wrap({ __type: "Array", length: val.length, elements, properties });
      }
      return wrap(elements.map(([, v]) => v));
    }
    // Injective tagged JSON encoding: any plain object carrying own `__type` or `__proto__`
    // is escaped under `{ __type: "Object", entries }` so it can NEVER collide with a typed
    // marker (e.g. a real `Map` vs plain `{ __type: "Map", entries: ... }`, or `undefined` vs
    // plain `{ __type: "Undefined" }`).
    if (
      Object.prototype.hasOwnProperty.call(val, "__type")
      || Object.prototype.hasOwnProperty.call(val, "__proto__")
    ) {
      return wrap({
        __type: "Object",
        entries: Object.keys(val).map((k) => [k, encode(val[k])]),
      });
    }
    const out = {};
    for (const k of Object.keys(val)) {
      Object.defineProperty(out, k, {
        value: encode(val[k]),
        enumerable: true,
        writable: true,
        configurable: true,
      });
    }
    return wrap(out);
  };
  return encode(root);
}

/**
 * Lossless inverse of `encodeColdIdbValue` / live `encodeIdbRecord` for typed JSON recovery copies.
 */
export function decodeStructuredRecoveryValue(root) {
  const refs = new Map();
  const decode = (val, registerId = null) => {
    if (val === null || typeof val !== "object") return val;
    if (Array.isArray(val)) {
      const arr = [];
      if (registerId !== null) refs.set(registerId, arr);
      for (let i = 0; i < val.length; i += 1) arr.push(decode(val[i]));
      return arr;
    }
    if (Object.prototype.hasOwnProperty.call(val, "__type")) {
      switch (val.__type) {
        case "Def":
          return decode(val.value, val.id);
        case "Ref":
          if (!refs.has(val.id)) {
            throw new Error(`unresolved structured recovery object reference: ${val.id}`);
          }
          return refs.get(val.id);
        case "Undefined":
          return undefined;
        case "Number":
          if (val.value === "NaN") return Number.NaN;
          if (val.value === "Infinity") return Number.POSITIVE_INFINITY;
          if (val.value === "-Infinity") return Number.NEGATIVE_INFINITY;
          if (val.value === "-0") return -0;
          return Number(val.value);
        case "BigInt":
          return BigInt(val.value);
        case "Map": {
          const map = new Map();
          if (registerId !== null) refs.set(registerId, map);
          for (const [k, v] of val.entries ?? []) {
            map.set(decode(k), decode(v));
          }
          return map;
        }
        case "Set": {
          const set = new Set();
          if (registerId !== null) refs.set(registerId, set);
          for (const item of val.values ?? []) set.add(decode(item));
          return set;
        }
        case "Date": {
          const d = new Date(val.ms);
          if (registerId !== null) refs.set(registerId, d);
          return d;
        }
        case "RegExp": {
          const r = new RegExp(val.source, val.flags);
          if (registerId !== null) refs.set(registerId, r);
          return r;
        }
        case "ArrayBuffer": {
          const u8 = Buffer.from(val.bytesBase64 ?? "", "base64");
          const ab = u8.buffer.slice(u8.byteOffset, u8.byteOffset + u8.byteLength);
          if (registerId !== null) refs.set(registerId, ab);
          return ab;
        }
        case "DataView": {
          const ab = val.buffer !== undefined
            ? decode(val.buffer)
            : (() => {
                const u8 = Buffer.from(val.bytesBase64 ?? "", "base64");
                return u8.buffer.slice(u8.byteOffset, u8.byteOffset + u8.byteLength);
              })();
          const dv = new DataView(ab, val.byteOffset ?? 0, val.byteLength ?? (ab.byteLength - (val.byteOffset ?? 0)));
          if (registerId !== null) refs.set(registerId, dv);
          return dv;
        }
        case "Int8Array":
        case "Uint8Array":
        case "Uint8ClampedArray":
        case "Int16Array":
        case "Uint16Array":
        case "Int32Array":
        case "Uint32Array":
        case "Float32Array":
        case "Float64Array":
        case "BigInt64Array":
        case "BigUint64Array": {
          const Ctor = globalThis[val.__type];
          const ab = val.buffer !== undefined
            ? decode(val.buffer)
            : (() => {
                const u8 = Buffer.from(val.bytesBase64 ?? "", "base64");
                return u8.buffer.slice(u8.byteOffset, u8.byteOffset + u8.byteLength);
              })();
          const byteOffset = val.byteOffset ?? 0;
          const byteLength = val.byteLength ?? (ab.byteLength - byteOffset);
          const view = new Ctor(ab, byteOffset, byteLength / Ctor.BYTES_PER_ELEMENT);
          if (registerId !== null) refs.set(registerId, view);
          return view;
        }
        case "Array": {
          const arr = new Array(val.length ?? 0);
          if (registerId !== null) refs.set(registerId, arr);
          for (const [idx, item] of val.elements ?? []) {
            Object.defineProperty(arr, idx, {
              value: decode(item),
              enumerable: true,
              writable: true,
              configurable: true,
            });
          }
          for (const [k, v] of val.properties ?? []) {
            Object.defineProperty(arr, k, {
              value: decode(v),
              enumerable: true,
              writable: true,
              configurable: true,
            });
          }
          return arr;
        }
        case "Object": {
          const obj = {};
          if (registerId !== null) refs.set(registerId, obj);
          for (const [k, v] of val.entries ?? []) {
            Object.defineProperty(obj, k, {
              value: decode(v),
              enumerable: true,
              writable: true,
              configurable: true,
            });
          }
          return obj;
        }
        default: {
          if (registerId !== null) refs.set(registerId, val);
          return val;
        }
      }
    }
    const out = {};
    if (registerId !== null) refs.set(registerId, out);
    for (const k of Object.keys(val)) {
      Object.defineProperty(out, k, {
        value: decode(val[k]),
        enumerable: true,
        writable: true,
        configurable: true,
      });
    }
    return out;
  };
  return decode(root);
}

export async function readProfileDraftsFromDisk(profileDir) {
  if (!profileDir) return [];
  try {
    const info = await stat(profileDir);
    if (!info.isDirectory()) throw new Error(`profile path is not a directory: ${profileDir}`);
  } catch (error) {
    if (error?.code === "ENOENT") return [];
    throw new Error(`predecessor profile directory unreadable: ${error?.message ?? error}`);
  }

  const drafts = [];
  const defaultDir = join(profileDir, "Default");

  // 1. Chromium LocalStorage LevelDB (`Default/Local Storage/leveldb`).
  const localStorageEntries = await readLevelDbLiveEntries(join(defaultDir, "Local Storage", "leveldb"));
  if (localStorageEntries) {
    const byOrigin = new Map();
    for (const { key, value } of localStorageEntries.values()) {
      // Chromium LocalStorage keys: `_<origin>\x00<encoding><storageKey>`
      if (key.length < 10 || key[0] !== 0x5f) continue; // '_'
      const sep = key.indexOf(0x00, 1);
      if (sep < 0 || sep + 1 >= key.length) continue;
      const origin = key.subarray(1, sep).toString("utf8");
      const label = parseAppOriginLabel(origin);
      if (!label) continue;
      const storageKey = decodeChromiumString(key.subarray(sep + 1));
      const storageVal = decodeChromiumString(value);
      if (typeof storageKey !== "string" || typeof storageVal !== "string") continue;
      let bucket = byOrigin.get(origin);
      if (!bucket) {
        bucket = { origin, label, entries: Object.create(null) };
        byOrigin.set(origin, bucket);
      }
      bucket.entries[storageKey] = storageVal;
    }
    for (const bucket of [...byOrigin.values()].sort((a, b) => a.origin.localeCompare(b.origin))) {
      const hasIndex = Object.hasOwn(bucket.entries, CUTOVER_DRAFT_INDEX_KEY);
      const indexedDraftKeys = new Set();
      if (hasIndex) {
        let parsedIndex;
        try {
          parsedIndex = JSON.parse(bucket.entries[CUTOVER_DRAFT_INDEX_KEY]);
        } catch (error) {
          throw new Error(`corrupt predecessor draft key index for ${bucket.origin}: ${error?.message ?? error}`);
        }
        if (!Array.isArray(parsedIndex) || parsedIndex.some((entry) => typeof entry !== "string")) {
          throw new Error(`corrupt predecessor draft key index for ${bucket.origin}: expected string array`);
        }
        for (const k of parsedIndex) {
          if (k !== CUTOVER_DRAFT_INDEX_KEY && k !== CUTOVER_PREFERENCE_INDEX_KEY) indexedDraftKeys.add(k);
        }
      }
      const authoritativePreferenceKeys = new Set();
      if (Object.hasOwn(bucket.entries, CUTOVER_PREFERENCE_INDEX_KEY)) {
        let parsedPrefs;
        try {
          parsedPrefs = JSON.parse(bucket.entries[CUTOVER_PREFERENCE_INDEX_KEY]);
        } catch (error) {
          throw new Error(`corrupt predecessor preference key index for ${bucket.origin}: ${error?.message ?? error}`);
        }
        if (!Array.isArray(parsedPrefs) || parsedPrefs.some((entry) => typeof entry !== "string")) {
          throw new Error(`corrupt predecessor preference key index for ${bucket.origin}: expected string array`);
        }
        for (const k of parsedPrefs) {
          if (k !== CUTOVER_DRAFT_INDEX_KEY && k !== CUTOVER_PREFERENCE_INDEX_KEY) authoritativePreferenceKeys.add(k);
        }
      }
      // `chariox.cutover.draft-keys.v1` is a partial positive index of keys touched during
      // beforeUpdate, NEVER an authoritative exclusion list: keep every unclassified key
      // unless explicitly listed in `chariox.cutover.preference-keys.v1` or matching an
      // unambiguous scalar UI preference.
      const keys = Object.keys(bucket.entries)
        .filter((k) => {
          if (k === CUTOVER_DRAFT_INDEX_KEY || k === CUTOVER_PREFERENCE_INDEX_KEY) return false;
          if (isRegisteredDraftStorageKey(k) || indexedDraftKeys.has(k)) return true;
          if (authoritativePreferenceKeys.has(k)) return false;
          if (isOrdinaryPreferenceEntry(k, bucket.entries[k])) return false;
          return true;
        })
        .sort();
      for (const storageKey of keys) {
        const payloadObj = {};
        Object.defineProperty(payloadObj, storageKey, {
          value: bucket.entries[storageKey],
          enumerable: true,
          writable: true,
          configurable: true,
        });
        const normalized = normalizeDraftRecord({
          dirty: true,
          entityId: `localstorage:${bucket.label}:${storageKey}`,
          origin: bucket.origin,
          installation: bucket.label,
          storageKey,
          payload: payloadObj,
        }, { entityId: `localstorage:${bucket.label}`, origin: bucket.origin, installation: bucket.label });
        if (normalized?.dirty) drafts.push(normalized);
      }
    }
  }

  // 2. Chromium IndexedDB LevelDB (`Default/IndexedDB/https_app.<label>.invalid_0.indexeddb.leveldb`).
  const idbRoot = join(defaultDir, "IndexedDB");
  let idbDirs = null;
  try {
    idbDirs = await readdir(idbRoot, { withFileTypes: true });
  } catch (error) {
    if (error?.code !== "ENOENT") {
      throw new Error(`predecessor IndexedDB directory unreadable: ${error?.message ?? error}`);
    }
  }
  if (idbDirs) {
    for (const entry of idbDirs.sort((a, b) => a.name.localeCompare(b.name))) {
      if (!entry.isDirectory()) continue;
      const match = /^https_app\.([a-z0-9-]+)\.invalid_0\.indexeddb\.leveldb$/i.exec(entry.name);
      if (!match) continue;
      const label = match[1];
      const origin = `https://app.${label}.invalid`;
      const live = await readLevelDbLiveEntries(join(idbRoot, entry.name));
      if (!live || live.size === 0) continue;
      const { dbNamesById, storeNamesByKey } = extractChromiumIdbMetadata(live);
      const decodedRecords = [];
      const customIdbRecords = [];
      const blobEntriesByRecord = new Map();
      for (const { key, value } of live.values()) {
        const parsedKey = parseChromiumIdbRecordKey(key);
        if (!parsedKey) continue;
        if (parsedKey.idxId === 3n) {
          // Join BlobEntry metadata strictly by the raw encoded IndexedDB key bytes (including
          // Chromium's type byte) so numeric `1` and string `"num:1"` can never collide.
          const recordKey = `${parsedKey.dbId}:${parsedKey.osId}:${parsedKey.encodedKeyHex}`;
          blobEntriesByRecord.set(recordKey, decodeChromiumIdbBlobEntryValue(value));
          continue;
        }
        const isBuiltInFormStore =
          dbNamesById.get(parsedKey.dbId) === "chariox-form-drafts"
          && storeNamesByKey.get(`${parsedKey.dbId}:${parsedKey.osId}`) === "drafts";
        if (isBuiltInFormStore && parsedKey.stringKey && parsedKey.stringKey.startsWith("chariox.form-draft.v1:")) {
          // Decode Blink/V8 structured-clone payload (fails closed on corrupt bytes).
          const decodedVal = decodeBlinkSerializedValue(value);
          if (!decodedVal || typeof decodedVal !== "object" || Array.isArray(decodedVal)) {
            throw new Error(`corrupt predecessor IndexedDB form draft value for ${parsedKey.stringKey}`);
          }
          // Real Chromium cleared-draft tombstones decode to `{}` (zero properties).
          if (Object.keys(decodedVal).length === 0) continue;
          decodedRecords.push({ key: parsedKey.stringKey, fields: decodedVal });
          continue;
        }
        // Preserve App-owned custom IndexedDB object-store records (e.g. a beforeUpdate
        // handler writing its draft to a custom database). Store ONE authoritative lossless
        // representation so drafts within MAX_RECOVERY_PAYLOAD_BYTES are never inflated over
        // the limit by duplicating both decoded JSON and raw Base64 wire bytes.
        let decodedCustom;
        let fellBackToRaw = false;
        try {
          decodedCustom = decodeBlinkSerializedValue(value);
        } catch (error) {
          if (String(error?.message ?? "").includes("unsupported V8 tag")) {
            fellBackToRaw = true;
          } else {
            throw error;
          }
        }
        if (fellBackToRaw) {
          customIdbRecords.push({
            dbId: String(parsedKey.dbId),
            storeId: String(parsedKey.osId),
            key: parsedKey.keyLabel,
            encodedKeyHex: parsedKey.encodedKeyHex,
            rawBase64: value.toString("base64"),
          });
        } else {
          // Preserve all explicit records in App-owned IndexedDB stores (including cleared
          // empty-string drafts like `""` and standalone binary `ArrayBuffer`/`DataView` values,
          // which have no enumerable own keys). Only the built-in `chariox-form-drafts` store
          // above defines an empty `{}` tombstone.
          customIdbRecords.push({
            dbId: String(parsedKey.dbId),
            storeId: String(parsedKey.osId),
            key: parsedKey.keyLabel,
            encodedKeyHex: parsedKey.encodedKeyHex,
            value: encodeColdIdbValue(decodedCustom),
          });
        }
      }
      if (decodedRecords.length > 0) {
        decodedRecords.sort((a, b) => a.key.localeCompare(b.key));
        const normalized = normalizeDraftRecord({
          dirty: true,
          entityId: `indexeddb:${label}:chariox-form-drafts`,
          origin,
          installation: label,
          storageKey: "chariox-form-drafts",
          payload: { store: "chariox-form-drafts", records: decodedRecords },
        }, { entityId: `indexeddb:${label}`, origin, installation: label });
        if (normalized?.dirty) drafts.push(normalized);
      }
      if (customIdbRecords.length > 0) {
        customIdbRecords.sort((a, b) =>
          a.dbId.localeCompare(b.dbId) || a.storeId.localeCompare(b.storeId) || a.key.localeCompare(b.key));
        // Collect external Chromium IndexedDB blob files (`<origin>_0.indexeddb.blob`) AND
        // bind each record's BlobEntryKey (idxId=3) metadata directly to its exact blob bytes.
        const blobRoot = join(idbRoot, `https_app.${label}.invalid_0.indexeddb.blob`);
        const externalBlobs = {};
        const collectBlobs = async (dirPath, relPrefix = "") => {
          let kids;
          try {
            kids = await readdir(dirPath, { withFileTypes: true });
          } catch (error) {
            if (error?.code === "ENOENT") return;
            throw new Error(`predecessor IndexedDB blob directory unreadable (${dirPath}): ${error?.message ?? error}`);
          }
          for (const kid of kids.sort((a, b) => a.name.localeCompare(b.name))) {
            const full = join(dirPath, kid.name);
            const rel = relPrefix ? `${relPrefix}/${kid.name}` : kid.name;
            if (kid.isDirectory()) {
              await collectBlobs(full, rel);
            } else if (kid.isFile()) {
              const bytes = await readFile(full);
              externalBlobs[rel] = bytes.toString("base64");
            }
          }
        };
        await collectBlobs(blobRoot);
        const linkedBlobPaths = new Set();
        for (const rec of customIdbRecords) {
          const recordKey = `${rec.dbId}:${rec.storeId}:${rec.encodedKeyHex}`;
          const linkedEntries = blobEntriesByRecord.get(recordKey);
          if (!linkedEntries || linkedEntries.length === 0) continue;
          rec.externalObjects = linkedEntries.map((meta) => {
            const dirHex = ((meta.blobNumber >> 8) & 0xff).toString(16).padStart(2, "0");
            const fileHex = meta.blobNumber.toString(16);
            const relPath = `${rec.dbId}/${dirHex}/${fileHex}`;
            const bytesBase64 = externalBlobs[relPath];
            if (typeof bytesBase64 !== "string") {
              throw new Error(
                `missing predecessor IndexedDB blob file ${relPath} referenced by record ${recordKey}`,
              );
            }
            linkedBlobPaths.add(relPath);
            return {
              ...meta,
              blobPath: relPath,
              bytesBase64,
            };
          });
        }
        // Store each external blob ONCE: blobs already linked on their owning record via
        // `rec.externalObjects` are not duplicated in a second top-level map.
        const unlinkedBlobs = {};
        for (const [relPath, bytesBase64] of Object.entries(externalBlobs)) {
          if (!linkedBlobPaths.has(relPath)) unlinkedBlobs[relPath] = bytesBase64;
        }
        const normalized = normalizeDraftRecord({
          dirty: true,
          entityId: `indexeddb:${label}:app-custom`,
          origin,
          installation: label,
          storageKey: "indexeddb:app-custom",
          payload: Object.keys(unlinkedBlobs).length > 0
            ? { indexedDB: customIdbRecords, indexedDBBlobs: unlinkedBlobs }
            : { indexedDB: customIdbRecords },
        }, { entityId: `indexeddb:${label}:app-custom`, origin, installation: label });
        if (normalized?.dirty) drafts.push(normalized);
      }
    }
  }

  // 3. Explicit exported draft directory (if present alongside Chromium stores).
  const draftsRoot = join(profileDir, "app-web-storage-drafts");
  let entries = null;
  try {
    entries = await readdir(draftsRoot, { withFileTypes: true });
  } catch (error) {
    if (error?.code !== "ENOENT") {
      throw new Error(`predecessor profile draft store unreadable: ${error?.message ?? error}`);
    }
  }
  if (entries) {
    for (const entry of entries.sort((a, b) => a.name.localeCompare(b.name))) {
      if (!entry.isFile() || !entry.name.endsWith(".json")) continue;
      const raw = await readFile(join(draftsRoot, entry.name), "utf8");
      const parsed = JSON.parse(raw);
      if (!parsed || typeof parsed !== "object") {
        throw new Error(`corrupt predecessor profile draft record: ${entry.name}`);
      }
      const items = Array.isArray(parsed.drafts) ? parsed.drafts : [parsed];
      for (const item of items) {
        const normalized = normalizeDraftRecord(item, {
          entityId: entry.name.replace(/\.json$/, ""),
          origin: item?.origin ?? "",
          installation: item?.installation ?? "",
        });
        if (normalized?.dirty) drafts.push(normalized);
      }
    }
  }
  return drafts;
}

export class AppCutoverBarrier {
  constructor({ recoveryDir = process.env.CHARIOX_APP_CUTOVER_RECOVERY_DIR ?? null, profileDir = null, profileDraftReader = null, captureTimeoutMs = DEFAULT_CAPTURE_TIMEOUT_MS, leaseTtlMs = DEFAULT_LEASE_TTL_MS } = {}) {
    this.recoveryDir = recoveryDir;
    this.profileDir = profileDir;
    this.profileDraftReader = profileDraftReader;
    this.captureTimeoutMs = captureTimeoutMs;
    this.leaseTtlMs = leaseTtlMs;
    this.admissionClosed = false;
    this.inflightOpens = new Set();
    this.outgoingFences = new Map(); // targetId -> { documentId, reason }
    this.outgoingCopies = new Map(); // id -> RecoveryItem (persists across navigations until resolved)
    this.verifiedSaveReceipts = new Map(); // receiptId -> { targetId, receiptId, revision, sha256 }
    this.persistedResolutions = new Map(); // `${itemId}:${sha256}` -> Resolution
    this.abortedOperations = new Set();
    this.usedOperationIds = new Set();
    this.leaseTimer = null;
    this.boundTabs = null;
    this.active = null;
  }

  recordAbortedOperation(operationId) {
    if (typeof operationId !== "string" || !operationId.trim()) return;
    const id = operationId.trim();
    this.abortedOperations.add(id);
    while (this.abortedOperations.size > MAX_ABORTED_OPERATIONS) {
      const oldest = this.abortedOperations.values().next().value;
      this.abortedOperations.delete(oldest);
    }
  }

  clearLeaseTimer() {
    if (this.leaseTimer) {
      clearTimeout(this.leaseTimer);
      this.leaseTimer = null;
    }
  }

  armLeaseTimer(tabs, state) {
    this.clearLeaseTimer();
    this.boundTabs = tabs ?? this.boundTabs;
    const remaining = Math.max(1, state.leaseExpiresAt - Date.now());
    this.leaseTimer = setTimeout(() => {
      void this.expireLease(this.boundTabs, state.id);
    }, remaining);
    this.leaseTimer.unref?.();
  }

  async expireLease(tabs, cutoverId) {
    if (!this.active || this.active.id !== cutoverId) return;
    if (Date.now() < this.active.leaseExpiresAt) {
      this.armLeaseTimer(tabs, this.active);
      return;
    }
    this.clearLeaseTimer();
    this.admissionClosed = false;
    this.active = null;
    const cleanup = (async () => {
      for (const [sessionId, app] of (tabs?.apps ?? new Map()).entries()) {
        // Never unfreeze a Tab once a replacement cutover operation has started.
        if (this.active !== null) break;
        if (!this.outgoingFences.has(app.targetId)) {
          await this.setPageFence(tabs, sessionId, false, "lease_expired", this.captureTimeoutMs, cutoverId).catch(() => {});
        }
      }
    })();
    this.pendingUnfence = (this.pendingUnfence ?? Promise.resolve()).then(() => cleanup, () => cleanup);
    await cleanup;
  }

  enforceLeaseExpiry(tabs = this.boundTabs) {
    if (!this.active) return;
    if (Date.now() >= this.active.leaseExpiresAt) {
      void this.expireLease(tabs, this.active.id);
    }
  }

  /**
   * Records a verified backend save receipt emitted by the controller/kernel when an App
   * save call actually completes. Callers cannot forge save receipts with arbitrary strings.
   */
  recordSaveReceipt({ targetId = null, origin = null, installation = null, documentKey = null, receiptId, revision, sha256, semanticDigests = [], matchedItems = [], method = null, recordedAtMs = Date.now() }) {
    if (typeof receiptId !== "string" || !receiptId.trim()) return;
    if (revision === null || revision === undefined || !String(revision).trim()) return;
    if (typeof sha256 !== "string" || !sha256.trim()) return;
    const normalizedDigests = [...new Set([sha256, ...(Array.isArray(semanticDigests) ? semanticDigests : [])])];
    this.verifiedSaveReceipts.set(receiptId, {
      targetId,
      origin: origin || null,
      installation: installation || null,
      documentKey: typeof documentKey === "string" && documentKey.trim() ? documentKey.trim() : null,
      receiptId,
      revision: String(revision).trim(),
      sha256,
      semanticDigests: normalizedDigests,
      matchedItems: Array.isArray(matchedItems) ? matchedItems : [],
      method,
      recordedAtMs: Number.isFinite(Number(recordedAtMs)) ? Number(recordedAtMs) : Date.now(),
    });
    if (this.verifiedSaveReceipts.size > 256) {
      const oldest = this.verifiedSaveReceipts.keys().next().value;
      if (oldest) this.verifiedSaveReceipts.delete(oldest);
    }
  }

  /**
   * Binds a real committed App save call (e.g. Univer `write_file` + `save_workbook` returning
   * `{ version }`) to the exact bytes attested by that save call and mints a controller-verified
   * save receipt. Never trusts request-supplied sha256 digests and never guesses a draft item by
   * baseRevision alone.
   */
  recordCommittedSave({ targetId, origin = null, installation = null, callId, method, params = {}, committedBytes = null, savedRevision }) {
    if (!targetId || !savedRevision) return null;
    let bytes = Buffer.isBuffer(committedBytes) ? committedBytes : null;
    if (!bytes) {
      const explicitPayload = params?.payload ?? params?.snapshot ?? params?.workbook
        ?? params?.document ?? params?.scene ?? params?.content ?? null;
      if (explicitPayload !== null && explicitPayload !== undefined) {
        bytes = typeof explicitPayload === "string"
          ? Buffer.from(explicitPayload, "utf8")
          : Buffer.from(JSON.stringify(explicitPayload), "utf8");
      }
    }
    if (!bytes || bytes.byteLength === 0) return null;
    const rawSha = sha256Hex(bytes);
    const semanticDigests = extractSemanticDigestsFromCommittedBytes(bytes, { method });
    const documentKey = extractDocumentKeyFromCommittedBytes(bytes, params, method);
    const candidates = [];
    const trackedTab = this.active?.trackedTabs.get(targetId);
    if (trackedTab?.dirty && !trackedTab.captureError && trackedTab.sha256) {
      candidates.push(trackedTab);
    }
    for (const copy of this.outgoingCopies.values()) {
      if (copy.targetId === targetId && copy.sha256) candidates.push(copy);
    }
    for (const draft of (this.active?.profileDrafts?.values() ?? [])) {
      if ((!draft.targetId || draft.targetId === targetId) && draft.sha256) candidates.push(draft);
    }
    const matchedItems = [];
    for (const item of candidates) {
      const exact = item.sha256 === rawSha;
      const semantic = Array.isArray(item.semanticDigests)
        && item.semanticDigests.some((d) => semanticDigests.includes(d));
      if (exact || semantic) {
        matchedItems.push({ itemId: item.id, sha256: item.sha256 });
      }
    }
    const receiptId = `ctrl-save:${targetId}:${callId}:${savedRevision}`;
    const recordedAtMs = Date.now();
    this.recordSaveReceipt({
      targetId,
      origin,
      installation,
      documentKey,
      receiptId,
      revision: savedRevision,
      sha256: rawSha,
      semanticDigests,
      matchedItems,
      method,
      recordedAtMs,
    });
    return {
      saveReceiptId: receiptId,
      savedRevision: String(savedRevision),
      sha256: rawSha,
      semanticDigests: [...new Set([rawSha, ...semanticDigests])],
      matchedItems,
      targetId,
      origin,
      installation,
      documentKey,
      method,
      recordedAtMs,
    };
  }

  receiptMatchesScope(receipt, scope) {
    if (!receipt || !scope) return false;
    let sameApp = false;
    if (receipt.origin && scope.origin) {
      sameApp = receipt.origin === scope.origin;
    } else if (receipt.installation && scope.installation) {
      sameApp = receipt.installation === scope.installation;
    } else if (receipt.targetId && scope.targetId) {
      sameApp = receipt.targetId === scope.targetId;
    } else {
      return false;
    }
    if (!sameApp) return false;
    if (receipt.targetId && scope.targetId && receipt.targetId !== scope.targetId) {
      // Two tabs on the same App origin/installation share the durable backend document
      // ONLY when their documentKey matches (or neither distinguishes documents).
      if (receipt.documentKey && scope.documentKey && receipt.documentKey !== scope.documentKey) return false;
    } else if (receipt.documentKey && scope.documentKey && receipt.documentKey !== scope.documentKey) {
      return false;
    }
    return true;
  }

  /**
   * Returns ONLY the latest (current durable) save receipt for this App/document scope.
   * Never scans past a newer save to accept a superseded historical revision (for example,
   * save A -> save B -> edit back to unsaved A must stay held against current revision B).
   */
  findCurrentSaveReceipt(scope) {
    for (const receipt of [...this.verifiedSaveReceipts.values()].reverse()) {
      if (this.receiptMatchesScope(receipt, scope)) return receipt;
    }
    return null;
  }

  isSaveReceiptCurrentForItem(receipt, item) {
    if (!receipt || !item || item.captureError || !item.sha256) return false;
    const current = this.findCurrentSaveReceipt(item);
    if (!current || current.receiptId !== receipt.receiptId) return false;
    if (!isBaseRevisionCompatibleWithSaved(item.baseRevision, current.revision)) return false;
    const exact = current.sha256 === item.sha256;
    const semantic = Array.isArray(item.semanticDigests)
      && Array.isArray(current.semanticDigests)
      && item.semanticDigests.some((d) => current.semanticDigests.includes(d));
    return exact || semantic;
  }

  findMatchingSaveReceipt(item) {
    if (!item || item.captureError || !item.sha256) return null;
    const current = this.findCurrentSaveReceipt(item);
    if (!current) return null;
    return this.isSaveReceiptCurrentForItem(current, item) ? current : null;
  }

  listVerifiedSaveReceipts() {
    return [...this.verifiedSaveReceipts.values()].map((r) => ({
      saveReceiptId: r.receiptId,
      savedRevision: r.revision,
      sha256: r.sha256,
      semanticDigests: Array.isArray(r.semanticDigests) ? r.semanticDigests : [r.sha256],
      targetId: r.targetId,
      origin: r.origin ?? null,
      installation: r.installation ?? null,
      documentKey: r.documentKey ?? null,
      method: r.method,
      matchedItems: r.matchedItems ?? [],
      recordedAtMs: r.recordedAtMs ?? 0,
    }));
  }

  resolutionStorePath(recoveryDir = this.recoveryDir) {
    if (!recoveryDir || typeof recoveryDir !== "string" || !isAbsolute(recoveryDir)) return null;
    return join(recoveryDir, "verified-resolutions.json");
  }

  async loadPersistedResolutions(recoveryDir = this.recoveryDir) {
    const storePath = this.resolutionStorePath(recoveryDir);
    if (!storePath) return;
    let raw;
    try {
      raw = await readFile(storePath, "utf8");
    } catch (error) {
      if (error?.code === "ENOENT") return;
      throw error;
    }
    const parsed = JSON.parse(raw);
    if (parsed && typeof parsed === "object" && parsed.resolutions && typeof parsed.resolutions === "object") {
      for (const [key, res] of Object.entries(parsed.resolutions)) {
        this.persistedResolutions.set(key, res);
      }
    }
  }

  async loadPersistedOutgoingCopies(recoveryDir = this.recoveryDir) {
    if (!recoveryDir || typeof recoveryDir !== "string" || !isAbsolute(recoveryDir)) return [];
    let entries;
    try {
      entries = await readdir(recoveryDir, { withFileTypes: true });
    } catch (error) {
      if (error?.code === "ENOENT") return [];
      throw new Error(`cutover recovery directory unreadable (${recoveryDir}): ${error?.message ?? error}`);
    }
    const recovered = [];
    for (const entry of entries.sort((a, b) => a.name.localeCompare(b.name))) {
      if (!entry.isFile() || !entry.name.startsWith("outgoing-") || !entry.name.endsWith(".json")) continue;
      const copyPath = join(recoveryDir, entry.name);
      const raw = await readFile(copyPath, "utf8");
      const envelope = JSON.parse(raw);
      if (envelope?.schema !== "chariox.app-cutover-recovery.v1"
        || typeof envelope?.kind !== "string" || !envelope.kind.startsWith("outgoing-")
        || typeof envelope.id !== "string" || !envelope.id
        || typeof envelope.sha256 !== "string" || !/^[0-9a-f]{64}$/i.test(envelope.sha256)
        || typeof envelope.payloadBase64 !== "string") {
        throw new Error(`corrupt outgoing recovery file: ${copyPath}`);
      }
      const payloadBytes = Buffer.from(envelope.payloadBase64, "base64");
      if (sha256Hex(payloadBytes) !== envelope.sha256.toLowerCase()) {
        throw new Error(`outgoing recovery file digest mismatch: ${copyPath}`);
      }
      let parsedPayload = null;
      try {
        parsedPayload = JSON.parse(payloadBytes.toString("utf8"));
      } catch {
        parsedPayload = payloadBytes.toString("utf8");
      }
      const candidate = {
        id: envelope.id,
        kind: envelope.kind,
        reason: envelope.reason ?? "recovered-outgoing",
        targetId: envelope.targetId ?? null,
        origin: envelope.origin ?? "",
        installation: envelope.installation ?? "",
        entityId: envelope.entityId ?? "default",
        baseRevision: envelope.baseRevision ?? extractRevisionFromPayload(parsedPayload),
        storageKey: envelope.storageKey ?? null,
        sha256: envelope.sha256.toLowerCase(),
        semanticDigests: extractSemanticDigestsFromDraftPayload(parsedPayload),
        documentKey: envelope.documentKey ?? extractDocumentKeyFromPayload(parsedPayload),
        bytes: payloadBytes.byteLength,
        copyPath,
        dirty: true,
      };
      const saved = this.persistedResolutions.get(this.resolutionKey(candidate.id, candidate.sha256));
      if (saved && saved.sha256 === candidate.sha256) {
        if (saved.kind === "exported" || saved.kind === "discarded") {
          continue;
        }
        if (saved.kind === "saved") {
          const current = this.findCurrentSaveReceipt(candidate);
          if (current && current.receiptId === saved.saveReceiptId && this.isSaveReceiptCurrentForItem(current, candidate)) {
            continue;
          }
        }
      }
      recovered.push(candidate);
    }
    return recovered;
  }

  async savePersistedResolutions(recoveryDir = this.recoveryDir) {
    const storePath = this.resolutionStorePath(recoveryDir);
    if (!storePath) return;
    const serialized = JSON.stringify({
      schema: "chariox.app-cutover-resolutions.v1",
      resolutions: Object.fromEntries(this.persistedResolutions.entries()),
    }, null, 2);
    await atomicWriteFsyncAndVerify(storePath, serialized);
  }

  resolutionKey(itemId, sha256) {
    return `${itemId}:${sha256 ?? "uncaptured"}`;
  }

  /** Tracks every in-flight AppTabs.open() from entry (before target creation/registration). */
  trackOpen(fn) {
    this.enforceLeaseExpiry();
    if (this.admissionClosed) {
      return Promise.reject(new BrowserControllerError(
        "app_cutover_active",
        "App Tab admission is closed while cutover is active",
      ));
    }
    let settle;
    const inflight = new Promise((resolve) => { settle = resolve; });
    this.inflightOpens.add(inflight);
    return Promise.resolve()
      .then(fn)
      .finally(() => {
        this.inflightOpens.delete(inflight);
        settle();
      });
  }

  isTargetPinned(targetId) {
    this.enforceLeaseExpiry();
    if (!targetId) return false;
    return this.admissionClosed
      || this.outgoingFences.has(targetId)
      || Boolean(this.active?.pinnedTargets.has(targetId));
  }

  isDocumentFenced(targetId) {
    this.enforceLeaseExpiry();
    return this.admissionClosed || this.outgoingFences.has(targetId);
  }

  assertMutationAllowed(targetId, { kind = "mutation", method = "" } = {}) {
    this.enforceLeaseExpiry();
    if (this.outgoingFences.has(targetId)) {
      throw new BrowserControllerError(
        "app_document_fenced",
        "Outgoing App document is fenced read-only while preserving drafts before navigation/reload",
      );
    }
    if (!this.admissionClosed) return;
    if (kind === "agent" && ALLOWED_CUTOVER_AGENT_CALLS.has(method)) return;
    throw new BrowserControllerError(
      "app_cutover_fenced",
      "App edits and new mutations are fenced read-only while cutover is active",
    );
  }

  isCallBlocked(targetId, method) {
    this.enforceLeaseExpiry();
    if (this.outgoingFences.has(targetId)) return true;
    if (!this.admissionClosed) return false;
    return !ALLOWED_CUTOVER_CALL_METHODS.has(method);
  }

  async setPageFence(tabs, sessionId, enabled, reason = "cutover", timeoutMs = this.captureTimeoutMs, ownerId = null) {
    if (!tabs?.connection) return false;
    const isEnable = Boolean(enabled);
    const expression = isEnable
      ? `(typeof globalThis.__charioxCutoverFence === "function" && globalThis.__charioxCutoverFence(true, ${JSON.stringify(reason)}, ${JSON.stringify(ownerId)}) === true)`
      : `globalThis.__charioxCutoverFence?.(false, ${JSON.stringify(reason)}, ${JSON.stringify(ownerId)}) ?? true`;
    let timer;
    const deadline = new Promise((_, reject) => {
      timer = setTimeout(() => reject(new BrowserControllerError(
        "app_cutover_fence_timeout",
        "Timed out installing read-only edit fence on App Tab",
      )), timeoutMs);
      timer.unref?.();
    });
    try {
      const reply = await Promise.race([
        tabs.connection.send("Runtime.evaluate", {
          expression,
          awaitPromise: true,
          returnByValue: true,
        }, sessionId, { timeoutMs }),
        deadline,
      ]);
      if (reply?.exceptionDetails) return false;
      return isEnable ? reply?.result?.value === true : true;
    } catch {
      return false;
    } finally {
      clearTimeout(timer);
    }
  }

  async settleInflightMutations(app, timeoutMs) {
    if (!app.agentRunning) return;
    let timer;
    const deadline = new Promise((_, reject) => {
      timer = setTimeout(() => reject(new BrowserControllerError(
        "app_cutover_settle_timeout",
        "In-flight App mutation did not settle within the cutover timeout",
      )), timeoutMs);
      timer.unref?.();
    });
    try {
      await Promise.race([app.agentRunning.catch(() => {}), deadline]);
    } finally {
      clearTimeout(timer);
    }
  }

  async captureLiveDraft(tabs, sessionId, app, { reason = "cutover", timeoutMs = this.captureTimeoutMs, ownerId = null } = {}) {
    let timer;
    const deadline = new Promise((_, reject) => {
      timer = setTimeout(() => reject(new BrowserControllerError(
        "app_cutover_capture_timeout",
        "Timed out capturing outgoing App draft before navigation/reload",
      )), timeoutMs);
      timer.unref?.();
    });
    let reply;
    try {
      reply = await Promise.race([
        tabs.connection.send("Runtime.evaluate", {
          expression: `globalThis.__charioxCutoverProtectOutgoing?.(${JSON.stringify(reason)}, ${JSON.stringify(timeoutMs)}, ${JSON.stringify(ownerId)})`,
          awaitPromise: true,
          returnByValue: true,
        }, sessionId, { timeoutMs }),
        deadline,
      ]);
    } finally {
      clearTimeout(timer);
    }
    if (reply?.exceptionDetails) {
      throw new BrowserControllerError(
        "app_cutover_capture_failed",
        reply.exceptionDetails?.exception?.description
          || reply.exceptionDetails?.text
          || "Failed to capture outgoing App draft before navigation/reload",
      );
    }
    const raw = reply?.result?.value;
    if (!raw || typeof raw !== "object" || raw.hookInstalled !== true) {
      throw new BrowserControllerError(
        "app_cutover_hook_absent",
        "App Tab cutover capture hook is absent or did not install the read-only fence",
      );
    }
    if (raw.ok === false) {
      throw new BrowserControllerError(
        raw.code || "app_cutover_capture_failed",
        raw.message || "Outgoing App draft producer failed before navigation/reload",
      );
    }
    return normalizeDraftRecord(raw, {
      entityId: app.targetId,
      origin: app.origin,
      installation: app.installation,
    });
  }

  async persistRecoveryCopy(kind, draft, { targetId = null, reason = null, recoveryDir = this.recoveryDir } = {}) {
    if (!recoveryDir || typeof recoveryDir !== "string" || !isAbsolute(recoveryDir)) {
      throw new BrowserControllerError(
        "app_cutover_recovery_unavailable",
        "Cannot proceed with dirty App draft: no durable migration-exempt recovery directory is configured",
      );
    }
    const id = `${kind}:${draft.installation || "app"}:${draft.entityId}:${draft.sha256.slice(0, 16)}`;
    const safeName = `${kind}-${draft.sha256.slice(0, 24)}-${randomUUID().slice(0, 8)}.json`;
    const copyPath = join(recoveryDir, safeName);
    const envelope = {
      schema: "chariox.app-cutover-recovery.v1",
      id,
      kind,
      reason,
      targetId,
      origin: draft.origin,
      installation: draft.installation,
      entityId: draft.entityId,
      baseRevision: draft.baseRevision,
      storageKey: draft.storageKey,
      documentKey: draft.documentKey ?? null,
      sha256: draft.sha256,
      bytes: draft.payloadBytes.byteLength,
      payloadBase64: draft.payloadBytes.toString("base64"),
    };
    await atomicWriteFsyncAndVerify(copyPath, JSON.stringify(envelope, null, 2));
    return {
      id,
      kind,
      reason,
      targetId,
      origin: draft.origin,
      installation: draft.installation,
      entityId: draft.entityId,
      baseRevision: draft.baseRevision,
      storageKey: draft.storageKey,
      documentKey: draft.documentKey ?? null,
      sha256: draft.sha256,
      semanticDigests: Array.isArray(draft.semanticDigests) ? draft.semanticDigests : [],
      bytes: draft.payloadBytes.byteLength,
      copyPath,
      dirty: true,
    };
  }

  /**
   * Pre-dispatch outgoing document protection for BOTH changed-assets open()
   * (Page.navigate) and reload() (Page.reload):
   * 1. Fence outgoing document read-only.
   * 2. Settle/cancel in-flight mutations on the outgoing document.
   * 3. Invoke the page's draft producer (beforeUpdate + form draft flush) under the fence.
   * 4. Durably commit and verify any dirty outgoing draft into the migration-exempt recovery store.
   * 5. On capture or durability failure/timeout, release the fence and throw (aborting navigation/reload).
   * 6. Otherwise hold the fence continuously until Page.frameNavigated replaces the document.
   */
  async protectOutgoingDocument(tabs, sessionId, app, { reason = "navigate", timeoutMs = this.captureTimeoutMs, recoveryDir = this.recoveryDir } = {}) {
    this.outgoingFences.set(app.targetId, { documentId: app.document, reason });
    try {
      const fenced = await this.setPageFence(tabs, sessionId, true, reason, timeoutMs);
      if (!fenced) {
        throw new BrowserControllerError(
          "app_cutover_fence_failed",
          "Failed to install and confirm read-only edit fence on outgoing App document",
        );
      }
      await this.settleInflightMutations(app, timeoutMs);
      const draft = await this.captureLiveDraft(tabs, sessionId, app, { reason, timeoutMs });
      if (draft?.dirty) {
        const entry = await this.persistRecoveryCopy(`outgoing-${reason}`, draft, {
          targetId: app.targetId,
          reason,
          recoveryDir,
        });
        this.outgoingCopies.set(entry.id, entry);
        if (this.active) this.active.outgoingCopies.set(entry.id, entry);
        return entry;
      }
      return null;
    } catch (error) {
      await this.releaseOutgoingFence(tabs, sessionId, app);
      throw error;
    }
  }

  async releaseOutgoingFence(tabs, sessionId, app) {
    this.outgoingFences.delete(app.targetId);
    if (!this.admissionClosed) {
      await this.setPageFence(tabs, sessionId, false, "released").catch(() => {});
    }
  }

  onFrameNavigated(targetId, documentId = null) {
    this.outgoingFences.delete(targetId);
    if (this.active) {
      const tracked = this.active.trackedTabs.get(targetId);
      if (tracked) {
        if (tracked.documentId !== documentId || documentId !== null) {
          this.active.navigatedTargets.set(targetId, {
            previousDocumentId: tracked.documentId ?? null,
            currentDocumentId: documentId,
          });
        }
      } else if (this.active.pendingCaptureDocuments?.has(targetId)) {
        const previousDocumentId = this.active.pendingCaptureDocuments.get(targetId) ?? null;
        if (previousDocumentId !== documentId || documentId !== null) {
          this.active.navigatedTargets.set(targetId, {
            previousDocumentId,
            currentDocumentId: documentId,
          });
        }
      }
    }
  }

  onTargetDetached(app) {
    if (!app) return;
    this.outgoingFences.delete(app.targetId);
    if (this.active && this.active.trackedTabs.has(app.targetId)) {
      const tracked = this.active.trackedTabs.get(app.targetId);
      if (tracked && !this.active.resolutions.has(tracked.id)) {
        this.active.missingTargets.add(app.targetId);
      }
    }
  }

  /**
   * Begins the attested L17 predecessor cutover barrier:
   * 1. Closes host-wide admission for new Tabs and ordinary mutations.
   * 2. Settles all in-flight open() calls before inventorying.
   * 3. Pins every live Tab (foreground AND background), fences it read-only,
   *    invokes its draft producer, and durably copies dirty drafts.
   * 4. Directly inventories persisted predecessor-profile Chromium stores
   *    (LocalStorage & IndexedDB) before any legacy view initializes.
   */
  async begin(tabs, {
    recoveryDir = this.recoveryDir,
    profileDir = this.profileDir,
    profileDraftReader = this.profileDraftReader,
    timeoutMs = this.captureTimeoutMs,
    operationId = null,
    operation_id = null,
    leaseTtlMs = null,
    lease_ttl_ms = null,
  } = {}) {
    const cutoverId = `cutover-${randomUUID()}`;
    const opId = typeof (operationId ?? operation_id) === "string" && (operationId ?? operation_id).trim()
      ? (operationId ?? operation_id).trim()
      : cutoverId;
    if (this.abortedOperations.has(opId)) {
      throw new BrowserControllerError(
        "app_cutover_aborted",
        `Late cutover Begin rejected: operation ${opId} was already aborted`,
      );
    }
    if (this.usedOperationIds.has(opId)) {
      throw new BrowserControllerError(
        "app_cutover_operation_reused",
        `Cutover Begin rejected: operation ${opId} was already used for an earlier capture; use Verify or start a fresh operationId`,
      );
    }
    this.usedOperationIds.add(opId);
    const rawTtl = Number(leaseTtlMs ?? lease_ttl_ms ?? this.leaseTtlMs);
    const ttlMs = Number.isFinite(rawTtl) && rawTtl > 0 ? Math.min(rawTtl, DEFAULT_LEASE_TTL_MS) : this.leaseTtlMs;
    const state = {
      id: cutoverId,
      operationId: opId,
      leaseExpiresAt: Date.now() + ttlMs,
      recoveryDir,
      pinnedTargets: new Set(),
      trackedTabs: new Map(), // targetId -> TabRecord
      pendingCaptureDocuments: new Map(), // targetId -> pre-capture documentId
      outgoingCopies: new Map(this.outgoingCopies),
      profileDrafts: new Map(), // id -> RecoveryItem
      missingTargets: new Set(),
      navigatedTargets: new Map(), // targetId -> { previousDocumentId, currentDocumentId }
      unreadableProfileError: null,
      resolutions: new Map(), // itemId -> Resolution
    };

    // Arm the controller lease BEFORE closing admission so any error or stall during
    // in-flight settlement, resolution reload, or capture cannot wedge admission closed.
    this.boundTabs = tabs ?? this.boundTabs;
    this.active = state;
    this.admissionClosed = true;
    this.armLeaseTimer(tabs, state);

    const unwindOwnedFence = async (reason) => {
      for (const [sessionId, app] of (tabs?.apps ?? new Map()).entries()) {
        if (!this.outgoingFences.has(app.targetId)) {
          await this.setPageFence(tabs, sessionId, false, reason, this.captureTimeoutMs, cutoverId).catch(() => {});
        }
      }
      if (this.active?.id === cutoverId) {
        this.clearLeaseTimer();
        this.admissionClosed = false;
        this.active = null;
      }
    };

    try {
      // Wait for any in-flight expiry unfence cleanup from a prior operation so it cannot
      // race against and clear the replacement operation's page fences.
      if (this.pendingUnfence) await this.pendingUnfence.catch(() => {});
      await Promise.allSettled([...this.inflightOpens]);

      if ((opId && this.abortedOperations.has(opId)) || this.active?.id !== cutoverId) {
        await unwindOwnedFence("abort");
        throw new BrowserControllerError(
          "app_cutover_aborted",
          `Cutover Begin aborted while settling in-flight opens (${opId ?? cutoverId})`,
        );
      }

      await this.loadPersistedResolutions(recoveryDir);
      // Rebuild unresolved outgoing recovery copies written before a controller restart.
      try {
        const persistedOutgoing = await this.loadPersistedOutgoingCopies(recoveryDir);
        for (const item of persistedOutgoing) {
          if (!state.outgoingCopies.has(item.id)) state.outgoingCopies.set(item.id, item);
          if (!this.outgoingCopies.has(item.id)) this.outgoingCopies.set(item.id, item);
        }
      } catch (error) {
        state.unreadableProfileError = String(error?.message ?? error);
      }

    const CUTOVER_TAB_CAPTURE_CONCURRENCY = 8;
    const liveEntries = [...(tabs?.apps ?? new Map()).entries()];
    const trackedResults = new Array(liveEntries.length);
    for (const [, app] of liveEntries) {
      // Snapshot the loader/document ID BEFORE fencing, capturing, or writing any recovery
      // copy so a reload during any pending await is bound to the document that produced the
      // draft and never silently reassigned to the unfenced replacement document.
      state.pinnedTargets.add(app.targetId);
      state.pendingCaptureDocuments.set(app.targetId, app.document ?? null);
    }
    let nextTabIdx = 0;
    const captureWorker = async () => {
      while (nextTabIdx < liveEntries.length) {
        const idx = nextTabIdx++;
        const [sessionId, app] = liveEntries[idx];
        const capturedDocumentId = state.pendingCaptureDocuments.get(app.targetId) ?? (app.document ?? null);
        let pageFenced = false;
        let trackedEntry;
        try {
          // Install and confirm the live page edit fence BEFORE waiting for in-flight
          // mutations to settle so a settlement timeout leaves the Tab physically fenced
          // read-only rather than interactive during discard approval.
          pageFenced = await this.setPageFence(tabs, sessionId, true, "cutover", timeoutMs, cutoverId);
          if (!pageFenced) {
            throw new BrowserControllerError(
              "app_cutover_fence_failed",
              "Failed to install and confirm read-only edit fence on App Tab",
            );
          }
          await this.settleInflightMutations(app, timeoutMs);
          const draft = await this.captureLiveDraft(tabs, sessionId, app, { reason: "cutover", timeoutMs, ownerId: cutoverId });
          const itemId = `tab:${app.targetId}`;
          if (draft?.dirty) {
            const copy = await this.persistRecoveryCopy("live-tab", draft, {
              targetId: app.targetId,
              reason: "cutover",
              recoveryDir,
            });
            trackedEntry = {
              ...copy,
              id: itemId,
              sessionId,
              documentId: capturedDocumentId,
              background: Boolean(app.background),
              pageFenced: true,
              captureError: null,
            };
          } else {
            trackedEntry = {
              id: itemId,
              kind: "live-tab",
              targetId: app.targetId,
              sessionId,
              documentId: capturedDocumentId,
              origin: app.origin,
              installation: app.installation,
              background: Boolean(app.background),
              dirty: false,
              baseRevision: null,
              sha256: null,
              copyPath: null,
              pageFenced: true,
              captureError: null,
            };
          }
        } catch (error) {
          trackedEntry = {
            id: `tab:${app.targetId}`,
            kind: "live-tab",
            targetId: app.targetId,
            sessionId,
            documentId: capturedDocumentId,
            origin: app.origin,
            installation: app.installation,
            background: Boolean(app.background),
            dirty: true,
            baseRevision: null,
            sha256: null,
            copyPath: null,
            pageFenced,
            captureError: String(error?.message ?? error),
          };
        } finally {
          state.pendingCaptureDocuments.delete(app.targetId);
        }
        trackedResults[idx] = [app.targetId, trackedEntry];
        if ((app.document ?? null) !== capturedDocumentId) {
          state.navigatedTargets.set(app.targetId, {
            previousDocumentId: capturedDocumentId,
            currentDocumentId: app.document ?? null,
          });
        }
      }
    };
    const workerCount = Math.min(CUTOVER_TAB_CAPTURE_CONCURRENCY, liveEntries.length);
    if (workerCount > 0) {
      await Promise.all(Array.from({ length: workerCount }, () => captureWorker()));
    }
    for (const pair of trackedResults) {
      if (pair) state.trackedTabs.set(pair[0], pair[1]);
    }

    const reader = profileDraftReader ?? (profileDir ? () => readProfileDraftsFromDisk(profileDir) : null);
    if (reader) {
      try {
        const rawDrafts = await reader();
        for (const item of rawDrafts ?? []) {
          const normalized = item?.payloadBytes
            ? item
            : normalizeDraftRecord(item, { entityId: item?.entityId ?? "profile-draft" });
          if (!normalized?.dirty) continue;
          const copy = await this.persistRecoveryCopy("profile-draft", normalized, {
            reason: "predecessor-profile",
            recoveryDir,
          });
          state.profileDrafts.set(copy.id, copy);
        }
      } catch (error) {
        state.unreadableProfileError = String(error?.message ?? error);
      }
    }

    // Hydrate previously persisted verified resolutions ONLY when the exact captured
    // content digest (64-hex sha256) matches and capture succeeded, OR reconcile residual
    // live/disk drafts whose exact bytes were confirmed by a controller-verified Save
    // (for example, Univer's shipped save_workbook leaves its LocalStorage draft key in place).
    const hydrateResolved = (item) => {
      if (!item || item.captureError || typeof item.sha256 !== "string" || !/^[0-9a-f]{64}$/i.test(item.sha256)) {
        return;
      }
      const saved = this.persistedResolutions.get(this.resolutionKey(item.id, item.sha256));
      if (saved && saved.sha256 === item.sha256) {
        if (saved.kind === "saved") {
          // Never trust a persisted Saved resolution without live proof that it is still
          // the current durable backend revision/content (e.g. after a controller restart).
          const current = this.findCurrentSaveReceipt(item);
          if (current && current.receiptId === saved.saveReceiptId && this.isSaveReceiptCurrentForItem(current, item)) {
            state.resolutions.set(item.id, { ...saved, cutoverId });
            return;
          }
        } else {
          state.resolutions.set(item.id, { ...saved, cutoverId });
          return;
        }
      }
      const receipt = this.findMatchingSaveReceipt(item);
      if (receipt) {
        const autoResolution = {
          itemId: item.id,
          kind: "saved",
          revision: item.baseRevision ?? null,
          savedRevision: receipt.revision,
          saveReceiptId: receipt.receiptId,
          sha256: item.sha256,
          cutoverId,
        };
        state.resolutions.set(item.id, autoResolution);
      }
    };
    for (const tab of state.trackedTabs.values()) hydrateResolved(tab);
    for (const copy of state.outgoingCopies.values()) hydrateResolved(copy);
    for (const draft of state.profileDrafts.values()) hydrateResolved(draft);

    // If Abort arrived while capturing live Tabs or reading profile stores,
    // unwind immediately instead of leaving pages or admission fenced.
    if ((opId && this.abortedOperations.has(opId)) || this.active?.id !== cutoverId) {
      await unwindOwnedFence("abort");
      throw new BrowserControllerError(
        "app_cutover_aborted",
        `Cutover Begin was aborted before completion (${opId ?? cutoverId})`,
      );
    }

    const verification = this.verify(tabs, { operationId: opId, leaseTtlMs: ttlMs });
    return {
      cutoverId,
      operationId: opId,
      leaseExpiresAt: state.leaseExpiresAt,
      leaseRemainingMs: verification.leaseRemainingMs ?? 0,
      status: verification.ready ? "ready" : "holding",
      admissionClosed: this.admissionClosed,
      pinnedTargets: [...state.pinnedTargets],
      liveTabs: [...state.trackedTabs.values()],
      outgoingCopies: [...state.outgoingCopies.values()],
      profileDrafts: [...state.profileDrafts.values()],
      unreadableProfileError: state.unreadableProfileError,
      blockers: verification.blockers,
      saveReceipts: verification.saveReceipts ?? [],
      savedResolutions: verification.savedResolutions ?? [],
    };
    } catch (error) {
      await unwindOwnedFence("begin_error");
      throw error;
    }
  }

  /**
   * Records a verified resolution for a tracked item (live Tab, outgoing copy,
   * or predecessor-profile draft) and persists it under recoveryDir so it survives
   * Abort + retry Begin for the exact same (itemId, sha256):
   * - `saved`: requires a controller-recorded backend save receipt (never forgeable by
   *   arbitrary strings) matching saveReceiptId, savedRevision, and item.sha256.
   * - `exported`: requires an absolute `exportPath` whose on-disk bytes match `item.sha256`.
   * - `discarded`: requires kernel-authenticated `_authenticatedOwner` (never trusting
   *   caller-only `confirmedBy`), exact `confirmedItemId === itemId`, and either exact
   *   `(revision, sha256)` match for captured drafts or explicit `acknowledgeCaptureFailure`
   *   + `confirmedReason` for uncaptured items.
   */
  async resolveItem({
    itemId,
    kind,
    operationId = null,
    operation_id = null,
    revision = null,
    sha256 = null,
    saveReceiptId = null,
    savedRevision = null,
    exportPath = null,
    confirmedBy = null,
    _authenticatedOwner = null,
    confirmedItemId = null,
    acknowledgeCaptureFailure = false,
    confirmedReason = null,
    recoveryDir = this.recoveryDir,
    profileDir = this.profileDir,
    profileDraftReader = this.profileDraftReader,
    readExportFile = readFile,
  }, tabs = null) {
    const requestedOperationId = typeof (operationId ?? operation_id) === "string" && (operationId ?? operation_id).trim()
      ? (operationId ?? operation_id).trim()
      : null;
    // Snapshot the active cutover BEFORE any async I/O so an operation expiry or
    // replacement during loadPersistedResolutions() can never silently bind to the new capture.
    const expectedCutoverId = this.active?.id ?? null;
    const expectedOperationId = this.active?.operationId ?? null;
    if (requestedOperationId && expectedOperationId && requestedOperationId !== expectedOperationId) {
      throw new BrowserControllerError(
        "app_cutover_operation_changed",
        `Cutover operation mismatch: confirmation bound to ${requestedOperationId}, active operation is ${expectedOperationId}`,
      );
    }
    await this.loadPersistedResolutions(recoveryDir);
    if (expectedCutoverId !== null && this.active?.id !== expectedCutoverId) {
      throw new BrowserControllerError(
        "app_cutover_operation_changed",
        "Cutover operation changed or expired while loading persisted resolutions",
      );
    }
    let item = this.findTrackedItem(itemId);
    // Allow owner resolution even after Abort (when this.active is null) by locating
    // outgoing copies, predecessor profile drafts, or live tabs directly.
    if (!item && this.outgoingCopies.has(itemId)) {
      item = this.outgoingCopies.get(itemId);
    }
    if (!item && !this.active) {
      const reader = profileDraftReader ?? (profileDir ? () => readProfileDraftsFromDisk(profileDir) : null);
      if (reader) {
        const rawDrafts = await reader().catch(() => []);
        for (const raw of rawDrafts ?? []) {
          const normalized = raw?.payloadBytes ? raw : normalizeDraftRecord(raw, { entityId: raw?.entityId ?? "profile-draft" });
          if (!normalized?.dirty) continue;
          const id = `profile-draft:${normalized.installation || "app"}:${normalized.entityId}:${normalized.sha256.slice(0, 16)}`;
          if (id === itemId) {
            item = {
              id,
              kind: "profile-draft",
              origin: normalized.origin,
              installation: normalized.installation,
              baseRevision: normalized.baseRevision,
              sha256: normalized.sha256,
              semanticDigests: normalized.semanticDigests ?? [],
              documentKey: normalized.documentKey ?? null,
              captureError: null,
            };
            break;
          }
        }
      }
      if (!item && tabs?.apps && typeof itemId === "string" && itemId.startsWith("tab:")) {
        const targetId = itemId.slice(4);
        for (const [sessionId, app] of tabs.apps.entries()) {
          if (app.targetId !== targetId) continue;
          try {
            const draft = await this.captureLiveDraft(tabs, sessionId, app, { reason: "resolve" });
            if (draft?.dirty) {
              item = {
                id: itemId,
                kind: "live-tab",
                targetId,
                origin: draft.origin || app.origin,
                installation: draft.installation || app.installation,
                baseRevision: draft.baseRevision,
                sha256: draft.sha256,
                semanticDigests: draft.semanticDigests ?? [],
                documentKey: draft.documentKey ?? null,
                captureError: null,
              };
            }
          } catch (error) {
            item = { id: itemId, kind: "live-tab", targetId, baseRevision: null, sha256: null, captureError: String(error?.message ?? error) };
          } finally {
            if (!this.admissionClosed && !this.outgoingFences.has(targetId)) {
              await this.setPageFence(tabs, sessionId, false, "resolve-done").catch(() => {});
            }
          }
          break;
        }
      }
    }
    if (!item) {
      throw new BrowserControllerError("app_cutover_unknown_item", `Unknown cutover item: ${itemId}`);
    }
    const expectedSha256 = item.sha256 ?? null;
    if ((item.captureError || !item.sha256) && !requestedOperationId) {
      throw new BrowserControllerError(
        "app_cutover_resolution_mismatch",
        "Uncaptured Tab discard confirmation must explicitly bind to operationId",
      );
    }
    if (requestedOperationId && (!expectedCutoverId || this.active?.operationId !== requestedOperationId)) {
      throw new BrowserControllerError(
        "app_cutover_operation_changed",
        `Cutover operation ${requestedOperationId} is not the active capture`,
      );
    }
    if (!["saved", "exported", "discarded"].includes(kind)) {
      throw new BrowserControllerError("invalid_request", "Cutover resolution kind must be saved, exported, or discarded");
    }
    if (item.captureError && kind !== "discarded") {
      throw new BrowserControllerError("app_cutover_unverified_item", "An uncaptured Tab cannot be marked saved or exported");
    }
    const expectedRevision = item.baseRevision ?? null;
    const suppliedRevision = revision === null || revision === undefined ? null : String(revision);

    if (kind === "discarded") {
      const authenticatedOwner = typeof _authenticatedOwner === "string" && _authenticatedOwner.trim()
        ? _authenticatedOwner.trim()
        : null;
      if (!authenticatedOwner) {
        throw new BrowserControllerError(
          "app_cutover_discard_unconfirmed",
          "Discard confirmation requires a kernel-authenticated owner identity",
        );
      }
      if (confirmedBy !== null && confirmedBy !== undefined && String(confirmedBy).trim() !== authenticatedOwner) {
        throw new BrowserControllerError(
          "app_cutover_discard_unconfirmed",
          "Discard confirmedBy does not match the kernel-authenticated owner identity",
        );
      }
      if (confirmedItemId !== item.id) {
        throw new BrowserControllerError("app_cutover_resolution_mismatch", "Discard confirmation must explicitly bind to confirmedItemId");
      }
      if (item.captureError) {
        if (item.kind === "live-tab" && item.pageFenced !== true) {
          throw new BrowserControllerError(
            "app_cutover_tab_unfenced",
            "Cannot discard an uncaptured App Tab whose live read-only page fence was not confirmed",
          );
        }
        if (acknowledgeCaptureFailure !== true || typeof confirmedReason !== "string" || !confirmedReason.trim()) {
          throw new BrowserControllerError(
            "app_cutover_discard_unconfirmed",
            "Discarding an uncaptured Tab requires acknowledgeCaptureFailure=true and a non-empty confirmedReason",
          );
        }
      } else if (suppliedRevision !== expectedRevision || sha256 !== item.sha256) {
        throw new BrowserControllerError(
          "app_cutover_resolution_mismatch",
          "Discard confirmation must match the exact (revision, sha256) of the captured draft",
        );
      }
    } else if (kind === "exported") {
      if (typeof exportPath !== "string" || !isAbsolute(exportPath) || !item.sha256 || sha256 !== item.sha256) {
        throw new BrowserControllerError(
          "app_cutover_resolution_mismatch",
          "Export resolution must carry an absolute exportPath and match the exact draft sha256",
        );
      }
      let exportedBytes;
      try {
        exportedBytes = await readExportFile(exportPath);
      } catch (error) {
        throw new BrowserControllerError(
          "app_cutover_export_unverified",
          `Exported file could not be read for verification: ${error?.message ?? error}`,
        );
      }
      const actualSha = sha256Hex(exportedBytes);
      let verified = actualSha === item.sha256;
      if (!verified) {
        try {
          const parsed = JSON.parse(exportedBytes.toString("utf8"));
          if (parsed?.schema === "chariox.app-cutover-recovery.v1" && typeof parsed.payloadBase64 === "string") {
            verified = sha256Hex(Buffer.from(parsed.payloadBase64, "base64")) === item.sha256;
          }
        } catch {}
      }
      if (!verified) {
        throw new BrowserControllerError(
          "app_cutover_resolution_mismatch",
          "Exported file contents do not match the captured draft sha256",
        );
      }
    } else if (kind === "saved") {
      if (typeof saveReceiptId !== "string" || !saveReceiptId.trim()) {
        throw new BrowserControllerError(
          "app_cutover_save_unverified",
          "Saved resolution requires a verified backend saveReceiptId",
        );
      }
      const committedRevision = savedRevision === null || savedRevision === undefined ? null : String(savedRevision).trim();
      if (!committedRevision) {
        throw new BrowserControllerError(
          "app_cutover_save_unverified",
          "Saved resolution requires the committed savedRevision",
        );
      }
      if (!item.sha256 || sha256 !== item.sha256) {
        throw new BrowserControllerError(
          "app_cutover_resolution_mismatch",
          "Saved resolution must match the exact captured draft sha256",
        );
      }
      const recorded = this.verifiedSaveReceipts.get(saveReceiptId.trim());
      if (!recorded
        || recorded.revision !== committedRevision
        || !this.isSaveReceiptCurrentForItem(recorded, item)) {
        throw new BrowserControllerError(
          "app_cutover_save_unverified",
          "Saved resolution does not match the current controller-verified backend save receipt for this exact capture",
        );
      }
    }

    const resolution = {
      itemId,
      kind,
      revision: suppliedRevision,
      savedRevision: savedRevision === null || savedRevision === undefined ? null : String(savedRevision),
      saveReceiptId,
      sha256: item.sha256 ?? sha256,
      exportPath,
      confirmedBy: kind === "discarded" ? String(_authenticatedOwner).trim() : confirmedBy,
      confirmedItemId,
      cutoverId: expectedCutoverId,
    };
    if (expectedCutoverId !== null) {
      // Bind across async export reads: apply to this.active ONLY if the exact same
      // cutover operation, operationId, and captured digest are still active!
      const stillSameOperation = this.active?.id === expectedCutoverId
        && (!requestedOperationId || this.active?.operationId === requestedOperationId);
      const currentItem = stillSameOperation ? this.findTrackedItem(itemId) : null;
      const stillSameContent = Boolean(currentItem) && (currentItem.sha256 ?? null) === expectedSha256;
      if (stillSameOperation && stillSameContent) {
        this.active.resolutions.set(itemId, resolution);
        if (item.targetId) this.active.missingTargets.delete(item.targetId);
      } else if (item.captureError || !expectedSha256) {
        throw new BrowserControllerError(
          "app_cutover_operation_changed",
          "Cutover operation changed or expired before uncaptured resolution completed",
        );
      }
    } else if (item.captureError || !item.sha256) {
      throw new BrowserControllerError(
        "app_cutover_not_started",
        "Uncaptured Tab discard approval must bind to an active held cutover operation",
      );
    }
    // Persist cross-attempt resolution ONLY for immutable resolutions (exported / discarded)
    // bound to a real captured content SHA-256. Saved resolutions require live verification
    // against the current backend save receipt so a later superseding save or controller
    // restart can never pass a stale draft as Saved.
    if (kind !== "saved" && !item.captureError && typeof item.sha256 === "string" && /^[0-9a-f]{64}$/i.test(item.sha256)) {
      this.persistedResolutions.set(this.resolutionKey(item.id, item.sha256), resolution);
      await this.savePersistedResolutions(recoveryDir);
    }
    if (this.outgoingCopies.has(itemId) && this.outgoingCopies.get(itemId)?.sha256 === item.sha256) {
      this.outgoingCopies.delete(itemId);
    }
    return resolution;
  }

  findTrackedItem(itemId) {
    if (!this.active) return null;
    for (const tab of this.active.trackedTabs.values()) {
      if (tab.id === itemId) return tab;
    }
    return this.active.outgoingCopies.get(itemId) ?? this.active.profileDrafts.get(itemId) ?? null;
  }

  /**
   * Verifies whether the attested host is clear to stop and activate L18.
   * Renews the active lease while keeping admission and edit fences held.
   */
  verify(tabs, { operationId = null, operation_id = null, leaseTtlMs = null, lease_ttl_ms = null } = {}) {
    this.enforceLeaseExpiry(tabs);
    if (!this.active) {
      return {
        ready: false,
        admissionClosed: this.admissionClosed,
        blockers: [{ kind: "cutover_not_started", message: "Cutover barrier has not been started or its lease expired" }],
      };
    }
    const opId = typeof (operationId ?? operation_id) === "string" && (operationId ?? operation_id).trim()
      ? (operationId ?? operation_id).trim()
      : null;
    if (opId && this.active.operationId && opId !== this.active.operationId) {
      return {
        ready: false,
        cutoverId: this.active.id,
        operationId: this.active.operationId,
        admissionClosed: this.admissionClosed,
        blockers: [{
          kind: "cutover_operation_mismatch",
          message: `Cutover operation mismatch (expected ${this.active.operationId}, got ${opId})`,
        }],
      };
    }
    const rawTtl = Number(leaseTtlMs ?? lease_ttl_ms ?? this.leaseTtlMs);
    const ttlMs = Number.isFinite(rawTtl) && rawTtl > 0 ? Math.min(rawTtl, DEFAULT_LEASE_TTL_MS) : this.leaseTtlMs;
    this.active.leaseExpiresAt = Date.now() + ttlMs;
    this.armLeaseTimer(tabs, this.active);
    const blockers = [];
    const savedResolutions = [];
    if (this.active.unreadableProfileError) {
      blockers.push({
        kind: "unreadable_profile",
        message: this.active.unreadableProfileError,
      });
    }
    const isItemResolved = (item) => {
      const res = this.active.resolutions.get(item.id);
      if (!res) return false;
      if (res.cutoverId && res.cutoverId !== this.active.id) return false;
      if (item.captureError || !item.sha256) {
        if (item.kind === "live-tab" && item.pageFenced !== true) return false;
        return res.kind === "discarded" && res.cutoverId === this.active.id;
      }
      if (res.sha256 !== item.sha256) return false;
      if (res.kind === "saved") {
        // Revalidate every Saved resolution against the CURRENT durable save receipt at
        // every Verify / CommitStop check so a superseding save while held immediately blocks.
        const current = this.findCurrentSaveReceipt(item);
        const valid = Boolean(
          current
          && current.receiptId === res.saveReceiptId
          && this.isSaveReceiptCurrentForItem(current, item),
        );
        if (valid) {
          savedResolutions.push({
            itemId: item.id,
            targetId: item.targetId ?? null,
            origin: item.origin || current.origin || "",
            installation: current.installation || item.installation || "",
            documentKey: item.documentKey ?? current.documentKey ?? null,
            baseRevision: item.baseRevision ?? null,
            sha256: item.sha256 ?? null,
            semanticDigests: Array.isArray(item.semanticDigests) ? item.semanticDigests : [],
            saveReceiptId: res.saveReceiptId ?? null,
            savedRevision: res.savedRevision ?? null,
            recordedAtMs: current.recordedAtMs ?? 0,
          });
        }
        return valid;
      }
      return true;
    };
    const liveAppsByTarget = new Map(
      [...(tabs?.apps ?? new Map()).values()].map((app) => [app.targetId, app]),
    );
    for (const [targetId, tab] of this.active.trackedTabs.entries()) {
      const resolved = isItemResolved(tab);
      const liveApp = liveAppsByTarget.get(targetId) ?? null;
      if (this.active.missingTargets.has(targetId) || (!liveApp && tab.dirty && !resolved)) {
        blockers.push({
          kind: "missing_tab",
          itemId: tab.id,
          targetId,
          message: `Tracked App Tab ${targetId} disappeared during cutover before verified resolution`,
        });
        continue;
      }
      // A still-open Tab whose live read-only page fence was never confirmed stays interactive
      // and must keep blocking shutdown even if a discard confirmation was attempted.
      if (liveApp != null && tab.pageFenced !== true) {
        blockers.push({
          kind: "unfenced_tab",
          itemId: tab.id,
          targetId,
          message: `Tracked App Tab ${targetId} could not be fenced read-only; restart cutover or close the Tab after saving`,
        });
        continue;
      }
      // A same-target reload or top-level navigation replaces the fenced document with a fresh
      // unfenced bridge: block readiness so a fresh Begin can fence and capture the new document.
      const navigated = this.active.navigatedTargets.has(targetId)
        || (liveApp != null && (tab.documentId ?? null) !== (liveApp.document ?? null));
      if (navigated) {
        blockers.push({
          kind: "tab_navigated",
          itemId: tab.id,
          targetId,
          previousDocumentId: tab.documentId ?? null,
          currentDocumentId: liveApp?.document ?? null,
          message: `Tracked App Tab ${targetId} reloaded or navigated after cutover capture; restart cutover to fence and capture the replacement document`,
        });
        continue;
      }
      if (tab.captureError && !resolved) {
        blockers.push({
          kind: "uncaptured_tab",
          itemId: tab.id,
          targetId,
          message: tab.captureError,
        });
      } else if (tab.dirty && !resolved) {
        blockers.push({
          kind: "dirty_tab",
          itemId: tab.id,
          targetId,
          background: tab.background,
          baseRevision: tab.baseRevision,
          sha256: tab.sha256,
          copyPath: tab.copyPath,
          message: `Dirty App Tab ${targetId} requires verified save, export, or exact (revision, sha256) discard`,
        });
      }
    }
    for (const [targetId, liveApp] of liveAppsByTarget.entries()) {
      if (!this.active.trackedTabs.has(targetId)) {
        blockers.push({
          kind: "untracked_tab",
          targetId,
          origin: liveApp.origin,
          message: `Untracked App Tab ${targetId} appeared after cutover capture`,
        });
      }
    }
    for (const copy of this.active.outgoingCopies.values()) {
      if (!isItemResolved(copy)) {
        blockers.push({
          kind: "outgoing_draft",
          itemId: copy.id,
          targetId: copy.targetId,
          baseRevision: copy.baseRevision,
          sha256: copy.sha256,
          copyPath: copy.copyPath,
          message: `Outgoing App draft ${copy.id} requires verified resolution before cutover`,
        });
      }
    }
    for (const draft of this.active.profileDrafts.values()) {
      if (!isItemResolved(draft)) {
        blockers.push({
          kind: "profile_draft",
          itemId: draft.id,
          origin: draft.origin,
          installation: draft.installation,
          baseRevision: draft.baseRevision,
          sha256: draft.sha256,
          copyPath: draft.copyPath,
          message: `Predecessor profile draft ${draft.id} requires verified resolution before cutover`,
        });
      }
    }
    return {
      ready: blockers.length === 0,
      cutoverId: this.active.id,
      admissionClosed: this.admissionClosed,
      leaseRemainingMs: Math.max(0, this.active.leaseExpiresAt - Date.now()),
      blockers,
      saveReceipts: this.listVerifiedSaveReceipts(),
      savedResolutions,
    };
  }

  /**
   * Aborts an active cutover barrier conditionally on the operation it owns,
   * records the operationId so any late Begin for that operation is rejected,
   * and reopens admission & page edit fences only if this Abort owns the active barrier.
   */
  async abort(tabs, { operationId = null, operation_id = null } = {}) {
    const previous = this.active;
    const suppliedOpId = typeof (operationId ?? operation_id) === "string" && (operationId ?? operation_id).trim()
      ? (operationId ?? operation_id).trim()
      : null;
    const opId = suppliedOpId ?? previous?.operationId ?? null;
    if (opId) this.recordAbortedOperation(opId);
    if (suppliedOpId && previous?.operationId && suppliedOpId !== previous.operationId) {
      return {
        aborted: false,
        ignored: true,
        reason: "operation_mismatch",
        operationId: suppliedOpId,
        activeOperationId: previous.operationId,
        admissionClosed: this.admissionClosed,
      };
    }
    this.clearLeaseTimer();
    this.admissionClosed = false;
    this.active = null;
    for (const [sessionId, app] of (tabs?.apps ?? new Map()).entries()) {
      if (!this.outgoingFences.has(app.targetId)) {
        await this.setPageFence(tabs, sessionId, false, "abort").catch(() => {});
      }
    }
    return { aborted: true, operationId: opId, admissionClosed: this.admissionClosed };
  }
}
