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
const MAX_DRAFT_BYTES = 2 * 1024 * 1024;
const LEVELDB_MAGIC_LO = 0x8b80fb57;
const LEVELDB_MAGIC_HI = 0xdb477524;
const ALLOWED_CUTOVER_AGENT_CALLS = new Set(["state", "registrations", "changes", "clear_confirmation"]);
const ALLOWED_CUTOVER_CALL_METHODS = new Set([
  "view_state", "view_changes", "view_actions", "view_account",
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
  if (encoding === 1) return body.toString("utf8");
  if (encoding === 0) return body.toString("utf16le");
  return buf.toString("utf8");
}

function extractRevisionFromPayload(value) {
  if (value && typeof value === "object") {
    const rev = value.baseRevision ?? value.base_revision ?? value.revision ?? null;
    if (rev !== null && rev !== undefined) return String(rev);
    for (const v of Object.values(value)) {
      if (typeof v === "string" && v.startsWith("{")) {
        try {
          const parsed = JSON.parse(v);
          const nested = parsed?.baseRevision ?? parsed?.base_revision ?? parsed?.revision ?? null;
          if (nested !== null && nested !== undefined) return String(nested);
        } catch {}
      }
    }
  }
  return null;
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
      if (sep < 0) continue;
      const origin = key.subarray(1, sep).toString("utf8");
      const label = parseAppOriginLabel(origin);
      if (!label) continue;
      const storageKey = decodeChromiumString(key.subarray(sep + 1));
      const storageVal = decodeChromiumString(value);
      if (!storageKey || !storageVal || storageVal === "{}" || storageVal === "null") continue;
      let bucket = byOrigin.get(origin);
      if (!bucket) {
        bucket = { origin, label, entries: {} };
        byOrigin.set(origin, bucket);
      }
      bucket.entries[storageKey] = storageVal;
    }
    for (const bucket of [...byOrigin.values()].sort((a, b) => a.origin.localeCompare(b.origin))) {
      const keys = Object.keys(bucket.entries).sort();
      if (keys.length === 0) continue;
      const normalized = normalizeDraftRecord({
        dirty: true,
        entityId: `localstorage:${bucket.label}:${keys[0]}`,
        origin: bucket.origin,
        installation: bucket.label,
        storageKey: keys[0],
        payload: bucket.entries,
      }, { entityId: `localstorage:${bucket.label}`, origin: bucket.origin, installation: bucket.label });
      if (normalized?.dirty) drafts.push(normalized);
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
      // Extract live IndexedDB records associated with chariox form drafts (or non-metadata object store values).
      const rawRecords = [];
      for (const { key, value } of live.values()) {
        const keyUtf8 = key.toString("latin1");
        const valUtf8 = value.toString("latin1");
        const looksFormDraft = keyUtf8.includes("chariox.form-draft.v1:")
          || keyUtf8.includes("chariox-form-drafts")
          || valUtf8.includes("chariox.form-draft.v1:");
        if (!looksFormDraft) continue;
        // Skip empty draft tombstones (empty object `{}` with no field entries).
        const cleaned = value.toString("utf8").replace(/\0/g, "");
        if (cleaned.trim() === "{}" || cleaned.trim() === "") continue;
        // For Blink SerializedScriptValue of `{}` (empty JS object), the payload contains no property strings
        // besides the version/object header (typically <= 16 bytes with no printable field key).
        const printable = value.toString("latin1").replace(/[^\x20-\x7e]+/g, " ").trim();
        if (keyUtf8.includes("chariox.form-draft.v1:") && printable.length === 0) continue;
        rawRecords.push({
          keyHex: key.toString("hex"),
          keyText: keyUtf8.replace(/[^\x20-\x7e]+/g, " ").trim(),
          valueBase64: value.toString("base64"),
          printable,
        });
      }
      // Keep only actual data records (not just database metadata naming "chariox-form-drafts").
      const formDraftRecords = rawRecords.filter(r => r.keyText.includes("chariox.form-draft.v1:") || r.printable.length > 0);
      const hasData = formDraftRecords.some(r => r.keyText.includes("chariox.form-draft.v1:"));
      if (hasData) {
        const normalized = normalizeDraftRecord({
          dirty: true,
          entityId: `indexeddb:${label}:chariox-form-drafts`,
          origin,
          installation: label,
          storageKey: "chariox-form-drafts",
          payload: { store: "chariox-form-drafts", records: formDraftRecords },
        }, { entityId: `indexeddb:${label}`, origin, installation: label });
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
  constructor({ recoveryDir = process.env.CHARIOX_APP_CUTOVER_RECOVERY_DIR ?? null, profileDir = null, profileDraftReader = null, captureTimeoutMs = DEFAULT_CAPTURE_TIMEOUT_MS } = {}) {
    this.recoveryDir = recoveryDir;
    this.profileDir = profileDir;
    this.profileDraftReader = profileDraftReader;
    this.captureTimeoutMs = captureTimeoutMs;
    this.admissionClosed = false;
    this.inflightOpens = new Set();
    this.outgoingFences = new Map(); // targetId -> { documentId, reason }
    this.outgoingCopies = new Map(); // id -> RecoveryItem (persists across navigations until resolved)
    this.active = null;
  }

  /** Tracks every in-flight AppTabs.open() from entry (before target creation/registration). */
  trackOpen(fn) {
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
    if (!targetId) return false;
    return this.admissionClosed
      || this.outgoingFences.has(targetId)
      || Boolean(this.active?.pinnedTargets.has(targetId));
  }

  isDocumentFenced(targetId) {
    return this.admissionClosed || this.outgoingFences.has(targetId);
  }

  assertMutationAllowed(targetId, { kind = "mutation", method = "" } = {}) {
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
    if (this.outgoingFences.has(targetId)) return true;
    if (!this.admissionClosed) return false;
    return !ALLOWED_CUTOVER_CALL_METHODS.has(method);
  }

  async setPageFence(tabs, sessionId, enabled, reason = "cutover", timeoutMs = this.captureTimeoutMs) {
    if (!tabs.connection) return;
    await tabs.connection.send("Runtime.evaluate", {
      expression: `globalThis.__charioxCutoverFence?.(${JSON.stringify(Boolean(enabled))}, ${JSON.stringify(reason)}) ?? true`,
      awaitPromise: true,
      returnByValue: true,
    }, sessionId, { timeoutMs });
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

  async captureLiveDraft(tabs, sessionId, app, { reason = "cutover", timeoutMs = this.captureTimeoutMs } = {}) {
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
          expression: `globalThis.__charioxCutoverProtectOutgoing?.(${JSON.stringify(reason)}, ${JSON.stringify(timeoutMs)}) ?? { dirty: false }`,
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
    if (raw && raw.ok === false) {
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
      sha256: draft.sha256,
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

  onFrameNavigated(targetId) {
    this.outgoingFences.delete(targetId);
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
  async begin(tabs, { recoveryDir = this.recoveryDir, profileDir = this.profileDir, profileDraftReader = this.profileDraftReader, timeoutMs = this.captureTimeoutMs } = {}) {
    this.admissionClosed = true;
    await Promise.allSettled([...this.inflightOpens]);

    const cutoverId = `cutover-${randomUUID()}`;
    const state = {
      id: cutoverId,
      recoveryDir,
      pinnedTargets: new Set(),
      trackedTabs: new Map(), // targetId -> TabRecord
      outgoingCopies: new Map(this.outgoingCopies),
      profileDrafts: new Map(), // id -> RecoveryItem
      missingTargets: new Set(),
      unreadableProfileError: null,
      resolutions: new Map(), // itemId -> Resolution
    };
    this.active = state;

    for (const [sessionId, app] of (tabs?.apps ?? new Map()).entries()) {
      state.pinnedTargets.add(app.targetId);
      try {
        await this.settleInflightMutations(app, timeoutMs);
        const draft = await this.captureLiveDraft(tabs, sessionId, app, { reason: "cutover", timeoutMs });
        const itemId = `tab:${app.targetId}`;
        if (draft?.dirty) {
          const copy = await this.persistRecoveryCopy("live-tab", draft, {
            targetId: app.targetId,
            reason: "cutover",
            recoveryDir,
          });
          state.trackedTabs.set(app.targetId, {
            ...copy,
            id: itemId,
            sessionId,
            background: Boolean(app.background),
            captureError: null,
          });
        } else {
          state.trackedTabs.set(app.targetId, {
            id: itemId,
            kind: "live-tab",
            targetId: app.targetId,
            sessionId,
            origin: app.origin,
            installation: app.installation,
            background: Boolean(app.background),
            dirty: false,
            baseRevision: null,
            sha256: null,
            copyPath: null,
            captureError: null,
          });
        }
      } catch (error) {
        state.trackedTabs.set(app.targetId, {
          id: `tab:${app.targetId}`,
          kind: "live-tab",
          targetId: app.targetId,
          sessionId,
          origin: app.origin,
          installation: app.installation,
          background: Boolean(app.background),
          dirty: true,
          baseRevision: null,
          sha256: null,
          copyPath: null,
          captureError: String(error?.message ?? error),
        });
      }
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

    const verification = this.verify(tabs);
    return {
      cutoverId,
      status: verification.ready ? "ready" : "holding",
      admissionClosed: this.admissionClosed,
      pinnedTargets: [...state.pinnedTargets],
      liveTabs: [...state.trackedTabs.values()],
      outgoingCopies: [...state.outgoingCopies.values()],
      profileDrafts: [...state.profileDrafts.values()],
      unreadableProfileError: state.unreadableProfileError,
      blockers: verification.blockers,
    };
  }

  /**
   * Records a verified resolution for a tracked item (live Tab, outgoing copy,
   * or predecessor-profile draft):
   * - `saved`: requires non-empty `saveReceiptId`, `savedRevision`, and exact `sha256` match.
   * - `exported`: requires an absolute `exportPath` whose on-disk bytes match `item.sha256`.
   * - `discarded`: requires owner `confirmedBy`, exact `confirmedItemId === itemId`, and either
   *   exact `(revision, sha256)` match for captured drafts or explicit `acknowledgeCaptureFailure`
   *   + `confirmedReason` for uncaptured items.
   */
  async resolveItem({
    itemId,
    kind,
    revision = null,
    sha256 = null,
    saveReceiptId = null,
    savedRevision = null,
    exportPath = null,
    confirmedBy = null,
    confirmedItemId = null,
    acknowledgeCaptureFailure = false,
    confirmedReason = null,
  }) {
    if (!this.active) {
      throw new BrowserControllerError("app_cutover_inactive", "No active cutover barrier");
    }
    const item = this.findTrackedItem(itemId);
    if (!item) {
      throw new BrowserControllerError("app_cutover_unknown_item", `Unknown cutover item: ${itemId}`);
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
      if (typeof confirmedBy !== "string" || !confirmedBy.trim()) {
        throw new BrowserControllerError("app_cutover_discard_unconfirmed", "Explicit owner identity (confirmedBy) is required to discard a draft");
      }
      if (confirmedItemId !== item.id) {
        throw new BrowserControllerError("app_cutover_resolution_mismatch", "Discard confirmation must explicitly bind to confirmedItemId");
      }
      if (item.captureError) {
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
        exportedBytes = await readFile(exportPath);
      } catch (error) {
        throw new BrowserControllerError(
          "app_cutover_export_unverified",
          `Exported file could not be read for verification: ${error?.message ?? error}`,
        );
      }
      const actualSha = sha256Hex(exportedBytes);
      let verified = actualSha === item.sha256;
      if (!verified) {
        // Also accept a verified cutover recovery envelope whose decoded payload matches item.sha256.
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
          "Saved resolution requires a non-empty saveReceiptId from the verified backend save",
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
    }

    const resolution = {
      itemId,
      kind,
      revision: suppliedRevision,
      savedRevision: savedRevision === null || savedRevision === undefined ? null : String(savedRevision),
      saveReceiptId,
      sha256,
      exportPath,
      confirmedBy,
      confirmedItemId,
    };
    this.active.resolutions.set(itemId, resolution);
    if (item.targetId) this.active.missingTargets.delete(item.targetId);
    if (this.outgoingCopies.has(itemId)) this.outgoingCopies.delete(itemId);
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
   * Keeps the admission and edit fences continuously held.
   */
  verify(tabs) {
    if (!this.active) {
      return {
        ready: false,
        admissionClosed: this.admissionClosed,
        blockers: [{ kind: "cutover_not_started", message: "Cutover barrier has not been started" }],
      };
    }
    const blockers = [];
    if (this.active.unreadableProfileError) {
      blockers.push({
        kind: "unreadable_profile",
        message: this.active.unreadableProfileError,
      });
    }
    const currentTargets = new Set([...(tabs?.apps ?? new Map()).values()].map((app) => app.targetId));
    for (const [targetId, tab] of this.active.trackedTabs.entries()) {
      const resolved = this.active.resolutions.has(tab.id);
      if (this.active.missingTargets.has(targetId) || (!currentTargets.has(targetId) && tab.dirty && !resolved)) {
        blockers.push({
          kind: "missing_tab",
          itemId: tab.id,
          targetId,
          message: `Tracked App Tab ${targetId} disappeared during cutover before verified resolution`,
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
    for (const copy of this.active.outgoingCopies.values()) {
      if (!this.active.resolutions.has(copy.id)) {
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
      if (!this.active.resolutions.has(draft.id)) {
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
      blockers,
    };
  }

  /**
   * Aborts an active cutover barrier and reopens admission & page edit fences.
   */
  async abort(tabs) {
    const previous = this.active;
    this.admissionClosed = false;
    this.active = null;
    if (previous) {
      for (const [sessionId, app] of (tabs?.apps ?? new Map()).entries()) {
        if (!this.outgoingFences.has(app.targetId)) {
          await this.setPageFence(tabs, sessionId, false, "abort").catch(() => {});
        }
      }
    }
    return { aborted: true, admissionClosed: this.admissionClosed };
  }
}
